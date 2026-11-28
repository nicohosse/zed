//! Glass, meshes and offscreen frames on Metal: the parts of a frame that
//! read textures the renderer draws itself.
//!
//! The shaders are translated from `gpui_wgpu`'s `shaders_effects.wgsl`, and
//! [`GlassFramePlan`] decides every texture size and uniform value, so glass
//! and meshes look the same here as on every other renderer:
//!
//! - Each mesh is rasterized into a multisampled texture with a depth buffer
//!   before the frame's passes, and composited where it sits in the scene.
//! - Each glass batch ends the current pass, copies the area its glass reads,
//!   converts it to linear light, halves it into a pyramid, blurs it with a
//!   separable Gaussian for each deviation the batch uses, and draws the
//!   glass over the target in a pass of its own.
//! - A target that can't be copied from, such as a framebuffer-only
//!   drawable, gets its frame drawn offscreen when it has glass, then copied
//!   over.

use anyhow::{Context as _, Result};
use gpui::{
    DevicePixels, GlassFramePlan, GlassTextureSizes, MESH_SAMPLE_COUNT, MeshVertex, PYRAMID_LEVELS,
    PaintMesh, Scene, Size,
};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSRange, NSString};
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBlitCommandEncoder, MTLBuffer, MTLClearColor,
    MTLCommandBuffer, MTLCommandEncoder, MTLCompareFunction, MTLDepthStencilDescriptor,
    MTLDepthStencilState, MTLDevice, MTLIndexType, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLSamplerAddressMode,
    MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerMipFilter, MTLSamplerState,
    MTLScissorRect, MTLSize, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureType, MTLTextureUsage, MTLVertexDescriptor, MTLVertexFormat, MTLVertexStepFunction,
    MTLViewport,
};
use std::{mem, ops::Range, ptr};

#[cfg(not(feature = "runtime_shaders"))]
const EFFECTS_METALLIB: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/shaders_effects.metallib"));
#[cfg(feature = "runtime_shaders")]
const EFFECTS_SOURCE: &str = include_str!("shaders_effects.metal");

/// The window's pixel format, which every renderer pipeline draws in.
const TARGET_FORMAT: MTLPixelFormat = MTLPixelFormat::BGRA8Unorm;

/// The backdrop pyramid and blurs are kept in linear light, at half
/// precision, so that averaging them doesn't band.
const EFFECT_FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA16Float;

/// Meshes are rasterized into this format, then composited.
const MESH_FORMAT: MTLPixelFormat = MTLPixelFormat::RGBA8Unorm;

/// The slots the translated shaders read, which `gpui_wgpu`'s translation
/// test assigns. The buffers sit above the renderer's own slots.
const GLOBALS_INDEX: usize = 10;
const UNIFORMS_INDEX: usize = 11;
const PRIMARY_TEXTURE_INDEX: usize = 0;
const SECONDARY_TEXTURE_INDEX: usize = 1;
const SAMPLER_INDEX: usize = 0;
/// The vertex buffer that the mesh pipeline's vertex descriptor reads.
const MESH_VERTEX_BUFFER_INDEX: usize = 30;

/// The globals the effect shaders read, laid out as `GlobalParams` in
/// `shaders_effects.wgsl`. Only the viewport and the alpha mode matter here.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct EffectGlobals {
    viewport_size: [f32; 2],
    path_paint_base: u32,
    path_curve_base: u32,
    depth_scale: f32,
    quad_count: u32,
    premultiplied_alpha: u32,
    pad: u32,
}

impl EffectGlobals {
    fn new(width: usize, height: usize) -> Self {
        Self {
            viewport_size: [width as f32, height as f32],
            // Every effect pipeline blends premultiplied color.
            premultiplied_alpha: 1,
            ..Default::default()
        }
    }
}

type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

/// Where the backdrop of a glass batch is captured and reduced.
struct BackdropTextures {
    /// The window's pixels, copied as they are.
    capture: Texture,
    /// The pyramid, in linear light: level 0 at full size, then halvings.
    pyramid: Texture,
    /// One view per level of the pyramid, to render into and to read from.
    levels: Vec<Texture>,
}

