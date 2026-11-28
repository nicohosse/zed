//! Glass and meshes on Direct3D 11: the parts of a frame that read textures
//! the renderer draws itself.
//!
//! The shaders are translated from `gpui_wgpu`'s `shaders_effects.wgsl`, and
//! [`GlassFramePlan`] decides every texture size and uniform value, so glass
//! and meshes look the same here as on every other renderer:
//!
//! - Each mesh is rasterized into a multisampled texture with a depth buffer
//!   before the frame is drawn, resolved, and composited where it sits in the
//!   scene.
//! - Each glass batch interrupts the frame: it copies the area its glass
//!   reads, converts it to linear light, halves it into a pyramid, blurs it
//!   with a separable Gaussian for each deviation the batch uses, and draws
//!   the glass over the target.
//!
//! The swap chain's buffers can be copied from, so frames with glass are
//! drawn into them directly.
//!
//! The effect shaders use shader model 5, so they need feature level 11.
//! On older devices, [`DirectXEffects::new`] fails and the renderer draws
//! frames without glass and meshes.

use std::slice;

use anyhow::{Context as _, Result};
use gpui::{
    DevicePixels, GlassFramePlan, GlassTextureSizes, GlassUniforms, MESH_SAMPLE_COUNT, MeshVertex,
    PYRAMID_LEVELS, Scene, Size,
};
use windows::Win32::Graphics::{Direct3D::*, Direct3D11::*, Dxgi::Common::*};

use crate::directx_renderer::shader_resources::{EffectShader, RawShaderBytes};

/// The swap chain's format, which the frame is drawn in.
const TARGET_FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

/// The backdrop pyramid and blurs are kept in linear light, at half
/// precision, so that averaging them doesn't band.
const EFFECT_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

/// Meshes are rasterized into this format, then composited.
const MESH_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

/// The registers the translated shaders read, which `gpui_wgpu`'s
/// translation test assigns beside the renderer's own.
const GLOBALS_REGISTER: u32 = 2;
const UNIFORMS_REGISTER: u32 = 3;
const TEXTURES_REGISTER: u32 = 4;
const SAMPLER_REGISTER: u32 = 1;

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

/// Where the backdrop of a glass batch is captured and reduced.
struct BackdropTextures {
    /// The window's pixels, copied as they are.
    capture: ID3D11Texture2D,
    capture_view: Option<ID3D11ShaderResourceView>,
    /// All of the pyramid's levels, for the glass shader to read at any level.
    pyramid_view: Option<ID3D11ShaderResourceView>,
    /// Each level of the pyramid, to render into.
    level_targets: Vec<Option<ID3D11RenderTargetView>>,
    /// Each level of the pyramid on its own, to read from.
    level_views: Vec<Option<ID3D11ShaderResourceView>>,
}

/// A texture that effects render into and then read.
struct RenderTexture {
    target: Option<ID3D11RenderTargetView>,
    view: Option<ID3D11ShaderResourceView>,
}

/// The two textures of one separable blur.
struct BlurTargets {
    horizontal: RenderTexture,
    /// Read by the glass shader, with the pyramid as its second texture.
    vertical: RenderTexture,
}

/// Where one mesh is rasterized.
struct MeshTarget {
    /// The multisampled texture and its view, when multisampling.
    multisampled: Option<(ID3D11Texture2D, Option<ID3D11RenderTargetView>)>,
    depth: Option<ID3D11DepthStencilView>,
    resolved: ID3D11Texture2D,
    resolved_texture: RenderTexture,
    size: (u32, u32),
}

/// One mesh of the frame, ready to draw.
struct MeshDraw {
    base_vertex: i32,
    first_index: u32,
    index_count: u32,
}

/// What [`DirectXEffects::prepare`] planned for one frame.
pub(crate) struct EffectsFrame {
    glass: GlassFramePlan,
    meshes: Vec<MeshDraw>,
}

/// A dynamic buffer that grows to fit what a frame writes into it.
struct DynamicBuffer {
    bind_flags: D3D11_BIND_FLAG,
    buffer: Option<ID3D11Buffer>,
    size: usize,
}

impl DynamicBuffer {
    fn new(bind_flags: D3D11_BIND_FLAG) -> Self {
        Self {
            bind_flags,
            buffer: None,
            size: 0,
        }
    }

