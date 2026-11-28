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

// --- glass --- //

struct GlassParams {
    bounds: vec4<f32>,
    content_mask: vec4<f32>,
    backdrop: vec4<f32>,
    backdrop_scale: vec4<f32>,
    backdrop_limit: vec4<f32>,
    tint: vec4<f32>,
    rim: vec4<f32>,
    shadow: vec4<f32>,
    glow_color: vec4<f32>,
    glow: vec4<f32>,
    light: vec4<f32>,
    optics: vec4<f32>,
    surface: vec4<f32>,
    shading: vec4<f32>,
    state: vec4<f32>,
    // Per shape: origin and size, then the top left, top right, bottom
    // right and bottom left corner radii.
    shapes: array<vec4<f32>, 8>,
}

@group(1) @binding(0) var<uniform> glass: GlassParams;

struct GlassVarying {
    @builtin(position) position: vec4<f32>,
}

@vertex
fn vs_glass(@builtin(vertex_index) vertex_id: u32) -> GlassVarying {
    var out: GlassVarying;
    out.position = to_device_position(clipped_corner(unit_vertex(vertex_id), glass.bounds, glass.content_mask));
    return out;
}

// Signed distance to one shape's edge, negative inside. Corners follow a
// superellipse of the corner exponent: 2 is a circle, larger is smoother.
fn shape_distance(position: vec2<f32>, index: u32) -> f32 {
    let rect = glass.shapes[index * 2u];
    let radii = glass.shapes[index * 2u + 1u];
    let half_size = rect.zw * 0.5;
    let from_center = position - (rect.xy + half_size);
    var radius = select(radii.w, radii.x, from_center.y < 0.0);
    if (from_center.x >= 0.0) {
        radius = select(radii.z, radii.y, from_center.y < 0.0);
    }
    radius = min(radius, min(half_size.x, half_size.y));
    let corner = abs(from_center) - half_size + radius;
    let outside = max(corner, vec2<f32>(0.0));
    let exponent = glass.surface.w;
    let largest = max(outside.x, outside.y);
    var corner_distance = 0.0;
    if (largest > 0.0) {
        let ratio = outside / largest;
        corner_distance = largest * pow(pow(ratio.x, exponent) + pow(ratio.y, exponent), 1.0 / exponent);
    }
    return corner_distance + min(max(corner.x, corner.y), 0.0) - radius;
}

// Signed distance to the glass: its shapes, melted together within the
// merge distance by a polynomial smooth minimum.
fn glass_distance(position: vec2<f32>) -> f32 {
    let count = u32(glass.state.z);
    let merge = glass.surface.y;
    var distance = shape_distance(position, 0u);
    for (var index = 1u; index < count; index += 1u) {
        let other = shape_distance(position, index);
        if (merge > 0.0) {
            let blend = max(merge - abs(distance - other), 0.0) / merge;
            distance = min(distance, other) - blend * blend * merge * 0.25;
        } else {
            distance = min(distance, other);
        }
    }
    return distance;
}

// The outward direction of the glass's edge at `position`.
fn glass_normal(position: vec2<f32>) -> vec2<f32> {
    let dx = glass_distance(position + vec2<f32>(1.0, 0.0)) - glass_distance(position - vec2<f32>(1.0, 0.0));
    let dy = glass_distance(position + vec2<f32>(0.0, 1.0)) - glass_distance(position - vec2<f32>(0.0, 1.0));
    let gradient = vec2<f32>(dx, dy);
    let length_squared = dot(gradient, gradient);
    if (length_squared < 1e-8) {
        return vec2<f32>(0.0);
    }
    return gradient * inverseSqrt(length_squared);
}

// The blurred backdrop at a window position, in linear light.
fn blurred_backdrop(position: vec2<f32>) -> vec3<f32> {
    let uv = min(max(position - glass.backdrop.xy, vec2<f32>(0.0)) * glass.backdrop_scale.xy, glass.backdrop_limit.xy);
    return textureSampleLevel(t_primary, s_linear, uv, 0.0).rgb;
}

// The unblurred backdrop pyramid at a window position and level.
fn backdrop_level(position: vec2<f32>, level: f32) -> vec3<f32> {
    let uv = min(max(position - glass.backdrop.xy, vec2<f32>(0.0)) * glass.backdrop_scale.zw, glass.backdrop_limit.zw);
    return textureSampleLevel(t_secondary, s_linear, uv, level).rgb;
}