/// The two textures of one separable blur.
struct BlurTargets {
    horizontal: Texture,
    /// Read by the glass shader, with the pyramid as its second texture.
    vertical: Texture,
}

/// Where one mesh is rasterized.
struct MeshTarget {
    multisampled: Option<Texture>,
    depth: Texture,
    resolved: Texture,
    size: (u32, u32),
}

/// A mesh's vertices and indices, written into the frame's instance buffer.
pub(crate) struct MeshGeometry {
    pub buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    pub vertex_offset: usize,
    pub index_offset: usize,
}

/// What [`MetalEffects::prepare`] planned for one frame.
pub(crate) struct EffectsFrame {
    glass: GlassFramePlan,
    /// Whether the frame is drawn offscreen and copied to the target.
    pub offscreen: bool,
}

pub(crate) struct MetalEffects {
    is_apple_gpu: bool,
    mesh_samples: usize,
    capture: Pipeline,
    downsample: Pipeline,
    blur: Pipeline,
    glass: Pipeline,
    mesh: Pipeline,
    mesh_composite: Pipeline,
    blit: Pipeline,
    mesh_depth_state: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    composite_depth_state: Retained<ProtocolObject<dyn MTLDepthStencilState>>,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    backdrop: Option<BackdropTextures>,
    blur_targets: Vec<BlurTargets>,
    /// The sizes `backdrop` and `blur_targets` were allocated at.
    glass_sizes: GlassTextureSizes,
    mesh_targets: Vec<MeshTarget>,
    offscreen: Option<Texture>,
}

impl MetalEffects {
    pub(crate) fn new(device: &ProtocolObject<dyn MTLDevice>, is_apple_gpu: bool) -> Result<Self> {
        #[cfg(feature = "runtime_shaders")]
        let library = device
            .newLibraryWithSource_options_error(
                &NSString::from_str(EFFECTS_SOURCE),
                Some(&objc2_metal::MTLCompileOptions::new()),
            )
            .context("building the effects Metal library")?;
        #[cfg(not(feature = "runtime_shaders"))]
        let library = device
            .newLibraryWithData_error(&dispatch2::DispatchData::from_static_bytes(
                EFFECTS_METALLIB,
            ))
            .context("loading the effects Metal library")?;

        let mesh_samples = if device.supportsTextureSampleCount(MESH_SAMPLE_COUNT as usize) {
            MESH_SAMPLE_COUNT as usize
        } else {
            1
        };
        let full_screen = |label, fragment, format, blend| {
            build_pipeline(
                device,
                &library,
                PipelineSpec {
                    label,
                    vertex: "vs_full_screen",
                    fragment,
                    format,
                    blend,
                    depth: false,
                    samples: 1,
                    vertex_descriptor: None,
                },
            )
        };
        let mesh_vertices = mesh_vertex_descriptor();

        Ok(Self {
            is_apple_gpu,
            mesh_samples,
            capture: full_screen("glass_capture", "fs_capture", EFFECT_FORMAT, false)?,
            downsample: full_screen("glass_downsample", "fs_downsample", EFFECT_FORMAT, false)?,
            blur: full_screen("glass_blur", "fs_blur", EFFECT_FORMAT, false)?,
            blit: full_screen("offscreen_blit", "fs_blit", TARGET_FORMAT, false)?,
            glass: build_pipeline(
                device,
                &library,
                PipelineSpec {
                    label: "glass",
                    vertex: "vs_glass",
                    fragment: "fs_glass",
                    format: TARGET_FORMAT,
                    blend: true,
                    depth: false,
                    samples: 1,
                    vertex_descriptor: None,
                },
            )?,
            mesh: build_pipeline(
                device,
                &library,
                PipelineSpec {
                    label: "mesh",
                    vertex: "vs_mesh",
                    fragment: "fs_mesh",
                    format: MESH_FORMAT,
                    blend: false,
                    depth: true,
                    samples: mesh_samples,
                    vertex_descriptor: Some(&mesh_vertices),
                },
            )?,
            mesh_composite: build_pipeline(
                device,
                &library,
                PipelineSpec {
                    label: "mesh_composite",
                    vertex: "vs_mesh_composite",
                    fragment: "fs_mesh_composite",
                    format: TARGET_FORMAT,
                    blend: true,
                    depth: true,
                    samples: 1,
                    vertex_descriptor: None,
                },
            )?,
            mesh_depth_state: depth_state(device, MTLCompareFunction::Less, true)?,
            // Like every other batch, a composited mesh is hidden by the
            // opaque quads above it.
            composite_depth_state: depth_state(device, MTLCompareFunction::Greater, false)?,
            sampler: linear_sampler(device)?,
            backdrop: None,
            blur_targets: Vec::new(),
            glass_sizes: GlassTextureSizes::default(),
            mesh_targets: Vec::new(),
            offscreen: None,
        })
    }