    /// Replaces the buffer's contents with `parts`, one after another.
    fn write(
        &mut self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        parts: &[&[u8]],
    ) -> Result<()> {
        let total: usize = parts.iter().map(|part| part.len()).sum();
        if total == 0 {
            return Ok(());
        }
        if self.buffer.is_none() || self.size < total {
            let size = total.next_power_of_two().max(64 * 1024);
            self.buffer = Some(create_dynamic_buffer(device, size, self.bind_flags)?);
            self.size = size;
        }
        let buffer = self.buffer.as_ref().context("effect buffer missing")?;
        // SAFETY: The buffer is dynamic and at least `total` bytes long, and
        // the mapping is released before anything else touches it.
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            device_context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            let mut destination = mapped.pData.cast::<u8>();
            for part in parts {
                std::ptr::copy_nonoverlapping(part.as_ptr(), destination, part.len());
                destination = destination.add(part.len());
            }
            device_context.Unmap(buffer, 0);
        }
        Ok(())
    }
}

pub(crate) struct DirectXEffects {
    full_screen_vertex: ID3D11VertexShader,
    capture_fragment: ID3D11PixelShader,
    downsample_fragment: ID3D11PixelShader,
    blur_fragment: ID3D11PixelShader,
    glass_vertex: ID3D11VertexShader,
    glass_fragment: ID3D11PixelShader,
    mesh_vertex: ID3D11VertexShader,
    mesh_fragment: ID3D11PixelShader,
    mesh_input_layout: ID3D11InputLayout,
    composite_vertex: ID3D11VertexShader,
    composite_fragment: ID3D11PixelShader,
    premultiplied_blend: ID3D11BlendState,
    opaque_blend: ID3D11BlendState,
    no_depth: ID3D11DepthStencilState,
    mesh_depth: ID3D11DepthStencilState,
    composite_depth: ID3D11DepthStencilState,
    sampler: Option<ID3D11SamplerState>,
    globals: Option<ID3D11Buffer>,
    uniforms: Option<ID3D11Buffer>,
    vertices: DynamicBuffer,
    indices: DynamicBuffer,
    mesh_samples: u32,
    backdrop: Option<BackdropTextures>,
    blur_targets: Vec<BlurTargets>,
    /// The sizes `backdrop` and `blur_targets` were allocated at.
    glass_sizes: GlassTextureSizes,
    mesh_targets: Vec<MeshTarget>,
}

impl DirectXEffects {
    pub(crate) fn new(device: &ID3D11Device) -> Result<Self> {
        // SAFETY: Querying the feature level has no preconditions.
        let feature_level = unsafe { device.GetFeatureLevel() };
        anyhow::ensure!(
            feature_level.0 >= D3D_FEATURE_LEVEL_11_0.0,
            "glass and meshes need Direct3D feature level 11, and this device has {:#x}",
            feature_level.0
        );
        let vertex = |shader| -> Result<(ID3D11VertexShader, Vec<u8>)> {
            let bytes = RawShaderBytes::effect(shader)?;
            let mut output = None;
            // SAFETY: The bytes are compiled vertex shader bytecode.
            unsafe { device.CreateVertexShader(bytes.as_bytes(), None, Some(&mut output))? };
            Ok((
                output.context("creating an effect vertex shader")?,
                bytes.as_bytes().to_vec(),
            ))
        };
        let fragment = |shader| -> Result<ID3D11PixelShader> {
            let bytes = RawShaderBytes::effect(shader)?;
            let mut output = None;
            // SAFETY: The bytes are compiled pixel shader bytecode.
            unsafe { device.CreatePixelShader(bytes.as_bytes(), None, Some(&mut output))? };
            output.context("creating an effect pixel shader")
        };

        let (mesh_vertex, mesh_vertex_bytes) = vertex(EffectShader::MeshVertex)?;
        let mesh_input_layout = create_mesh_input_layout(device, &mesh_vertex_bytes)?;
        // SAFETY: The format is a valid render target format.
        let supports_multisampling =
            unsafe { device.CheckMultisampleQualityLevels(MESH_FORMAT, MESH_SAMPLE_COUNT) }
                .is_ok_and(|quality_levels| quality_levels > 0);

        Ok(Self {
            full_screen_vertex: vertex(EffectShader::FullScreenVertex)?.0,
            capture_fragment: fragment(EffectShader::CaptureFragment)?,
            downsample_fragment: fragment(EffectShader::DownsampleFragment)?,
            blur_fragment: fragment(EffectShader::BlurFragment)?,
            glass_vertex: vertex(EffectShader::GlassVertex)?.0,
            glass_fragment: fragment(EffectShader::GlassFragment)?,
            mesh_vertex,
            mesh_fragment: fragment(EffectShader::MeshFragment)?,
            mesh_input_layout,
            composite_vertex: vertex(EffectShader::MeshCompositeVertex)?.0,
            composite_fragment: fragment(EffectShader::MeshCompositeFragment)?,
            premultiplied_blend: create_blend(device, true)?,
            opaque_blend: create_blend(device, false)?,
            no_depth: create_depth(device, None)?,
            mesh_depth: create_depth(device, Some((D3D11_COMPARISON_LESS, true)))?,
            // Like every other batch, a composited mesh is hidden by the
            // opaque quads above it.
            composite_depth: create_depth(device, Some((D3D11_COMPARISON_GREATER, false)))?,
            sampler: create_linear_sampler(device)?,
            globals: Some(create_constant_buffer(
                device,
                std::mem::size_of::<EffectGlobals>(),
            )?),
            uniforms: Some(create_constant_buffer(
                device,
                std::mem::size_of::<GlassUniforms>(),
            )?),
            vertices: DynamicBuffer::new(D3D11_BIND_VERTEX_BUFFER),
            indices: DynamicBuffer::new(D3D11_BIND_INDEX_BUFFER),
            mesh_samples: if supports_multisampling {
                MESH_SAMPLE_COUNT
            } else {
                1
            },
            backdrop: None,
            blur_targets: Vec::new(),
            glass_sizes: GlassTextureSizes::default(),
            mesh_targets: Vec::new(),
        })
    }

