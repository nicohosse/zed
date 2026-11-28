//! Glass, meshes and offscreen frames: the parts of a frame that read
//! textures the renderer draws itself.
//!
//! Before a frame is encoded, [`Effects::prepare`] plans it: it writes every
//! uniform block the effects need into one buffer, uploads mesh geometry, and
//! sizes the textures. Encoding then only records passes:
//!
//! - Each mesh is rasterized into a multisampled texture with a depth buffer
//!   before the main pass, and composited where it sits in the scene.
//! - Each glass batch ends the current pass, copies the area its glass reads,
//!   converts it to linear light, halves it into a pyramid, blurs it with a
//!   separable Gaussian for each deviation the batch uses, and draws the
//!   glass over the target in a pass of its own.
//! - A target that can't be copied from, such as some window surfaces, gets
//!   its frame drawn offscreen when it has glass, then copied over.

use anyhow::{Context as _, Result};
use gpui::{
    BackdropRegion, DevicePixels, GlassBatchPlan, GlassFramePlan, GlassTextureSizes, GlassUniforms,
    MESH_SAMPLE_COUNT, PYRAMID_LEVELS, PaintMesh, Scene, Size,
};
use std::num::NonZeroU64;
use std::ops::Range;

/// The layout of every uniform block is bound at this size, the largest
/// block's, so that one bind group with a dynamic offset serves all effects.
const UNIFORM_BINDING_SIZE: u64 = std::mem::size_of::<GlassUniforms>() as u64;

/// Meshes are rasterized into this format, then composited.
const MESH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

const MESH_DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

pub(crate) struct EffectPipelines {
    capture: wgpu::RenderPipeline,
    downsample: wgpu::RenderPipeline,
    blur: wgpu::RenderPipeline,
    glass: wgpu::RenderPipeline,
    mesh: wgpu::RenderPipeline,
    mesh_composite: wgpu::RenderPipeline,
    blit: wgpu::RenderPipeline,
}

/// The settings the effect pipelines are built for.
pub(crate) struct EffectTargets<'a> {
    pub globals_layout: &'a wgpu::BindGroupLayout,
    pub target_format: wgpu::TextureFormat,
    pub blend: wgpu::BlendState,
    pub depth_format: wgpu::TextureFormat,
}

/// A buffer that grows to fit what a frame writes into it.
struct GrowingBuffer {
    label: &'static str,
    usage: wgpu::BufferUsages,
    buffer: wgpu::Buffer,
}

impl GrowingBuffer {
    fn new(device: &wgpu::Device, label: &'static str, usage: wgpu::BufferUsages) -> Self {
        let usage = usage | wgpu::BufferUsages::COPY_DST;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: 64 * 1024,
            usage,
            mapped_at_creation: false,
        });
        Self {
            label,
            usage,
            buffer,
        }
    }

    /// Makes room for `size` bytes, and reports whether the buffer changed.
    fn reserve(&mut self, device: &wgpu::Device, size: u64) -> bool {
        if size <= self.buffer.size() {
            return false;
        }
        self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(self.label),
            size: size.next_power_of_two(),
            usage: self.usage,
            mapped_at_creation: false,
        });
        true
    }
}

/// A texture with the views and bind groups the effects use it through.
struct SampledTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

/// Where the backdrop of a glass batch is captured and reduced.
struct BackdropTextures {
    /// The window's pixels, copied as they are.
    capture: SampledTexture,
    /// One view per level of the pyramid, which holds the backdrop in linear
    /// light: level 0 at full size, then halvings, to render into and to
    /// read from. The views keep the texture alive.
    levels: Vec<wgpu::TextureView>,
    /// Reads level `index` as the primary texture.
    level_bind_groups: Vec<wgpu::BindGroup>,
    /// All levels, for the glass shader to read at any level.
    pyramid_view: wgpu::TextureView,
    /// Reads the unblurred pyramid as both of the glass shader's textures.
    unblurred_bind_group: wgpu::BindGroup,
}

/// The two textures of one separable blur.
struct BlurTargets {
    horizontal: SampledTexture,
    /// Read by the glass shader, with the pyramid as its second texture.
    vertical: SampledTexture,
    glass_bind_group: wgpu::BindGroup,
}