    /// Plans the frame's effects and sizes the textures they draw into.
    pub(crate) fn prepare(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        scene: &Scene,
        target_size: Size<DevicePixels>,
        target_copyable: bool,
    ) -> Result<EffectsFrame> {
        let offscreen = scene.has_glass() && !target_copyable;
        let glass = if scene.has_glass() {
            GlassFramePlan::new(scene, target_size, &self.glass_sizes)
        } else {
            GlassFramePlan::default()
        };
        if scene.has_glass() {
            self.ensure_glass_textures(device, &glass.sizes)?;
        }
        for (index, mesh) in scene.meshes.iter().enumerate() {
            self.ensure_mesh_target(device, index, mesh.texture_size())?;
        }
        self.mesh_targets.truncate(scene.meshes.len().max(1));
        if offscreen {
            self.ensure_offscreen(device, target_size)?;
        }
        Ok(EffectsFrame { glass, offscreen })
    }

    fn ensure_glass_textures(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        sizes: &GlassTextureSizes,
    ) -> Result<()> {
        if self.backdrop.is_none() || sizes.pyramid != self.glass_sizes.pyramid {
            let (width, height) = sizes.pyramid;
            let capture = new_texture(
                device,
                TextureSpec {
                    size: (width, height),
                    format: TARGET_FORMAT,
                    usage: MTLTextureUsage::ShaderRead,
                    storage: MTLStorageMode::Private,
                    ..TextureSpec::default()
                },
            )
            .context("allocating the glass capture texture")?;
            let pyramid = new_texture(
                device,
                TextureSpec {
                    size: (width, height),
                    format: EFFECT_FORMAT,
                    usage: MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                    storage: MTLStorageMode::Private,
                    levels: PYRAMID_LEVELS as usize,
                    ..TextureSpec::default()
                },
            )
            .context("allocating the glass pyramid")?;
            let levels = (0..PYRAMID_LEVELS as usize)
                .map(|level| {
                    // SAFETY: The level lies within the pyramid's levels, and
                    // the view keeps the texture's own format and type.
                    unsafe {
                        pyramid.newTextureViewWithPixelFormat_textureType_levels_slices(
                            EFFECT_FORMAT,
                            MTLTextureType::Type2D,
                            NSRange {
                                location: level,
                                length: 1,
                            },
                            NSRange {
                                location: 0,
                                length: 1,
                            },
                        )
                    }
                    .context("creating a glass pyramid level view")
                })
                .collect::<Result<Vec<_>>>()?;
            self.backdrop = Some(BackdropTextures {
                capture,
                pyramid,
                levels,
            });
        }
        for (index, &size) in sizes.blurs.iter().enumerate() {
            if self.blur_targets.len() > index && self.glass_sizes.blurs.get(index) == Some(&size) {
                continue;
            }
            let spec = TextureSpec {
                size,
                format: EFFECT_FORMAT,
                usage: MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                storage: MTLStorageMode::Private,
                ..TextureSpec::default()
            };
            let targets = BlurTargets {
                horizontal: new_texture(device, spec).context("allocating a glass blur")?,
                vertical: new_texture(device, spec).context("allocating a glass blur")?,
            };
            if index < self.blur_targets.len() {
                self.blur_targets[index] = targets;
            } else {
                self.blur_targets.push(targets);
            }
        }
        self.glass_sizes = sizes.clone();
        Ok(())
    }