    /// Plans the frame's effects, sizes the textures they draw into, and
    /// uploads the meshes.
    pub(crate) fn prepare(
        &mut self,
        device: &ID3D11Device,
        device_context: &ID3D11DeviceContext,
        scene: &Scene,
        target_size: Size<DevicePixels>,
    ) -> Result<EffectsFrame> {
        let glass = if scene.has_glass() {
            let plan = GlassFramePlan::new(scene, target_size, &self.glass_sizes);
            self.ensure_glass_textures(device, &plan.sizes)?;
            plan
        } else {
            GlassFramePlan::default()
        };

        let globals = EffectGlobals {
            viewport_size: [target_size.width.0 as f32, target_size.height.0 as f32],
            // Every effect blends premultiplied color.
            premultiplied_alpha: 1,
            ..Default::default()
        };
        if let Some(buffer) = &self.globals {
            write_constants(device_context, buffer, as_bytes(&globals))?;
        }

        let mut meshes = Vec::with_capacity(scene.meshes.len());
        let mut vertex_parts = Vec::with_capacity(scene.meshes.len());
        let mut index_parts = Vec::with_capacity(scene.meshes.len());
        let mut vertex_count = 0;
        let mut index_count = 0;
        for (index, mesh) in scene.meshes.iter().enumerate() {
            self.ensure_mesh_target(device, index, mesh.texture_size())?;
            meshes.push(MeshDraw {
                base_vertex: i32::try_from(vertex_count).context("mesh has too many vertices")?,
                first_index: index_count,
                index_count: mesh.mesh.index_count(),
            });
            vertex_parts.push(mesh.mesh.vertex_bytes());
            index_parts.push(mesh.mesh.index_bytes());
            vertex_count += mesh.mesh.vertices.len() as u32;
            index_count += mesh.mesh.index_count();
        }
        self.mesh_targets.truncate(scene.meshes.len().max(1));
        self.vertices.write(device, device_context, &vertex_parts)?;
        self.indices.write(device, device_context, &index_parts)?;

        Ok(EffectsFrame { glass, meshes })
    }