// An approximation of the error function, within 2e-4.
fn erf_approx(x: f32) -> f32 {
    let s = sign(x);
    let a = abs(x);
    let t = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
    let t2 = t * t;
    return s - s / (t2 * t2);
}

// How strong the drop shadow is beneath `position`: deeper over busy content,
// where it separates the glass from detail, and lighter over plain light
// backgrounds, where a strong shadow looks dirty.
fn adaptive_shadow(position: vec2<f32>) -> f32 {
    let sharp = backdrop_level(position, 0.0);
    let coarse = backdrop_level(position, BACKDROP_DETAIL_LEVEL);
    let detail = length(sharp - coarse);
    let brightness = dot(coarse, LUMA);
    let adapted = clamp(0.55 + 2.5 * detail + 0.6 * (1.0 - brightness), 0.35, 1.6);
    return mix(1.0, adapted, glass.shading.w);
}

@fragment
fn fs_glass(input: GlassVarying) -> @location(0) vec4<f32> {
    let position = input.position.xy;
    let materialize = glass.state.x;
    let distance = glass_distance(position);
    let coverage = saturate(0.5 - distance);

    // The drop shadow, in the target's sRGB encoding, premultiplied.
    var shadow_alpha = 0.0;
    if (glass.shadow.a > 0.0 && coverage < 1.0) {
        let shadow_distance = glass_distance(position - glass.shading.yz);
        let falloff = 0.5 - 0.5 * erf_approx(shadow_distance / (glass.shading.x * 1.4142135));
        shadow_alpha = glass.shadow.a * falloff * adaptive_shadow(position) * materialize;
    }
    let shadow = glass.shadow.rgb * shadow_alpha;
    if (coverage <= 0.0) {
        return finish_color(shadow, shadow_alpha);
    }

    // How far into the rim the position is: 0 at the edge, 1 where the
    // surface turns flat.
    let depth = saturate(-distance / glass.optics.z);
    let rim_side = 1.0 - depth;
    let normal = glass_normal(position);

    // The rim's height follows a squircle, h(t) = (1 - (1 - t)^4)^(1/4), so
    // it is steep at the edge and flat inside. Snell's law turns its slope
    // into how far light bends, which stays bounded as the slope grows.
    let rim_side_4 = rim_side * rim_side * rim_side * rim_side;
    let slope = rim_side * rim_side * rim_side * pow(max(1.0 - rim_side_4, 1e-4), -0.75);
    let tilt = atan(slope);
    let deviation = tilt - asin(sin(tilt) / GLASS_IOR);
    let bend = deviation / (HALF_PI - asin(1.0 / GLASS_IOR));

    // Refraction pulls in the backdrop from further out along the normal,
    // and disperses each channel by a slightly different amount.
    let displacement = normal * glass.optics.w * bend * materialize;
    let dispersion = glass.surface.x;
    var body = vec3<f32>(
        blurred_backdrop(position + displacement * (1.0 + dispersion)).r,
        blurred_backdrop(position + displacement).g,
        blurred_backdrop(position + displacement * (1.0 - dispersion)).b,
    );
    if (materialize < 1.0) {
        body = mix(backdrop_level(position, 0.0), body, materialize);
    }

    // Vibrancy: the backdrop's colors are saturated beneath the tint.
    let backdrop_luma = dot(body, LUMA);
    body = max(mix(vec3<f32>(backdrop_luma), body, mix(1.0, glass.optics.y, materialize)), vec3<f32>(0.0));

    // The tint is colored glass, not a flat overlay: its lightness follows
    // the backdrop's within the tone range.
    let tint = srgb_to_linear(glass.tint.rgb);
    let tint_luma = max(dot(tint, LUMA), 1e-4);
    let tone = mix(tint_luma, backdrop_luma, glass.state.y * glass.shading.w);
    let toned_tint = min(tint * (tone / tint_luma), vec3<f32>(1.0));
    body = mix(body, toned_tint, glass.tint.a * materialize);

    // Light: the rim facing away from the light is shaded, the Fresnel
    // highlight is brightest where the rim faces the light, with a weaker
    // reflection on the opposite side, and a thin line marks the edge.
    let facing = dot(normal, glass.light.xy);
    let toward = saturate(facing);
    let away = saturate(-facing);
    let rim_strength = glass.rim.a * materialize;
    let shade = glass.light.w * materialize * rim_side * rim_side * pow(away, 1.5);
    body *= 1.0 - shade;
    // Schlick's Fresnel term without its constant 4%, which a directional
    // light only adds where the surface turns: the flat middle stays clear.
    let fresnel = pow(1.0 - cos(tilt), 5.0);
    var highlight = glass.light.z * fresnel * (toward * toward + 0.45 * away * away);
    let line = saturate(1.0 - (-distance) / max(glass.surface.z, 0.5));
    highlight += line * (0.35 + 0.65 * saturate(toward + 0.5 * away));
    body += srgb_to_linear(glass.rim.rgb) * highlight * rim_strength;

    // The glow where the glass is touched spreads towards the rim.
    if (glass.glow_color.a > 0.0) {
        let reach = 1.0 - smoothstep(0.0, glass.glow.z, length(position - glass.glow.xy));
        let glow = glass.glow_color.a * materialize * reach * (0.4 + 0.6 * rim_side);
        body += srgb_to_linear(glass.glow_color.rgb) * glow;
    }

    let color = saturate(linear_to_srgb(saturate(body)) + vec3<f32>(dither(position) / 510.0));
    let alpha = coverage + shadow_alpha * (1.0 - coverage);
    return finish_color(color * coverage + shadow * (1.0 - coverage), alpha);
}

