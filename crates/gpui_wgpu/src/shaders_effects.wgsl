// Effects that read textures the renderer draws itself: the glass backdrop
// (capture, downsampling, Gaussian blur and the glass surface), meshes
// (rasterizing and compositing) and the final copy of an offscreen frame.
//
// This module stands alone: it works with the storage-buffer and texture
// instance transports alike, since every effect reads one uniform block.
// `gpui::GlassUniforms`, `gpui::BlurUniforms`, `gpui::MeshUniforms` and
// `gpui::MeshCompositeUniforms` define the blocks' layouts.

struct GlobalParams {
    viewport_size: vec2<f32>,
    path_paint_base: u32,
    path_curve_base: u32,
    depth_scale: f32,
    quad_count: u32,
    premultiplied_alpha: u32,
    pad: u32,
}

@group(0) @binding(0) var<uniform> globals: GlobalParams;

@group(2) @binding(0) var t_primary: texture_2d<f32>;
@group(2) @binding(1) var t_secondary: texture_2d<f32>;
@group(2) @binding(2) var s_linear: sampler;

const LUMA: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
const HALF_PI: f32 = 1.5707964;
const GLASS_IOR: f32 = 1.5;
const BACKDROP_DETAIL_LEVEL: f32 = 3.0;

fn srgb_to_linear(srgb: vec3<f32>) -> vec3<f32> {
    let cutoff = srgb < vec3<f32>(0.04045);
    let higher = pow((max(srgb, vec3<f32>(0.0)) + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    let lower = srgb / vec3<f32>(12.92);
    return select(higher, lower, cutoff);
}

fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    let cutoff = linear < vec3<f32>(0.0031308);
    let higher = vec3<f32>(1.055) * pow(max(linear, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    let lower = linear * vec3<f32>(12.92);
    return select(higher, lower, cutoff);
}

fn to_device_position(position: vec2<f32>) -> vec4<f32> {
    let device_position = position / globals.viewport_size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    return vec4<f32>(device_position, 0.0, 1.0);
}

// The corner of a quad, from the vertex index of a four-vertex triangle strip.
fn unit_vertex(vertex_id: u32) -> vec2<f32> {
    return vec2<f32>(f32(vertex_id & 1u), 0.5 * f32(vertex_id & 2u));
}

// The part of `bounds` (origin, size) inside `mask` (origin, size), at a
// corner of the quad.
fn clipped_corner(unit: vec2<f32>, bounds: vec4<f32>, mask: vec4<f32>) -> vec2<f32> {
    let origin = max(bounds.xy, mask.xy);
    let corner = min(bounds.xy + bounds.zw, mask.xy + mask.zw);
    let size = max(corner - origin, vec2<f32>(0.0));
    return origin + unit * size;
}

// Writes the color for the target's alpha mode.
fn finish_color(premultiplied: vec3<f32>, alpha: f32) -> vec4<f32> {
    if (globals.premultiplied_alpha != 0u) {
        return vec4<f32>(premultiplied, alpha);
    }
    return vec4<f32>(premultiplied / max(alpha, 1e-6), alpha);
}

// Ordered (Bayer 4x4) dither threshold, in [-1, 1].
fn dither(position: vec2<f32>) -> f32 {
    let cell = vec2<u32>(position) & vec2<u32>(3u);
    let z = cell.x ^ cell.y;
    let threshold = ((z & 1u) << 3u) | ((cell.y & 1u) << 2u) | (z & 2u) | ((cell.y & 2u) >> 1u);
    return (f32(threshold) + 0.5) * (1.0 / 8.0) - 1.0;
}

// --- full-screen passes --- //

struct FullScreenVarying {
    @builtin(position) position: vec4<f32>,
}

// One triangle that covers the whole target.
@vertex
fn vs_full_screen(@builtin(vertex_index) vertex_id: u32) -> FullScreenVarying {
    let corner = vec2<f32>(f32((vertex_id << 1u) & 2u), f32(vertex_id & 2u));
    var out: FullScreenVarying;
    out.position = vec4<f32>(corner * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    return out;
}

// Copies a frame drawn offscreen to the window, as it is.
@fragment
fn fs_blit(input: FullScreenVarying) -> @location(0) vec4<f32> {
    return textureLoad(t_primary, vec2<i32>(input.position.xy), 0);
}

// Converts the captured backdrop to linear light, which the blur averages.
@fragment
fn fs_capture(input: FullScreenVarying) -> @location(0) vec4<f32> {
    let color = textureLoad(t_primary, vec2<i32>(input.position.xy), 0);
    return vec4<f32>(srgb_to_linear(color.rgb), color.a);
}

struct BlurParams {
    texel_size: vec2<f32>,
    limit: vec2<f32>,
    direction: vec2<f32>,
    sigma: f32,
    radius: f32,
}

@group(1) @binding(0) var<uniform> blur: BlurParams;

fn sample_source(uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(t_primary, s_linear, min(uv, blur.limit), 0.0);
}

// Halves the previous level with a 4x4 tent filter, [1, 3, 3, 1] / 8 along
// each axis: four bilinear taps three quarters of a texel from the centre.
@fragment
fn fs_downsample(input: FullScreenVarying) -> @location(0) vec4<f32> {
    let center = input.position.xy * 2.0 * blur.texel_size;
    let offset = 0.75 * blur.texel_size;
    return 0.25 * (
        sample_source(center + vec2<f32>(-offset.x, -offset.y)) +
        sample_source(center + vec2<f32>(offset.x, -offset.y)) +
        sample_source(center + vec2<f32>(-offset.x, offset.y)) +
        sample_source(center + vec2<f32>(offset.x, offset.y))
    );
}

// One axis of a separable Gaussian blur.
@fragment
fn fs_blur(input: FullScreenVarying) -> @location(0) vec4<f32> {
    let center = input.position.xy * blur.texel_size;
    let step = blur.direction * blur.texel_size;
    let radius = i32(blur.radius);
    if (radius <= 0 || blur.sigma <= 0.0) {
        return sample_source(center);
    }
    let falloff = -0.5 / (blur.sigma * blur.sigma);
    var sum = sample_source(center);
    var weights = 1.0;
    for (var tap = 1; tap <= radius; tap += 1) {
        let distance = f32(tap);
        let weight = exp(distance * distance * falloff);
        sum += weight * (sample_source(center + step * distance) + sample_source(center - step * distance));
        weights += 2.0 * weight;
    }
    return sum / weights;
}