    fn ensure_glass_textures(
        &mut self,
        device: &ID3D11Device,
        sizes: &GlassTextureSizes,
    ) -> Result<()> {
        if self.backdrop.is_none() || sizes.pyramid != self.glass_sizes.pyramid {
            let capture = create_texture(
                device,
                TextureSpec {
                    size: sizes.pyramid,
                    format: TARGET_FORMAT,
                    bind: D3D11_BIND_SHADER_RESOURCE,
                    levels: 1,
                    samples: 1,
                },
            )?;
            let pyramid = create_texture(
                device,
                TextureSpec {
                    size: sizes.pyramid,
                    format: EFFECT_FORMAT,
                    bind: D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
                    levels: PYRAMID_LEVELS,
                    samples: 1,
                },
            )?;
            let mut level_targets = Vec::new();
            let mut level_views = Vec::new();
            for level in 0..PYRAMID_LEVELS {
                level_targets.push(render_target_view(device, &pyramid, EFFECT_FORMAT, level)?);
                level_views.push(shader_resource_view(
                    device,
                    &pyramid,
                    EFFECT_FORMAT,
                    level..level + 1,
                )?);
            }
            self.backdrop = Some(BackdropTextures {
                capture_view: shader_resource_view(device, &capture, TARGET_FORMAT, 0..1)?,
                capture,
                pyramid_view: shader_resource_view(
                    device,
                    &pyramid,
                    EFFECT_FORMAT,
                    0..PYRAMID_LEVELS,
                )?,
                level_targets,
                level_views,
            });
        }
        for (index, &size) in sizes.blurs.iter().enumerate() {
            if self.blur_targets.len() > index && self.glass_sizes.blurs.get(index) == Some(&size) {
                continue;
            }
            let targets = BlurTargets {
                horizontal: render_texture(device, size, EFFECT_FORMAT)?.1,
                vertical: render_texture(device, size, EFFECT_FORMAT)?.1,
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
        device: &ID3D11Device,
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
        let multisampled = if self.mesh_samples > 1 {
            let texture = create_texture(
                device,
                TextureSpec {
                    size,
                    format: MESH_FORMAT,
                    bind: D3D11_BIND_RENDER_TARGET,
                    levels: 1,
                    samples: self.mesh_samples,
                },
            )?;
            let mut target = None;
            // SAFETY: The texture is a multisampled render target.
            unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut target))? };
            Some((texture, target))
        } else {
            None
        };
        let depth_texture = create_texture(
            device,
            TextureSpec {
                size,
                format: DXGI_FORMAT_D32_FLOAT,
                bind: D3D11_BIND_DEPTH_STENCIL,
                levels: 1,
                samples: self.mesh_samples,
            },
        )?;
        let mut depth = None;
        // SAFETY: The texture is a depth buffer.
        unsafe { device.CreateDepthStencilView(&depth_texture, None, Some(&mut depth))? };
        let (resolved, resolved_texture) = render_texture(device, size, MESH_FORMAT)?;
        let target = MeshTarget {
            multisampled,
            depth,
            resolved,
            resolved_texture,
            size,
        };
        if index < self.mesh_targets.len() {
            self.mesh_targets[index] = target;
        } else {
            self.mesh_targets.push(target);
        }
        Ok(())
    }

    /// Rasterizes every mesh of the frame into its texture. This changes the
    /// bound render targets, so it runs before the frame binds its own.
    pub(crate) fn encode_meshes(
        &self,
        device_context: &ID3D11DeviceContext,
        scene: &Scene,
        frame: &EffectsFrame,
    ) -> Result<()> {
        if frame.meshes.is_empty() {
            return Ok(());
        }
        let stride = std::mem::size_of::<MeshVertex>() as u32;
        let offset = 0;
        // SAFETY: Every bound object outlives the draws, and the buffers hold
        // the frame's mesh geometry at the offsets `prepare` recorded.
        unsafe {
            device_context.IASetInputLayout(&self.mesh_input_layout);
            device_context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            device_context.IASetVertexBuffers(
                0,
                1,
                Some(&self.vertices.buffer),
                Some(&stride),
                Some(&offset),
            );
            device_context.IASetIndexBuffer(self.indices.buffer.as_ref(), DXGI_FORMAT_R32_UINT, 0);
            device_context.VSSetShader(&self.mesh_vertex, None);
            device_context.PSSetShader(&self.mesh_fragment, None);
            device_context.OMSetBlendState(&self.opaque_blend, None, 0xFFFFFFFF);
            device_context.OMSetDepthStencilState(&self.mesh_depth, 0);
            self.bind_constants(device_context);
        }
        for ((mesh, draw), target) in scene
            .meshes
            .iter()
            .zip(&frame.meshes)
            .zip(&self.mesh_targets)
        {
            if draw.index_count == 0 {
                continue;
            }
            let color_target = match &target.multisampled {
                Some((_, view)) => view,
                None => &target.resolved_texture.target,
            };
            let color_target = color_target.as_ref().context("mesh target view missing")?;
            let depth = target.depth.as_ref().context("mesh depth view missing")?;
            write_uniforms(self, device_context, mesh.uniforms().as_bytes())?;
            // SAFETY: The views belong to this mesh's textures, which live
            // as long as `self`.
            unsafe {
                device_context
                    .OMSetRenderTargets(Some(slice::from_ref(&Some(color_target.clone()))), depth);
                device_context.ClearRenderTargetView(color_target, &[0.; 4]);
                device_context.ClearDepthStencilView(depth, D3D11_CLEAR_DEPTH.0, 1.0, 0);
                device_context.RSSetViewports(Some(&[full_viewport(target.size)]));
                device_context.DrawIndexed(draw.index_count, draw.first_index, draw.base_vertex);
                if let Some((multisampled, _)) = &target.multisampled {
                    device_context.OMSetRenderTargets(None, None);
                    device_context.ResolveSubresource(
                        &target.resolved,
                        0,
                        multisampled,
                        0,
                        MESH_FORMAT,
                    );
                }
            }
        }
        // SAFETY: Unbinding has no preconditions. Leaving no input layout
        // bound keeps the renderer's own pipelines, which have none, valid.
        unsafe {
            device_context.OMSetRenderTargets(None, None);
            device_context.IASetInputLayout(None);
        }
        Ok(())
    }

    /// Composites the rasterized meshes in `range` within the frame's pass.
    pub(crate) fn draw_meshes(
        &self,
        device_context: &ID3D11DeviceContext,
        scene: &Scene,
        range: std::ops::Range<usize>,
    ) -> Result<()> {
        // SAFETY: Every bound object outlives the draws.
        unsafe {
            device_context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            device_context.VSSetShader(&self.composite_vertex, None);
            device_context.PSSetShader(&self.composite_fragment, None);
            device_context.OMSetBlendState(&self.premultiplied_blend, None, 0xFFFFFFFF);
            device_context.OMSetDepthStencilState(&self.composite_depth, 0);
            self.bind_constants(device_context);
        }
        for index in range {
            let (Some(mesh), Some(target)) =
                (scene.meshes.get(index), self.mesh_targets.get(index))
            else {
                continue;
            };
            write_uniforms(self, device_context, mesh.composite_uniforms().as_bytes())?;
            // SAFETY: The view belongs to this mesh's texture, which isn't
            // bound as a render target.
            unsafe {
                device_context.PSSetShaderResources(
                    TEXTURES_REGISTER,
                    Some(slice::from_ref(&target.resolved_texture.view)),
                );
                device_context.Draw(4, 0);
            }
        }
        unbind_textures(device_context);
        Ok(())
    }

    /// Draws glass batch `index` of the frame over `target`, from what the
    /// target holds so far. This changes the bound render targets and
    /// viewport, which the frame binds again before it continues.
    pub(crate) fn encode_glass(
        &self,
        device_context: &ID3D11DeviceContext,
        frame: &EffectsFrame,
        index: usize,
        target: &ID3D11Texture2D,
        target_view: &ID3D11RenderTargetView,
        target_size: Size<DevicePixels>,
    ) -> Result<()> {
        let Some(Some(batch)) = frame.glass.batches.get(index) else {
            return Ok(());
        };
        let backdrop = self
            .backdrop
            .as_ref()
            .context("glass backdrop textures missing")?;
        let region = batch.region;

        // SAFETY: The region lies within the target, which the plan clipped
        // it to, and within the capture texture, which the plan sized for it.
        unsafe {
            device_context.OMSetRenderTargets(None, None);
            device_context.CopySubresourceRegion(
                &backdrop.capture,
                0,
                0,
                0,
                0,
                target,
                0,
                Some(&D3D11_BOX {
                    left: region.x,
                    top: region.y,
                    front: 0,
                    right: region.x + region.width,
                    bottom: region.y + region.height,
                    back: 1,
                }),
            );
            device_context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            device_context.VSSetShader(&self.full_screen_vertex, None);
            device_context.OMSetBlendState(&self.opaque_blend, None, 0xFFFFFFFF);
            device_context.OMSetDepthStencilState(&self.no_depth, 0);
            self.bind_constants(device_context);
        }

        let full_screen = |fragment: &ID3D11PixelShader,
                           destination: &Option<ID3D11RenderTargetView>,
                           size: (u32, u32),
                           uniforms: &[u8],
                           source: &Option<ID3D11ShaderResourceView>|
         -> Result<()> {
            let destination = destination.as_ref().context("effect target view missing")?;
            write_uniforms(self, device_context, uniforms)?;
            // SAFETY: The source and destination are different textures, or
            // different levels of the pyramid, and outlive the draw.
            unsafe {
                device_context
                    .OMSetRenderTargets(Some(slice::from_ref(&Some(destination.clone()))), None);
                device_context.ClearRenderTargetView(destination, &[0.; 4]);
                device_context.RSSetViewports(Some(&[full_viewport(size)]));
                device_context.PSSetShader(fragment, None);
                device_context
                    .PSSetShaderResources(TEXTURES_REGISTER, Some(slice::from_ref(source)));
                device_context.Draw(3, 0);
                // The next pass may render into what this one read.
                unbind_textures(device_context);
                device_context.OMSetRenderTargets(None, None);
            }
            Ok(())
        };

        let level_target = |level: u32| {
            backdrop
                .level_targets
                .get(level as usize)
                .context("glass pyramid level missing")
        };
        let level_view = |level: u32| {
            backdrop
                .level_views
                .get(level as usize)
                .context("glass pyramid level missing")
        };
        let capture_uniforms = batch.downsamples.first().copied().unwrap_or_default();
        full_screen(
            &self.capture_fragment,
            level_target(0)?,
            region.level_size(0),
            capture_uniforms.as_bytes(),
            &backdrop.capture_view,
        )?;
        for (level, uniforms) in (1..).zip(&batch.downsamples) {
            full_screen(
                &self.downsample_fragment,
                level_target(level)?,
                region.level_size(level),
                uniforms.as_bytes(),
                level_view(level - 1)?,
            )?;
        }
        for (blur, targets) in batch.blurs.iter().zip(&self.blur_targets) {
            let used = region.level_size(blur.level);
            full_screen(
                &self.blur_fragment,
                &targets.horizontal.target,
                used,
                blur.horizontal.as_bytes(),
                level_view(blur.level)?,
            )?;
            full_screen(
                &self.blur_fragment,
                &targets.vertical.target,
                used,
                blur.vertical.as_bytes(),
                &targets.horizontal.view,
            )?;
        }

        let target_size = (
            target_size.width.0.max(1) as u32,
            target_size.height.0.max(1) as u32,
        );
        // SAFETY: Every bound object outlives the draws.
        unsafe {
            device_context
                .OMSetRenderTargets(Some(slice::from_ref(&Some(target_view.clone()))), None);
            device_context.RSSetViewports(Some(&[full_viewport(target_size)]));
            device_context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            device_context.VSSetShader(&self.glass_vertex, None);
            device_context.PSSetShader(&self.glass_fragment, None);
            device_context.OMSetBlendState(&self.premultiplied_blend, None, 0xFFFFFFFF);
        }
        for draw in &batch.draws {
            let blurred = match draw.blur {
                Some(index) => {
                    &self
                        .blur_targets
                        .get(index)
                        .context("glass blur missing")?
                        .vertical
                        .view
                }
                None => &backdrop.pyramid_view,
            };
            write_uniforms(self, device_context, draw.uniforms.as_bytes())?;
            // SAFETY: The views belong to textures that aren't bound as
            // render targets, and outlive the draw.
            unsafe {
                device_context.PSSetShaderResources(
                    TEXTURES_REGISTER,
                    Some(&[blurred.clone(), backdrop.pyramid_view.clone()]),
                );
                device_context.Draw(4, 0);
            }
        }
        unbind_textures(device_context);
        Ok(())
    }

    /// Binds the effect constant buffers and sampler to both stages.
    ///
    /// # Safety
    ///
    /// The device context must be the one the buffers were made for.
    unsafe fn bind_constants(&self, device_context: &ID3D11DeviceContext) {
        let buffers = [self.globals.clone(), self.uniforms.clone()];
        // SAFETY: The caller guarantees the context matches.
        unsafe {
            device_context.VSSetConstantBuffers(GLOBALS_REGISTER, Some(&buffers));
            device_context.PSSetConstantBuffers(GLOBALS_REGISTER, Some(&buffers));
            device_context.PSSetSamplers(SAMPLER_REGISTER, Some(slice::from_ref(&self.sampler)));
        }
    }
}