/// Where one mesh is rasterized.
struct MeshTarget {
    multisampled: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    resolved: SampledTexture,
    width: u32,
    height: u32,
}

/// One mesh of the frame, ready to encode.
struct MeshDraw {
    raster_offset: u32,
    composite_offset: u32,
    vertex_bytes: Range<u64>,
    index_bytes: Range<u64>,
    index_count: u32,
}

struct BlurPass {
    level: u32,
    horizontal_offset: u32,
    vertical_offset: u32,
}

struct GlassDrawOffsets {
    offset: u32,
    /// The blur this glass reads, or none for the unblurred backdrop.
    blur: Option<usize>,
}

struct GlassBatch {
    region: BackdropRegion,
    /// The uniform offsets of each halving, from level 1.
    downsamples: Vec<u32>,
    blurs: Vec<BlurPass>,
    draws: Vec<GlassDrawOffsets>,
}

/// What [`Effects::prepare`] planned for one frame.
#[derive(Default)]
pub(crate) struct EffectsFrame {
    meshes: Vec<MeshDraw>,
    /// One entry per glass batch, in drawing order; `None` where the batch's
    /// glass is entirely outside the target.
    glass: Vec<Option<GlassBatch>>,
    /// Whether the frame is drawn offscreen and copied to the target.
    pub offscreen: bool,
}

pub(crate) struct Effects {
    effect_format: wgpu::TextureFormat,
    mesh_samples: u32,
    uniform_alignment: u64,
    uniform_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipelines: EffectPipelines,
    uniforms: GrowingBuffer,
    uniform_bind_group: wgpu::BindGroup,
    uniform_data: Vec<u8>,
    vertices: GrowingBuffer,
    indices: GrowingBuffer,
    backdrop: Option<BackdropTextures>,
    blur_targets: Vec<BlurTargets>,
    /// The sizes `backdrop` and `blur_targets` were allocated at.
    glass_sizes: GlassTextureSizes,
    mesh_targets: Vec<MeshTarget>,
    offscreen: Option<SampledTexture>,
    target_format: wgpu::TextureFormat,
}