    fn ensure_mesh_target(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        index: usize,
        size: (u32, u32),
    ) -> Result<()> {
        if self
            .mesh_targets
            .get(index)
            .is_some_and(|target| target.size == size)
        {
            return Ok(());
        }
        // The multisampled attachments never leave their pass, so Apple GPUs
        // keep them in tile memory.
        let pass_only = if self.is_apple_gpu {
            MTLStorageMode::Memoryless
        } else {
            MTLStorageMode::Private
        };
        let multisampled = (self.mesh_samples > 1)
            .then(|| {
                new_texture(
                    device,
                    TextureSpec {
                        size,
                        format: MESH_FORMAT,
                        usage: MTLTextureUsage::RenderTarget,
                        storage: pass_only,
                        samples: self.mesh_samples,
                        ..TextureSpec::default()
                    },
                )
                .context("allocating a multisampled mesh target")
            })
            .transpose()?;
        let target = MeshTarget {
            multisampled,
            depth: new_texture(
                device,
                TextureSpec {
                    size,
                    format: MTLPixelFormat::Depth32Float,
                    usage: MTLTextureUsage::RenderTarget,
                    storage: pass_only,
                    samples: self.mesh_samples,
                    ..TextureSpec::default()
                },
            )
            .context("allocating a mesh depth buffer")?,
            resolved: new_texture(
                device,
                TextureSpec {
                    size,
                    format: MESH_FORMAT,
                    usage: MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                    storage: MTLStorageMode::Private,
                    ..TextureSpec::default()
                },
            )
            .context("allocating a mesh texture")?,
            size,
        };
        if index < self.mesh_targets.len() {
            self.mesh_targets[index] = target;
        } else {
            self.mesh_targets.push(target);
        }
        Ok(())
    }

    fn ensure_offscreen(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        target_size: Size<DevicePixels>,
    ) -> Result<()> {
        let size = (
            target_size.width.0.max(1) as u32,
            target_size.height.0.max(1) as u32,
        );
        if self
            .offscreen
            .as_ref()
            .is_some_and(|texture| (texture.width() as u32, texture.height() as u32) == size)
        {
            return Ok(());
        }
        self.offscreen = Some(
            new_texture(
                device,
                TextureSpec {
                    size,
                    format: TARGET_FORMAT,
                    usage: MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead,
                    storage: MTLStorageMode::Private,
                    ..TextureSpec::default()
                },
            )
            .context("allocating the offscreen frame")?,
        );
        Ok(())
    }

    /// The texture a frame planned offscreen is drawn into.
    pub(crate) fn offscreen_target(&self) -> Option<&ProtocolObject<dyn MTLTexture>> {
        self.offscreen.as_deref()
    }