// The registers are adjacent, which `bind_constants` relies on.
const _: () = assert!(UNIFORMS_REGISTER == GLOBALS_REGISTER + 1);

fn write_uniforms(
    effects: &DirectXEffects,
    device_context: &ID3D11DeviceContext,
    bytes: &[u8],
) -> Result<()> {
    let buffer = effects
        .uniforms
        .as_ref()
        .context("effect uniforms missing")?;
    write_constants(device_context, buffer, bytes)
}

fn write_constants(
    device_context: &ID3D11DeviceContext,
    buffer: &ID3D11Buffer,
    bytes: &[u8],
) -> Result<()> {
    anyhow::ensure!(
        bytes.len() <= std::mem::size_of::<GlassUniforms>(),
        "effect constants exceed their buffer"
    );
    // SAFETY: The buffer is a dynamic constant buffer at least as large as
    // any effect's constants, and the mapping is released right after.
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        device_context.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.pData.cast::<u8>(), bytes.len());
        device_context.Unmap(buffer, 0);
    }
    Ok(())
}

fn unbind_textures(device_context: &ID3D11DeviceContext) {
    // SAFETY: Unbinding has no preconditions.
    unsafe { device_context.PSSetShaderResources(TEXTURES_REGISTER, Some(&[None, None])) };
}