impl Effects {
    pub(crate) fn new(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        targets: &EffectTargets<'_>,
    ) -> Self {
        let effect_format = Self::effect_format(adapter);
        let mesh_samples = if adapter
            .get_texture_format_features(MESH_FORMAT)
            .flags
            .sample_count_supported(MESH_SAMPLE_COUNT)
        {
            MESH_SAMPLE_COUNT
        } else {
            1
        };
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effect_uniforms_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: NonZeroU64::new(UNIFORM_BINDING_SIZE),
                },
                count: None,
            }],
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effect_textures_layout"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("effect_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let pipelines = Self::create_pipelines(
            device,
            &uniform_layout,
            &texture_layout,
            effect_format,
            mesh_samples,
            targets,
        );
        let uniforms = GrowingBuffer::new(device, "effect_uniforms", wgpu::BufferUsages::UNIFORM);
        let uniform_bind_group = Self::uniform_bind_group(device, &uniform_layout, &uniforms);
        Self {
            effect_format,
            mesh_samples,
            uniform_alignment: u64::from(device.limits().min_uniform_buffer_offset_alignment),
            uniform_layout,
            texture_layout,
            sampler,
            pipelines,
            uniforms,
            uniform_bind_group,
            uniform_data: Vec::new(),
            vertices: GrowingBuffer::new(device, "mesh_vertices", wgpu::BufferUsages::VERTEX),
            indices: GrowingBuffer::new(device, "mesh_indices", wgpu::BufferUsages::INDEX),
            backdrop: None,
            blur_targets: Vec::new(),
            glass_sizes: GlassTextureSizes::default(),
            mesh_targets: Vec::new(),
            offscreen: None,
            target_format: targets.target_format,
        }
    }

    /// Half floats keep the blurred backdrop free of banding in dark areas.
    /// Adapters that can't render to them, such as some WebGL2 contexts, fall
    /// back to eight bits per channel.
    fn effect_format(adapter: &wgpu::Adapter) -> wgpu::TextureFormat {
        let features = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float);
        if features
            .allowed_usages
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            && features
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
        {
            wgpu::TextureFormat::Rgba16Float
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        }
    }

    fn uniform_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        uniforms: &GrowingBuffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("effect_uniforms"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniforms.buffer,
                    offset: 0,
                    size: NonZeroU64::new(UNIFORM_BINDING_SIZE),
                }),
            }],
        })
    }

    /// Rebuilds the pipelines that draw into the target, after its format or
    /// alpha mode changed.
    pub(crate) fn rebuild(&mut self, device: &wgpu::Device, targets: &EffectTargets<'_>) {
        self.pipelines = Self::create_pipelines(
            device,
            &self.uniform_layout,
            &self.texture_layout,
            self.effect_format,
            self.mesh_samples,
            targets,
        );
        if self.target_format != targets.target_format {
            self.target_format = targets.target_format;
            self.backdrop = None;
            self.blur_targets.clear();
            self.glass_sizes = GlassTextureSizes::default();
            self.offscreen = None;
        }
    }

    fn create_pipelines(
        device: &wgpu::Device,
        uniform_layout: &wgpu::BindGroupLayout,
        texture_layout: &wgpu::BindGroupLayout,
        effect_format: wgpu::TextureFormat,
        mesh_samples: u32,
        targets: &EffectTargets<'_>,
    ) -> EffectPipelines {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gpui_effect_shaders"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders_effects.wgsl").into()),
        });
        let textured = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effect_textured_layout"),
            bind_group_layouts: &[
                Some(targets.globals_layout),
                Some(uniform_layout),
                Some(texture_layout),
            ],
            immediate_size: 0,
        });
        let untextured = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effect_untextured_layout"),
            bind_group_layouts: &[Some(targets.globals_layout), Some(uniform_layout)],
            immediate_size: 0,
        });
        let pipeline = |spec: PipelineSpec<'_>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(spec.label),
                layout: Some(spec.layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some(spec.vertex),
                    buffers: spec.buffers,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(spec.fragment),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: spec.format,
                        blend: spec.blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: spec.topology,
                    ..Default::default()
                },
                depth_stencil: spec.depth,
                multisample: wgpu::MultisampleState {
                    count: spec.samples,
                    ..Default::default()
                },
                multiview_mask: None,
                cache: None,
            })
        };
        let full_screen = |label, fragment, format| PipelineSpec {
            label,
            layout: &textured,
            vertex: "vs_full_screen",
            fragment,
            format,
            blend: None,
            topology: wgpu::PrimitiveTopology::TriangleList,
            depth: None,
            samples: 1,
            buffers: &[],
        };
        let mesh_attributes =
            wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
        let mesh_buffers = [Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<gpui::MeshVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &mesh_attributes,
        })];
        EffectPipelines {
            capture: pipeline(full_screen("glass_capture", "fs_capture", effect_format)),
            downsample: pipeline(full_screen(
                "glass_downsample",
                "fs_downsample",
                effect_format,
            )),
            blur: pipeline(full_screen("glass_blur", "fs_blur", effect_format)),
            blit: pipeline(full_screen(
                "offscreen_blit",
                "fs_blit",
                targets.target_format,
            )),
            glass: pipeline(PipelineSpec {
                label: "glass",
                layout: &textured,
                vertex: "vs_glass",
                fragment: "fs_glass",
                format: targets.target_format,
                blend: Some(targets.blend),
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                depth: None,
                samples: 1,
                buffers: &[],
            }),
            mesh: pipeline(PipelineSpec {
                label: "mesh",
                layout: &untextured,
                vertex: "vs_mesh",
                fragment: "fs_mesh",
                format: MESH_FORMAT,
                blend: None,
                topology: wgpu::PrimitiveTopology::TriangleList,
                depth: Some(wgpu::DepthStencilState {
                    format: MESH_DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::Less),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                samples: mesh_samples,
                buffers: &mesh_buffers,
            }),
            // Composited within the main pass, so it tests against the depth
            // that orders the scene, as every other primitive does.
            mesh_composite: pipeline(PipelineSpec {
                label: "mesh_composite",
                layout: &textured,
                vertex: "vs_mesh_composite",
                fragment: "fs_mesh_composite",
                format: targets.target_format,
                blend: Some(targets.blend),
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                depth: Some(wgpu::DepthStencilState {
                    format: targets.depth_format,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                samples: 1,
                buffers: &[],
            }),
        }
    }

    fn texture_bind_group(
        &self,
        device: &wgpu::Device,
        label: &str,
        primary: &wgpu::TextureView,
        secondary: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(primary),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(secondary),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }

    fn sampled_texture(
        &self,
        device: &wgpu::Device,
        label: &str,
        format: wgpu::TextureFormat,
        (width, height): (u32, u32),
        usage: wgpu::TextureUsages,
    ) -> SampledTexture {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: usage | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.texture_bind_group(device, label, &view, &view);
        SampledTexture {
            texture,
            view,
            bind_group,
        }
    }

    /// Plans the frame's effects: writes their uniforms, uploads the meshes,
    /// and sizes the textures they draw into.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &Scene,
        target_size: Size<DevicePixels>,
        target_copyable: bool,
    ) -> Result<EffectsFrame> {
        let mut frame = EffectsFrame {
            offscreen: scene.has_glass() && !target_copyable,
            ..Default::default()
        };
        if scene.meshes.is_empty() && !scene.has_glass() {
            return Ok(frame);
        }
        self.uniform_data.clear();
        self.prepare_meshes(device, queue, &scene.meshes, &mut frame)?;
        if scene.has_glass() {
            let plan = GlassFramePlan::new(scene, target_size, &self.glass_sizes);
            self.ensure_glass_textures(device, &plan.sizes);
            frame.glass = plan
                .batches
                .iter()
                .map(|batch| batch.as_ref().map(|batch| self.push_glass_batch(batch)))
                .collect();
        }
        if frame.offscreen {
            self.ensure_offscreen(device, target_size);
        }

        let size = self.uniform_data.len() as u64 + UNIFORM_BINDING_SIZE;
        if self.uniforms.reserve(device, size) {
            self.uniform_bind_group =
                Self::uniform_bind_group(device, &self.uniform_layout, &self.uniforms);
        }
        queue.write_buffer(&self.uniforms.buffer, 0, &self.uniform_data);
        Ok(frame)
    }

    /// Appends a uniform block and returns its offset.
    fn push_uniforms(&mut self, bytes: &[u8]) -> u32 {
        let offset = (self.uniform_data.len() as u64).next_multiple_of(self.uniform_alignment);
        self.uniform_data.resize(offset as usize, 0);
        self.uniform_data.extend_from_slice(bytes);
        offset as u32
    }

    fn prepare_meshes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        meshes: &[PaintMesh],
        frame: &mut EffectsFrame,
    ) -> Result<()> {
        let vertex_size: u64 = meshes
            .iter()
            .map(|mesh| mesh.mesh.vertex_bytes().len() as u64)
            .sum();
        let index_size: u64 = meshes
            .iter()
            .map(|mesh| mesh.mesh.index_bytes().len() as u64)
            .sum();
        self.vertices.reserve(device, vertex_size.max(4));
        self.indices.reserve(device, index_size.max(4));
        let mut vertex_offset = 0;
        let mut index_offset = 0;
        for (index, mesh) in meshes.iter().enumerate() {
            let vertex_bytes = mesh.mesh.vertex_bytes();
            let index_bytes = mesh.mesh.index_bytes();
            queue.write_buffer(&self.vertices.buffer, vertex_offset, vertex_bytes);
            queue.write_buffer(&self.indices.buffer, index_offset, index_bytes);
            let raster_offset = self.push_uniforms(mesh.uniforms().as_bytes());
            let composite_offset = self.push_uniforms(mesh.composite_uniforms().as_bytes());
            self.ensure_mesh_target(device, index, mesh.texture_size());
            frame.meshes.push(MeshDraw {
                raster_offset,
                composite_offset,
                vertex_bytes: vertex_offset..vertex_offset + vertex_bytes.len() as u64,
                index_bytes: index_offset..index_offset + index_bytes.len() as u64,
                index_count: mesh.mesh.index_count(),
            });
            vertex_offset += vertex_bytes.len() as u64;
            index_offset += index_bytes.len() as u64;
        }
        self.mesh_targets.truncate(meshes.len().max(1));
        anyhow::ensure!(
            vertex_offset % 4 == 0 && index_offset % 4 == 0,
            "mesh data is not aligned for upload"
        );
        Ok(())
    }

    fn ensure_mesh_target(
        &mut self,
        device: &wgpu::Device,
        index: usize,
        (width, height): (u32, u32),
    ) {
        if self
            .mesh_targets
            .get(index)
            .is_some_and(|target| target.width == width && target.height == height)
        {
            return;
        }
        let attachment = |label, format, samples| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        let target = MeshTarget {
            multisampled: (self.mesh_samples > 1)
                .then(|| attachment("mesh_multisampled", MESH_FORMAT, self.mesh_samples)),
            depth: attachment("mesh_depth", MESH_DEPTH_FORMAT, self.mesh_samples),
            resolved: self.sampled_texture(
                device,
                "mesh_resolved",
                MESH_FORMAT,
                (width, height),
                wgpu::TextureUsages::RENDER_ATTACHMENT,
            ),
            width,
            height,
        };
        if index < self.mesh_targets.len() {
            self.mesh_targets[index] = target;
        } else {
            self.mesh_targets.push(target);
        }
    }

    fn push_glass_batch(&mut self, batch: &GlassBatchPlan) -> GlassBatch {
        let downsamples = batch
            .downsamples
            .iter()
            .map(|uniforms| self.push_uniforms(uniforms.as_bytes()))
            .collect();
        let blurs = batch
            .blurs
            .iter()
            .map(|blur| BlurPass {
                level: blur.level,
                horizontal_offset: self.push_uniforms(blur.horizontal.as_bytes()),
                vertical_offset: self.push_uniforms(blur.vertical.as_bytes()),
            })
            .collect();
        let draws = batch
            .draws
            .iter()
            .map(|draw| GlassDrawOffsets {
                offset: self.push_uniforms(draw.uniforms.as_bytes()),
                blur: draw.blur,
            })
            .collect();
        GlassBatch {
            region: batch.region,
            downsamples,
            blurs,
            draws,
        }
    }

    /// Reallocates the glass textures whose planned size differs from what
    /// is allocated.
    fn ensure_glass_textures(&mut self, device: &wgpu::Device, sizes: &GlassTextureSizes) {
        if self.backdrop.is_none() || sizes.pyramid != self.glass_sizes.pyramid {
            self.backdrop = Some(self.backdrop_textures(device, sizes.pyramid));
            // Blur bind groups read the pyramid, so they are rebuilt with it.
            self.blur_targets.clear();
            self.glass_sizes.blurs.clear();
        }
        let Some(backdrop) = &self.backdrop else {
            return;
        };
        let pyramid_view = backdrop.pyramid_view.clone();
        for (index, &size) in sizes.blurs.iter().enumerate() {
            if self.blur_targets.len() > index && self.glass_sizes.blurs.get(index) == Some(&size) {
                continue;
            }
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
            let horizontal = self.sampled_texture(
                device,
                "glass_blur_horizontal",
                self.effect_format,
                size,
                usage,
            );
            let vertical = self.sampled_texture(
                device,
                "glass_blur_vertical",
                self.effect_format,
                size,
                usage,
            );
            let glass_bind_group =
                self.texture_bind_group(device, "glass_blurred", &vertical.view, &pyramid_view);
            let targets = BlurTargets {
                horizontal,
                vertical,
                glass_bind_group,
            };
            if index < self.blur_targets.len() {
                self.blur_targets[index] = targets;
            } else {
                self.blur_targets.push(targets);
            }
        }
        self.glass_sizes = sizes.clone();
    }

    fn backdrop_textures(
        &self,
        device: &wgpu::Device,
        (width, height): (u32, u32),
    ) -> BackdropTextures {
        let capture = self.sampled_texture(
            device,
            "glass_capture",
            self.target_format,
            (width, height),
            wgpu::TextureUsages::COPY_DST,
        );
        let pyramid = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glass_pyramid"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: PYRAMID_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.effect_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let levels: Vec<_> = (0..PYRAMID_LEVELS)
            .map(|level| {
                pyramid.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("glass_pyramid_level"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let level_bind_groups = levels
            .iter()
            .map(|view| self.texture_bind_group(device, "glass_pyramid_level", view, view))
            .collect();
        let pyramid_view = pyramid.create_view(&wgpu::TextureViewDescriptor::default());
        let unblurred_bind_group =
            self.texture_bind_group(device, "glass_unblurred", &pyramid_view, &pyramid_view);
        BackdropTextures {
            capture,
            levels,
            level_bind_groups,
            pyramid_view,
            unblurred_bind_group,
        }
    }

    fn ensure_offscreen(&mut self, device: &wgpu::Device, target_size: Size<DevicePixels>) {
        let size = (target_size.width.0 as u32, target_size.height.0 as u32);
        if self.offscreen.as_ref().is_some_and(|offscreen| {
            (offscreen.texture.width(), offscreen.texture.height()) == size
        }) {
            return;
        }
        self.offscreen = Some(self.sampled_texture(
            device,
            "offscreen_frame",
            self.target_format,
            size,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        ));
    }

    /// The texture a frame planned offscreen is drawn into.
    pub(crate) fn offscreen_target(&self) -> Option<(&wgpu::Texture, &wgpu::TextureView)> {
        self.offscreen
            .as_ref()
            .map(|offscreen| (&offscreen.texture, &offscreen.view))
    }

    /// Rasterizes every mesh of the frame into its texture.
    pub(crate) fn encode_meshes(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        globals: &wgpu::BindGroup,
        frame: &EffectsFrame,
    ) {
        for (draw, target) in frame.meshes.iter().zip(&self.mesh_targets) {
            let (view, resolve_target) = match &target.multisampled {
                Some(multisampled) => (multisampled, Some(&target.resolved.view)),
                None => (&target.resolved.view, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("mesh_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: if resolve_target.is_some() {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &target.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipelines.mesh);
            pass.set_bind_group(0, globals, &[]);
            pass.set_bind_group(1, &self.uniform_bind_group, &[draw.raster_offset]);
            pass.set_vertex_buffer(0, self.vertices.buffer.slice(draw.vertex_bytes.clone()));
            pass.set_index_buffer(
                self.indices.buffer.slice(draw.index_bytes.clone()),
                wgpu::IndexFormat::Uint32,
            );
            pass.draw_indexed(0..draw.index_count, 0, 0..1);
        }
    }

    /// Composites the rasterized meshes in `range` within the main pass.
    pub(crate) fn draw_meshes(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        frame: &EffectsFrame,
        range: Range<usize>,
    ) {
        pass.set_pipeline(&self.pipelines.mesh_composite);
        for index in range {
            let (Some(draw), Some(target)) =
                (frame.meshes.get(index), self.mesh_targets.get(index))
            else {
                continue;
            };
            pass.set_bind_group(1, &self.uniform_bind_group, &[draw.composite_offset]);
            pass.set_bind_group(2, &target.resolved.bind_group, &[]);
            pass.draw(0..4, 0..1);
        }
    }

    /// Draws glass batch `index` of the frame over `target`, from what the
    /// target holds so far.
    pub(crate) fn encode_glass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        globals: &wgpu::BindGroup,
        frame: &EffectsFrame,
        index: usize,
        target: &wgpu::Texture,
        target_view: &wgpu::TextureView,
    ) -> Result<()> {
        let Some(Some(batch)) = frame.glass.get(index) else {
            return Ok(());
        };
        let backdrop = self
            .backdrop
            .as_ref()
            .context("glass backdrop textures missing")?;
        let region = batch.region;

        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: region.x,
                    y: region.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: &backdrop.capture.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: region.width,
                height: region.height,
                depth_or_array_layers: 1,
            },
        );

        let full_screen = |encoder: &mut wgpu::CommandEncoder,
                           label: &str,
                           pipeline: &wgpu::RenderPipeline,
                           view: &wgpu::TextureView,
                           (width, height): (u32, u32),
                           uniforms: u32,
                           textures: &wgpu::BindGroup| {
            let mut pass = begin_pass(
                encoder,
                label,
                view,
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            );
            pass.set_viewport(0., 0., width as f32, height as f32, 0., 1.);
            pass.set_scissor_rect(0, 0, width, height);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, globals, &[]);
            pass.set_bind_group(1, &self.uniform_bind_group, &[uniforms]);
            pass.set_bind_group(2, textures, &[]);
            pass.draw(0..3, 0..1);
        };

        full_screen(
            encoder,
            "glass_capture",
            &self.pipelines.capture,
            &backdrop.levels[0],
            region.level_size(0),
            batch.downsamples.first().copied().unwrap_or(0),
            &backdrop.capture.bind_group,
        );
        for (level, &uniforms) in (1..).zip(&batch.downsamples) {
            full_screen(
                encoder,
                "glass_downsample",
                &self.pipelines.downsample,
                &backdrop.levels[level],
                region.level_size(level as u32),
                uniforms,
                &backdrop.level_bind_groups[level - 1],
            );
        }
        for (blur, targets) in batch.blurs.iter().zip(&self.blur_targets) {
            let used = region.level_size(blur.level);
            full_screen(
                encoder,
                "glass_blur_horizontal",
                &self.pipelines.blur,
                &targets.horizontal.view,
                used,
                blur.horizontal_offset,
                &backdrop.level_bind_groups[blur.level as usize],
            );
            full_screen(
                encoder,
                "glass_blur_vertical",
                &self.pipelines.blur,
                &targets.vertical.view,
                used,
                blur.vertical_offset,
                &targets.horizontal.bind_group,
            );
        }

        let mut pass = begin_pass(encoder, "glass", target_view, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.pipelines.glass);
        pass.set_bind_group(0, globals, &[]);
        for draw in &batch.draws {
            let textures = match draw.blur {
                Some(index) => &self.blur_targets[index].glass_bind_group,
                None => &backdrop.unblurred_bind_group,
            };
            pass.set_bind_group(1, &self.uniform_bind_group, &[draw.offset]);
            pass.set_bind_group(2, textures, &[]);
            pass.draw(0..4, 0..1);
        }
        Ok(())
    }

    /// Copies a frame drawn offscreen to the target.
    pub(crate) fn encode_blit(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        globals: &wgpu::BindGroup,
        target_view: &wgpu::TextureView,
    ) -> Result<()> {
        let offscreen = self.offscreen.as_ref().context("offscreen frame missing")?;
        let mut pass = begin_pass(
            encoder,
            "offscreen_blit",
            target_view,
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
        );
        pass.set_pipeline(&self.pipelines.blit);
        pass.set_bind_group(0, globals, &[]);
        pass.set_bind_group(1, &self.uniform_bind_group, &[0]);
        pass.set_bind_group(2, &offscreen.bind_group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

struct PipelineSpec<'a> {
    label: &'a str,
    layout: &'a wgpu::PipelineLayout,
    vertex: &'a str,
    fragment: &'a str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
    topology: wgpu::PrimitiveTopology,
    depth: Option<wgpu::DepthStencilState>,
    samples: u32,
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
}

fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
            depth_slice: None,
        })],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use naga::back::{hlsl, msl};
    use std::path::PathBuf;

    /// Set to rewrite the translated shaders instead of checking them.
    const UPDATE_VARIABLE: &str = "GPUI_UPDATE_EFFECT_SHADERS";

    fn effect_module() -> (naga::Module, naga::valid::ModuleInfo) {
        let module = naga::front::wgsl::parse_str(include_str!("shaders_effects.wgsl"))
            .expect("effect shaders parse");
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("effect shaders validate");
        (module, info)
    }

    fn resource(group: u32, binding: u32) -> naga::ResourceBinding {
        naga::ResourceBinding { group, binding }
    }

    /// The effect shaders in the Metal Shading Language. Every entry point
    /// reads the globals from buffer 10, its uniform block from buffer 11,
    /// its textures from textures 0 and 1 and its sampler from sampler 0.
    /// The buffers sit above the slots the renderer's own shaders use, so
    /// effects drawn within its passes leave those bindings alone. Mesh
    /// vertices arrive through the vertex descriptor's attributes 0 to 2.
    fn metal_source(module: &naga::Module, info: &naga::valid::ModuleInfo) -> String {
        let buffer = |slot| msl::BindTarget {
            buffer: Some(slot),
            ..Default::default()
        };
        let texture = |slot| msl::BindTarget {
            texture: Some(slot),
            ..Default::default()
        };
        let resources: msl::BindingMap = [
            (resource(0, 0), buffer(10)),
            (resource(1, 0), buffer(11)),
            (resource(2, 0), texture(0)),
            (resource(2, 1), texture(1)),
            (
                resource(2, 2),
                msl::BindTarget {
                    sampler: Some(msl::BindSamplerTarget::Resource(0)),
                    ..Default::default()
                },
            ),
        ]
        .into_iter()
        .collect();
        let per_entry_point_map = module
            .entry_points
            .iter()
            .map(|entry_point| {
                (
                    entry_point.name.clone(),
                    msl::EntryPointResources {
                        resources: resources.clone(),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let options = msl::Options {
            lang_version: (2, 1),
            per_entry_point_map,
            ..Default::default()
        };
        let (source, _) =
            msl::write_string(module, info, &options, &msl::PipelineOptions::default())
                .expect("effect shaders translate to Metal");
        source
    }

    /// The effect shaders in HLSL for Direct3D 11: the globals in `b2`, the
    /// uniform block in `b3`, the textures in `t4` and `t5` and the sampler
    /// in `s1`. These lie beside the registers the renderer's own shaders
    /// use, so effects drawn within its passes leave those bindings alone.
    /// Mesh vertices arrive with the semantics `LOC0` to `LOC2`.
    fn direct_x_source(module: &naga::Module, info: &naga::valid::ModuleInfo) -> String {
        let register = |register| hlsl::BindTarget {
            space: 0,
            register,
            binding_array_size: None,
            dynamic_storage_buffer_offsets_index: None,
            restrict_indexing: false,
        };
        let options = hlsl::Options {
            shader_model: hlsl::ShaderModel::V5_0,
            binding_map: [
                (resource(0, 0), register(2)),
                (resource(1, 0), register(3)),
                (resource(2, 0), register(4)),
                (resource(2, 1), register(5)),
                (resource(2, 2), register(1)),
            ]
            .into_iter()
            .collect(),
            sampler_buffer_binding_map: [(hlsl::SamplerIndexBufferKey { group: 2 }, register(2))]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let mut source = String::new();
        hlsl::Writer::new(&mut source, &options, &hlsl::PipelineOptions::default())
            .write(module, info, None)
            .expect("effect shaders translate to HLSL");
        // Naga reaches samplers through a Direct3D 12 sampler heap. Direct3D
        // 11 binds the sampler directly, so the heap's declarations give way
        // to one plain sampler.
        let mut lines = Vec::new();
        let mut replaced = false;
        for line in source.lines() {
            if line.contains("nagaSamplerHeap")
                || line.contains("nagaComparisonSamplerHeap")
                || line.contains("nagaGroup2SamplerIndexArray")
            {
                if line.starts_with("static const SamplerState s_linear ") {
                    lines.push("SamplerState s_linear : register(s1);");
                    replaced = true;
                }
                continue;
            }
            lines.push(line);
        }
        assert!(replaced, "naga declared the sampler in an unexpected way");
        let source = lines.join("\n") + "\n";
        assert!(
            !source.contains("space"),
            "Direct3D 11 shaders can't use register spaces"
        );
        source
    }

    fn with_header(source: &str, comment: &str) -> String {
        format!(
            "{comment} Generated from crates/gpui_wgpu/src/shaders_effects.wgsl. Do not edit.\n\
             {comment} Regenerate with `{UPDATE_VARIABLE}=1 cargo test -p gpui_wgpu effect_shaders`.\n\n\
             {source}"
        )
    }

    fn check_translation(relative_path: &str, expected: String) {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative_path);
        if std::env::var_os(UPDATE_VARIABLE).is_some() {
            std::fs::write(&path, expected).expect("write translated shaders");
            return;
        }
        let actual = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            actual == expected,
            "{} is out of date with shaders_effects.wgsl. Run `{UPDATE_VARIABLE}=1 cargo test -p gpui_wgpu effect_shaders`.",
            path.display()
        );
    }

    #[test]
    fn effect_shaders_are_valid_wgsl() {
        effect_module();
    }

    #[test]
    fn effect_shaders_for_metal_and_direct_x_match_the_wgsl() {
        let (module, info) = effect_module();
        check_translation(
            "../gpui_apple/src/shaders_effects.metal",
            with_header(&metal_source(&module, &info), "//"),
        );
        check_translation(
            "../gpui_windows/src/shaders_effects.hlsl",
            with_header(&direct_x_source(&module, &info), "//"),
        );
    }
}