    /// Rasterizes every mesh of the frame into its texture.
    pub(crate) fn encode_meshes(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        meshes: &[PaintMesh],
        geometry: &[MeshGeometry],
    ) -> Result<()> {
        for ((mesh, geometry), target) in meshes.iter().zip(geometry).zip(&self.mesh_targets) {
            let index_count = mesh.mesh.index_count() as usize;
            if mesh.mesh.is_empty() || index_count == 0 {
                continue;
            }
            let descriptor = MTLRenderPassDescriptor::new();
            // SAFETY: Index zero is within the render pass's color attachment array.
            let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
            color.setLoadAction(MTLLoadAction::Clear);
            color.setClearColor(TRANSPARENT);
            match &target.multisampled {
                Some(multisampled) => {
                    color.setTexture(Some(multisampled));
                    color.setResolveTexture(Some(&target.resolved));
                    color.setStoreAction(MTLStoreAction::MultisampleResolve);
                }
                None => {
                    color.setTexture(Some(&target.resolved));
                    color.setStoreAction(MTLStoreAction::Store);
                }
            }
            let depth = descriptor.depthAttachment();
            depth.setTexture(Some(&target.depth));
            depth.setLoadAction(MTLLoadAction::Clear);
            depth.setClearDepth(1.0);
            depth.setStoreAction(MTLStoreAction::DontCare);

            let encoder = command_buffer
                .renderCommandEncoderWithDescriptor(&descriptor)
                .context("creating the mesh render encoder")?;
            encoder.setLabel(Some(&NSString::from_str("mesh")));
            encoder.setRenderPipelineState(&self.mesh);
            encoder.setDepthStencilState(Some(&self.mesh_depth_state));
            let uniforms = mesh.uniforms();
            // SAFETY: The uniforms match the shaders' `MeshParams`, the
            // geometry was written for this mesh into a buffer Metal retains,
            // and the index count covers only whole triangles in it.
            unsafe {
                set_bytes(&encoder, UNIFORMS_INDEX, uniforms.as_bytes());
                encoder.setVertexBuffer_offset_atIndex(
                    Some(&geometry.buffer),
                    geometry.vertex_offset,
                    MESH_VERTEX_BUFFER_INDEX,
                );
                encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset(
                    MTLPrimitiveType::Triangle,
                    index_count,
                    MTLIndexType::UInt32,
                    &geometry.buffer,
                    geometry.index_offset,
                );
            }
            encoder.endEncoding();
        }
        Ok(())
    }