fn as_bytes(globals: &EffectGlobals) -> &[u8] {
    // SAFETY: `EffectGlobals` is `repr(C)` and holds only 4-byte fields, so
    // it has no padding and every byte is initialized.
    unsafe {
        slice::from_raw_parts(
            (globals as *const EffectGlobals).cast::<u8>(),
            std::mem::size_of::<EffectGlobals>(),
        )
    }
}

fn full_viewport((width, height): (u32, u32)) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT {
        TopLeftX: 0.,
        TopLeftY: 0.,
        Width: width as f32,
        Height: height as f32,
        MinDepth: 0.,
        MaxDepth: 1.,
    }
}

#[derive(Clone, Copy)]
struct TextureSpec {
    size: (u32, u32),
    format: DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
    levels: u32,
    samples: u32,
}

fn create_texture(device: &ID3D11Device, spec: TextureSpec) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: spec.size.0.max(1),
        Height: spec.size.1.max(1),
        MipLevels: spec.levels.max(1),
        ArraySize: 1,
        Format: spec.format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: spec.samples.max(1),
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: spec.bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut texture = None;
    // SAFETY: The description is complete and the sizes are positive.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    texture.context("allocating an effect texture")
}

/// A single-level texture to render into and read from.
fn render_texture(
    device: &ID3D11Device,
    size: (u32, u32),
    format: DXGI_FORMAT,
) -> Result<(ID3D11Texture2D, RenderTexture)> {
    let texture = create_texture(
        device,
        TextureSpec {
            size,
            format,
            bind: D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET,
            levels: 1,
            samples: 1,
        },
    )?;
    let views = RenderTexture {
        target: render_target_view(device, &texture, format, 0)?,
        view: shader_resource_view(device, &texture, format, 0..1)?,
    };
    Ok((texture, views))
}