// --- meshes --- //

struct MeshParams {
    viewport: vec4<f32>,
    light: vec4<f32>,
    material: vec4<f32>,
}

@group(1) @binding(0) var<uniform> mesh: MeshParams;

struct MeshVertex {
    @location(0) position: vec4<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) color: vec4<f32>,
}

struct MeshVarying {
    @builtin(position) position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
}

@vertex
fn vs_mesh(vertex: MeshVertex) -> MeshVarying {
    let device = vertex.position.xy * mesh.viewport.z;
    var out: MeshVarying;
    out.position = vec4<f32>(device / mesh.viewport.xy * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), vertex.position.z, 1.0);
    out.normal = vertex.normal.xyz;
    out.color = vertex.color;
    return out;
}

// Ambient and diffuse light, a Blinn-Phong highlight and a Fresnel rim light,
// in linear light.
@fragment
fn fs_mesh(input: MeshVarying) -> @location(0) vec4<f32> {
    var normal = normalize(input.normal);
    // Surfaces seen from behind are lit as their front.
    if (normal.z < 0.0) {
        normal = -normal;
    }
    let light = mesh.light.xyz;
    let view = vec3<f32>(0.0, 0.0, 1.0);
    let base = srgb_to_linear(input.color.rgb);
    let diffuse = max(dot(normal, light), 0.0) * mesh.material.x;
    let half_vector = normalize(light + view);
    let specular = pow(max(dot(normal, half_vector), 0.0), mesh.material.z) * mesh.material.y;
    let rim = pow(1.0 - max(dot(normal, view), 0.0), 3.0) * mesh.material.w;
    let color = base * (mesh.light.w + diffuse) + vec3<f32>(specular + rim);
    return vec4<f32>(linear_to_srgb(saturate(color)), input.color.a);
}

struct CompositeParams {
    bounds: vec4<f32>,
    content_mask: vec4<f32>,
    corner_radii: vec4<f32>,
}

@group(1) @binding(0) var<uniform> composite: CompositeParams;

@vertex
fn vs_mesh_composite(@builtin(vertex_index) vertex_id: u32) -> FullScreenVarying {
    var out: FullScreenVarying;
    out.position = to_device_position(clipped_corner(unit_vertex(vertex_id), composite.bounds, composite.content_mask));
    return out;
}

// Places a rasterized mesh, whose texture holds premultiplied color, within
// its rounded bounds.
@fragment
fn fs_mesh_composite(input: FullScreenVarying) -> @location(0) vec4<f32> {
    let position = input.position.xy;
    let local = position - composite.bounds.xy;
    let uv = local / vec2<f32>(textureDimensions(t_primary, 0));
    let color = textureSampleLevel(t_primary, s_linear, uv, 0.0);

    let half_size = composite.bounds.zw * 0.5;
    let from_center = local - half_size;
    let radii = composite.corner_radii;
    var radius = select(radii.w, radii.x, from_center.y < 0.0);
    if (from_center.x >= 0.0) {
        radius = select(radii.z, radii.y, from_center.y < 0.0);
    }
    let corner = abs(from_center) - half_size + radius;
    let distance = length(max(corner, vec2<f32>(0.0))) + min(max(corner.x, corner.y), 0.0) - radius;
    let clip = saturate(0.5 - distance);
    return finish_color(color.rgb * clip, color.a * clip);
}