    /// Composites the rasterized meshes in `range` within the current pass.
    pub(crate) fn draw_meshes(
        &self,
        encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        meshes: &[PaintMesh],
        range: Range<usize>,
        viewport_size: Size<DevicePixels>,
        restore_depth_state: &ProtocolObject<dyn MTLDepthStencilState>,
    ) {
        let globals = EffectGlobals::new(
            viewport_size.width.0.max(0) as usize,
            viewport_size.height.0.max(0) as usize,
        );
        encoder.setRenderPipelineState(&self.mesh_composite);
        encoder.setDepthStencilState(Some(&self.composite_depth_state));
        for index in range {
            let (Some(mesh), Some(target)) = (meshes.get(index), self.mesh_targets.get(index))
            else {
                continue;
            };
            let uniforms = mesh.composite_uniforms();
            // SAFETY: The values match the shaders' `GlobalParams` and
            // `CompositeParams`, and Metal retains the texture and sampler.
            unsafe {
                set_bytes(encoder, GLOBALS_INDEX, as_bytes(&globals));
                set_bytes(encoder, UNIFORMS_INDEX, uniforms.as_bytes());
                encoder.setFragmentTexture_atIndex(Some(&target.resolved), PRIMARY_TEXTURE_INDEX);
                encoder.setFragmentSamplerState_atIndex(Some(&self.sampler), SAMPLER_INDEX);
                encoder.drawPrimitives_vertexStart_vertexCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                );
            }
        }
        encoder.setDepthStencilState(Some(restore_depth_state));
    }

    /// Draws glass batch `index` of the frame over `target`, from what the
    /// target holds so far.
    pub(crate) fn encode_glass(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        frame: &EffectsFrame,
        index: usize,
        target: &ProtocolObject<dyn MTLTexture>,
    ) -> Result<()> {
        let Some(Some(batch)) = frame.glass.batches.get(index) else {
            return Ok(());
        };
        let backdrop = self
            .backdrop
            .as_ref()
            .context("glass backdrop textures missing")?;
        let region = batch.region;

        let blit = command_buffer
            .blitCommandEncoder()
            .context("creating the glass capture encoder")?;
        // SAFETY: The region lies within the target, which the plan clipped
        // it to, and within the capture texture, which the plan sized for it.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                target,
                0,
                0,
                MTLOrigin {
                    x: region.x as usize,
                    y: region.y as usize,
                    z: 0,
                },
                MTLSize {
                    width: region.width as usize,
                    height: region.height as usize,
                    depth: 1,
                },
                &backdrop.capture,
                0,
                0,
                MTLOrigin { x: 0, y: 0, z: 0 },
            );
        }
        blit.endEncoding();

        let full_screen = |label: &str,
                           pipeline: &Pipeline,
                           destination: &ProtocolObject<dyn MTLTexture>,
                           (width, height): (u32, u32),
                           uniforms: &[u8],
                           source: &ProtocolObject<dyn MTLTexture>|
         -> Result<()> {
            let encoder = begin_color_pass(command_buffer, destination, MTLLoadAction::Clear)?;
            encoder.setLabel(Some(&NSString::from_str(label)));
            encoder.setViewport(MTLViewport {
                originX: 0.,
                originY: 0.,
                width: width as f64,
                height: height as f64,
                znear: 0.,
                zfar: 1.,
            });
            encoder.setScissorRect(MTLScissorRect {
                x: 0,
                y: 0,
                width: width as usize,
                height: height as usize,
            });
            encoder.setRenderPipelineState(pipeline);
            // SAFETY: The uniforms match the shaders' `BlurParams`, and Metal
            // retains the texture and sampler.
            unsafe {
                set_bytes(&encoder, UNIFORMS_INDEX, uniforms);
                encoder.setFragmentTexture_atIndex(Some(source), PRIMARY_TEXTURE_INDEX);
                encoder.setFragmentSamplerState_atIndex(Some(&self.sampler), SAMPLER_INDEX);
                encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
            }
            encoder.endEncoding();
            Ok(())
        };

        let level_view = |level: u32| {
            backdrop
                .levels
                .get(level as usize)
                .context("glass pyramid level missing")
        };
        let capture_uniforms = batch.downsamples.first().copied().unwrap_or_default();
        full_screen(
            "glass_capture",
            &self.capture,
            level_view(0)?,
            region.level_size(0),
            capture_uniforms.as_bytes(),
            &backdrop.capture,
        )?;
        for (level, uniforms) in (1..).zip(&batch.downsamples) {
            full_screen(
                "glass_downsample",
                &self.downsample,
                level_view(level)?,
                region.level_size(level),
                uniforms.as_bytes(),
                level_view(level - 1)?,
            )?;
        }
        for (blur, targets) in batch.blurs.iter().zip(&self.blur_targets) {
            let used = region.level_size(blur.level);
            full_screen(
                "glass_blur_horizontal",
                &self.blur,
                &targets.horizontal,
                used,
                blur.horizontal.as_bytes(),
                level_view(blur.level)?,
            )?;
            full_screen(
                "glass_blur_vertical",
                &self.blur,
                &targets.vertical,
                used,
                blur.vertical.as_bytes(),
                &targets.horizontal,
            )?;
        }

        let encoder = begin_color_pass(command_buffer, target, MTLLoadAction::Load)?;
        encoder.setLabel(Some(&NSString::from_str("glass")));
        encoder.setRenderPipelineState(&self.glass);
        let globals = EffectGlobals::new(target.width(), target.height());
        for draw in &batch.draws {
            let blurred = match draw.blur {
                Some(index) => {
                    &self
                        .blur_targets
                        .get(index)
                        .context("glass blur missing")?
                        .vertical
                }
                None => &backdrop.pyramid,
            };
            // SAFETY: The values match the shaders' `GlobalParams` and
            // `GlassParams`, and Metal retains the textures and sampler.
            unsafe {
                set_bytes(&encoder, GLOBALS_INDEX, as_bytes(&globals));
                set_bytes(&encoder, UNIFORMS_INDEX, draw.uniforms.as_bytes());
                encoder.setFragmentTexture_atIndex(Some(blurred), PRIMARY_TEXTURE_INDEX);
                encoder
                    .setFragmentTexture_atIndex(Some(&backdrop.pyramid), SECONDARY_TEXTURE_INDEX);
                encoder.setFragmentSamplerState_atIndex(Some(&self.sampler), SAMPLER_INDEX);
                encoder.drawPrimitives_vertexStart_vertexCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                );
            }
        }
        encoder.endEncoding();
        Ok(())
    }

    /// Copies a frame drawn offscreen to the target.
    pub(crate) fn encode_blit(
        &self,
        command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
        target: &ProtocolObject<dyn MTLTexture>,
    ) -> Result<()> {
        let offscreen = self.offscreen.as_ref().context("offscreen frame missing")?;
        let encoder = begin_color_pass(command_buffer, target, MTLLoadAction::DontCare)?;
        encoder.setLabel(Some(&NSString::from_str("offscreen_blit")));
        encoder.setRenderPipelineState(&self.blit);
        // SAFETY: Metal retains the texture.
        unsafe {
            encoder.setFragmentTexture_atIndex(Some(offscreen), PRIMARY_TEXTURE_INDEX);
            encoder.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        encoder.endEncoding();
        Ok(())
    }
}