fn render_target_view(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    level: u32,
) -> Result<Option<ID3D11RenderTargetView>> {
    let desc = D3D11_RENDER_TARGET_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_RTV { MipSlice: level },
        },
    };
    let mut view = None;
    // SAFETY: The level lies within the texture's levels.
    unsafe { device.CreateRenderTargetView(texture, Some(&desc), Some(&mut view))? };
    Ok(view)
}

fn shader_resource_view(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
    format: DXGI_FORMAT,
    levels: std::ops::Range<u32>,
) -> Result<Option<ID3D11ShaderResourceView>> {
    let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV {
                MostDetailedMip: levels.start,
                MipLevels: levels.end - levels.start,
            },
        },
    };
    let mut view = None;
    // SAFETY: The levels lie within the texture's levels.
    unsafe { device.CreateShaderResourceView(texture, Some(&desc), Some(&mut view))? };
    Ok(view)
}

fn create_dynamic_buffer(
    device: &ID3D11Device,
    size: usize,
    bind: D3D11_BIND_FLAG,
) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: u32::try_from(size).context("effect buffer size overflows u32")?,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut buffer = None;
    // SAFETY: The description is complete.
    unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer))? };
    buffer.context("allocating an effect buffer")
}

fn create_constant_buffer(device: &ID3D11Device, size: usize) -> Result<ID3D11Buffer> {
    anyhow::ensure!(
        size.is_multiple_of(16),
        "constant buffers are sized in 16 bytes"
    );
    create_dynamic_buffer(device, size, D3D11_BIND_CONSTANT_BUFFER)
}