const TRANSPARENT: MTLClearColor = MTLClearColor {
    red: 0.,
    green: 0.,
    blue: 0.,
    alpha: 0.,
};

fn begin_color_pass(
    command_buffer: &ProtocolObject<dyn MTLCommandBuffer>,
    texture: &ProtocolObject<dyn MTLTexture>,
    load: MTLLoadAction,
) -> Result<Retained<ProtocolObject<dyn MTLRenderCommandEncoder>>> {
    let descriptor = MTLRenderPassDescriptor::new();
    // SAFETY: Index zero is within the render pass's color attachment array.
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color.setTexture(Some(texture));
    color.setLoadAction(load);
    color.setClearColor(TRANSPARENT);
    color.setStoreAction(MTLStoreAction::Store);
    command_buffer
        .renderCommandEncoderWithDescriptor(&descriptor)
        .context("creating an effect render encoder")
}

/// Hands `bytes` to both stages at `index`.
///
/// # Safety
///
/// `bytes` must match what the bound pipeline's shaders read at `index`, and
/// be at most 4 KiB.
unsafe fn set_bytes(
    encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    index: usize,
    bytes: &[u8],
) {
    debug_assert!(bytes.len() <= 4096);
    let pointer = ptr::NonNull::from(bytes).cast();
    // SAFETY: The caller guarantees the layout; Metal copies the bytes.
    unsafe {
        encoder.setVertexBytes_length_atIndex(pointer, bytes.len(), index);
        encoder.setFragmentBytes_length_atIndex(pointer, bytes.len(), index);
    }
}

fn as_bytes(globals: &EffectGlobals) -> &[u8] {
    // SAFETY: `EffectGlobals` is `repr(C)` and holds only 4-byte fields, so
    // it has no padding and every byte is initialized.
    unsafe {
        std::slice::from_raw_parts(
            (globals as *const EffectGlobals).cast::<u8>(),
            mem::size_of::<EffectGlobals>(),
        )
    }
}

#[derive(Clone, Copy)]
struct TextureSpec {
    size: (u32, u32),
    format: MTLPixelFormat,
    usage: MTLTextureUsage,
    storage: MTLStorageMode,
    levels: usize,
    samples: usize,
}

impl Default for TextureSpec {
    fn default() -> Self {
        Self {
            size: (1, 1),
            format: EFFECT_FORMAT,
            usage: MTLTextureUsage::ShaderRead,
            storage: MTLStorageMode::Private,
            levels: 1,
            samples: 1,
        }
    }
}

fn new_texture(device: &ProtocolObject<dyn MTLDevice>, spec: TextureSpec) -> Result<Texture> {
    let descriptor = MTLTextureDescriptor::new();
    // SAFETY: The sizes, level count and sample count are positive, and the
    // plans keep sizes within what windows and their textures allow.
    unsafe {
        descriptor.setWidth(spec.size.0.max(1) as usize);
        descriptor.setHeight(spec.size.1.max(1) as usize);
        descriptor.setMipmapLevelCount(spec.levels.max(1));
        descriptor.setSampleCount(spec.samples.max(1));
    }
    descriptor.setTextureType(if spec.samples > 1 {
        MTLTextureType::Type2DMultisample
    } else {
        MTLTextureType::Type2D
    });
    descriptor.setPixelFormat(spec.format);
    descriptor.setUsage(spec.usage);
    descriptor.setStorageMode(spec.storage);
    device
        .newTextureWithDescriptor(&descriptor)
        .context("allocating an effect texture")
}