/// Mesh vertices as `MeshVertex` lays them out: three float vectors, which
/// the translated vertex shader reads as `LOC0` to `LOC2`.
fn create_mesh_input_layout(
    device: &ID3D11Device,
    vertex_shader: &[u8],
) -> Result<ID3D11InputLayout> {
    let element = |index: u32| D3D11_INPUT_ELEMENT_DESC {
        SemanticName: windows::core::s!("LOC"),
        SemanticIndex: index,
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        InputSlot: 0,
        AlignedByteOffset: index * 16,
        InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
        InstanceDataStepRate: 0,
    };
    let elements = [element(0), element(1), element(2)];
    let mut layout = None;
    // SAFETY: The elements match the vertex shader's input signature.
    unsafe { device.CreateInputLayout(&elements, vertex_shader, Some(&mut layout))? };
    layout.context("creating the mesh input layout")
}

fn create_blend(device: &ID3D11Device, premultiplied: bool) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    let target = &mut desc.RenderTarget[0];
    target.BlendEnable = premultiplied.into();
    target.BlendOp = D3D11_BLEND_OP_ADD;
    target.BlendOpAlpha = D3D11_BLEND_OP_ADD;
    target.SrcBlend = D3D11_BLEND_ONE;
    target.SrcBlendAlpha = D3D11_BLEND_ONE;
    target.DestBlend = if premultiplied {
        D3D11_BLEND_INV_SRC_ALPHA
    } else {
        D3D11_BLEND_ZERO
    };
    target.DestBlendAlpha = target.DestBlend;
    target.RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
    let mut state = None;
    // SAFETY: The description is complete.
    unsafe { device.CreateBlendState(&desc, Some(&mut state))? };
    state.context("creating an effect blend state")
}

/// A depth state that compares with `test` and writes depth if asked, or
/// ignores depth.
fn create_depth(
    device: &ID3D11Device,
    test: Option<(D3D11_COMPARISON_FUNC, bool)>,
) -> Result<ID3D11DepthStencilState> {
    let stencil = D3D11_DEPTH_STENCILOP_DESC {
        StencilFailOp: D3D11_STENCIL_OP_KEEP,
        StencilDepthFailOp: D3D11_STENCIL_OP_KEEP,
        StencilPassOp: D3D11_STENCIL_OP_KEEP,
        StencilFunc: D3D11_COMPARISON_ALWAYS,
    };
    let (enabled, function, write) = match test {
        Some((function, write)) => (true, function, write),
        None => (false, D3D11_COMPARISON_ALWAYS, false),
    };
    let desc = D3D11_DEPTH_STENCIL_DESC {
        DepthEnable: enabled.into(),
        DepthWriteMask: if write {
            D3D11_DEPTH_WRITE_MASK_ALL
        } else {
            D3D11_DEPTH_WRITE_MASK_ZERO
        },
        DepthFunc: function,
        StencilEnable: false.into(),
        StencilReadMask: D3D11_DEFAULT_STENCIL_READ_MASK as u8,
        StencilWriteMask: D3D11_DEFAULT_STENCIL_WRITE_MASK as u8,
        FrontFace: stencil,
        BackFace: stencil,
    };
    let mut state = None;
    // SAFETY: The description is complete.
    unsafe { device.CreateDepthStencilState(&desc, Some(&mut state))? };
    state.context("creating an effect depth state")
}

fn create_linear_sampler(device: &ID3D11Device) -> Result<Option<ID3D11SamplerState>> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D11_COMPARISON_ALWAYS,
        BorderColor: [0.; 4],
        MinLOD: 0.,
        MaxLOD: D3D11_FLOAT32_MAX,
    };
    let mut sampler = None;
    // SAFETY: The description is complete.
    unsafe { device.CreateSamplerState(&desc, Some(&mut sampler))? };
    Ok(sampler)
}

// The input layout reads three float vectors per vertex.
const _: () = assert!(std::mem::size_of::<MeshVertex>() == 48);