struct PipelineSpec<'a> {
    label: &'a str,
    vertex: &'a str,
    fragment: &'a str,
    format: MTLPixelFormat,
    /// Whether the output blends over the target as premultiplied color.
    blend: bool,
    /// Whether the pipeline draws within a pass with a depth buffer.
    depth: bool,
    samples: usize,
    vertex_descriptor: Option<&'a MTLVertexDescriptor>,
}

fn build_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    spec: PipelineSpec<'_>,
) -> Result<Pipeline> {
    let function = |name: &str| {
        library
            .newFunctionWithName(&NSString::from_str(name))
            .with_context(|| format!("locating effect function {name}"))
    };
    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setLabel(Some(&NSString::from_str(spec.label)));
    descriptor.setVertexFunction(Some(&*function(spec.vertex)?));
    descriptor.setFragmentFunction(Some(&*function(spec.fragment)?));
    descriptor.setVertexDescriptor(spec.vertex_descriptor);
    descriptor.setRasterSampleCount(spec.samples);
    // SAFETY: Index zero is within the pipeline's color attachment array.
    let color = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    color.setPixelFormat(spec.format);
    color.setBlendingEnabled(spec.blend);
    color.setRgbBlendOperation(MTLBlendOperation::Add);
    color.setAlphaBlendOperation(MTLBlendOperation::Add);
    color.setSourceRGBBlendFactor(MTLBlendFactor::One);
    color.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    color.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    color.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    if spec.depth {
        descriptor.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);
    }
    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .with_context(|| format!("creating the {} render pipeline", spec.label))
}

/// Mesh vertices as `MeshVertex` lays them out: three float vectors.
fn mesh_vertex_descriptor() -> Retained<MTLVertexDescriptor> {
    let descriptor = MTLVertexDescriptor::new();
    let attributes = descriptor.attributes();
    for index in 0..3 {
        // SAFETY: The attribute index is below Metal's 31 attributes, and the
        // offsets lie within the vertex stride.
        unsafe {
            let attribute = attributes.objectAtIndexedSubscript(index);
            attribute.setFormat(MTLVertexFormat::Float4);
            attribute.setOffset(index * 16);
            attribute.setBufferIndex(MESH_VERTEX_BUFFER_INDEX);
        }
    }
    // SAFETY: The buffer index is below Metal's 31 vertex buffers, and the
    // stride is a multiple of 4.
    unsafe {
        let layout = descriptor
            .layouts()
            .objectAtIndexedSubscript(MESH_VERTEX_BUFFER_INDEX);
        layout.setStride(mem::size_of::<MeshVertex>());
        layout.setStepFunction(MTLVertexStepFunction::PerVertex);
    }
    descriptor
}

fn depth_state(
    device: &ProtocolObject<dyn MTLDevice>,
    compare: MTLCompareFunction,
    write: bool,
) -> Result<Retained<ProtocolObject<dyn MTLDepthStencilState>>> {
    let descriptor = MTLDepthStencilDescriptor::new();
    descriptor.setDepthCompareFunction(compare);
    descriptor.setDepthWriteEnabled(write);
    device
        .newDepthStencilStateWithDescriptor(&descriptor)
        .context("creating an effect depth state")
}

fn linear_sampler(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLSamplerState>>> {
    let descriptor = MTLSamplerDescriptor::new();
    descriptor.setMinFilter(MTLSamplerMinMagFilter::Linear);
    descriptor.setMagFilter(MTLSamplerMinMagFilter::Linear);
    descriptor.setMipFilter(MTLSamplerMipFilter::Linear);
    descriptor.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);
    descriptor.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);
    device
        .newSamplerStateWithDescriptor(&descriptor)
        .context("creating the effect sampler")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_globals_match_the_shaders_layout() {
        assert_eq!(mem::size_of::<EffectGlobals>(), 32);
    }
}
