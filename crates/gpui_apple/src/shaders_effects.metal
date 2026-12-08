// Generated from crates/gpui_wgpu/src/shaders_effects.wgsl. Do not edit.
// Regenerate with `GPUI_UPDATE_EFFECT_SHADERS=1 cargo test -p gpui_wgpu effect_shaders`.

// language: metal2.1
#include <metal_stdlib>
#include <simd/simd.h>

using metal::uint;

struct GlobalParams {
    metal::float2 viewport_size;
    uint path_paint_base;
    uint path_curve_base;
    float depth_scale;
    uint quad_count;
    uint premultiplied_alpha;
    uint pad;
};
struct FullScreenVarying {
    metal::float4 position;
};
struct BlurParams {
    metal::float2 texel_size;
    metal::float2 limit;
    metal::float2 direction;
    float sigma;
    float radius;
};
struct type_9 {
    metal::float4 inner[8];
};
struct GlassParams {
    metal::float4 bounds;
    metal::float4 content_mask;
    metal::float4 backdrop;
    metal::float4 backdrop_scale;
    metal::float4 backdrop_limit;
    metal::float4 tint;
    metal::float4 rim;
    metal::float4 shadow;
    metal::float4 glow_color;
    metal::float4 glow;
    metal::float4 light;
    metal::float4 optics;
    metal::float4 surface;
    metal::float4 shading;
    metal::float4 state;
    metal::float4 motion;
    type_9 shapes;
};
struct GlassVarying {
    metal::float4 position;
};
struct MeshParams {
    metal::float4 viewport;
    metal::float4 light;
    metal::float4 material;
};
struct MeshVertex {
    metal::float4 position;
    metal::float4 normal;
    metal::float4 color;
};
struct MeshVarying {
    metal::float4 position;
    metal::float3 normal;
    metal::float4 color;
};
struct CompositeParams {
    metal::float4 bounds;
    metal::float4 content_mask;
    metal::float4 corner_radii;
};
constant metal::float3 LUMA = metal::float3(0.2126, 0.7152, 0.0722);
constant float HALF_PI = 1.5707964;
constant float GLASS_IOR = 1.5;
constant float BACKDROP_DETAIL_LEVEL = 3.0;
constant metal::float2 BUSY_DETAIL = metal::float2(0.04, 0.16);
constant metal::float2 BUSY_LEVELS = metal::float2(1.0, 4.0);
constant float BUSY_REACH = 6.0;

metal::float3 srgb_to_linear(
    metal::float3 srgb
) {
    metal::bool3 cutoff = srgb < metal::float3(0.04045);
    metal::float3 higher = metal::pow((metal::max(srgb, metal::float3(0.0)) + metal::float3(0.055)) / metal::float3(1.055), metal::float3(2.4));
    metal::float3 lower = srgb / metal::float3(12.92);
    return metal::select(higher, lower, cutoff);
}

metal::float3 linear_to_srgb(
    metal::float3 linear
) {
    metal::bool3 cutoff_1 = linear < metal::float3(0.0031308);
    metal::float3 higher_1 = (metal::float3(1.055) * metal::pow(metal::max(linear, metal::float3(0.0)), metal::float3(0.41666666))) - metal::float3(0.055);
    metal::float3 lower_1 = linear * metal::float3(12.92);
    return metal::select(higher_1, lower_1, cutoff_1);
}

metal::float4 to_device_position(
    metal::float2 position,
    constant GlobalParams& globals
) {
    metal::float2 _e3 = globals.viewport_size;
    metal::float2 device_position = ((position / _e3) * metal::float2(2.0, -2.0)) + metal::float2(-1.0, 1.0);
    return metal::float4(device_position, 0.0, 1.0);
}

metal::float2 unit_vertex(
    uint vertex_id_3
) {
    return metal::float2(static_cast<float>(vertex_id_3 & 1u), 0.5 * static_cast<float>(vertex_id_3 & 2u));
}

metal::float2 clipped_corner(
    metal::float2 unit,
    metal::float4 bounds,
    metal::float4 mask
) {
    metal::float2 origin = metal::max(bounds.xy, mask.xy);
    metal::float2 corner = metal::min(bounds.xy + bounds.zw, mask.xy + mask.zw);
    metal::float2 size = metal::max(corner - origin, metal::float2(0.0));
    return origin + (unit * size);
}

metal::float4 finish_color(
    metal::float3 premultiplied,
    float alpha,
    constant GlobalParams& globals
) {
    uint _e4 = globals.premultiplied_alpha;
    if (_e4 != 0u) {
        return metal::float4(premultiplied, alpha);
    }
    return metal::float4(premultiplied / metal::float3(metal::max(alpha, 0.000001)), alpha);
}

metal::uint2 naga_f2u32(metal::float2 value) {
    return static_cast<metal::uint2>(metal::clamp(value, 0.0, 4294967000.0));
}

float dither(
    metal::float2 position_1
) {
    metal::uint2 cell = naga_f2u32(position_1) & metal::uint2(3u);
    uint z = cell.x ^ cell.y;
    uint threshold = ((((z & 1u) << 3u) | ((cell.y & 1u) << 2u)) | (z & 2u)) | ((cell.y & 2u) >> 1u);
    return ((static_cast<float>(threshold) + 0.5) * 0.125) - 1.0;
}

metal::float4 sample_source(
    metal::float2 uv,
    metal::texture2d<float, metal::access::sample> t_primary,
    metal::sampler s_linear,
    constant BlurParams& blur
) {
    metal::float2 _e5 = blur.limit;
    metal::float4 _e8 = t_primary.sample(s_linear, metal::min(uv, _e5), metal::level(0.0));
    return _e8;
}

float shape_distance(
    metal::float2 position_2,
    uint index,
    constant GlassParams& glass
) {
    float radius_1 = {};
    float corner_distance = 0.0;
    metal::float4 rect = glass.shapes.inner[index * 2u];
    metal::float4 radii = glass.shapes.inner[(index * 2u) + 1u];
    metal::float2 half_size = rect.zw * 0.5;
    metal::float2 from_center = position_2 - (rect.xy + half_size);
    radius_1 = (from_center.y < 0.0) ? radii.x : radii.w;
    if (from_center.x >= 0.0) {
        radius_1 = (from_center.y < 0.0) ? radii.y : radii.z;
    }
    float _e38 = radius_1;
    radius_1 = metal::min(_e38, metal::min(half_size.x, half_size.y));
    float _e45 = radius_1;
    metal::float2 corner_1 = (metal::abs(from_center) - half_size) + metal::float2(_e45);
    metal::float2 outside = metal::max(corner_1, metal::float2(0.0));
    float exponent = glass.surface.w;
    float largest = metal::max(outside.x, outside.y);
    if (largest > 0.0) {
        metal::float2 ratio = outside / metal::float2(largest);
        corner_distance = largest * metal::pow(metal::pow(ratio.x, exponent) + metal::pow(ratio.y, exponent), 1.0 / exponent);
    }
    float _e73 = corner_distance;
    float _e80 = radius_1;
    return (_e73 + metal::min(metal::max(corner_1.x, corner_1.y), 0.0)) - _e80;
}

uint naga_f2u32(float value) {
    return static_cast<uint>(metal::clamp(value, 0.0, 4294967000.0));
}

float glass_distance(
    metal::float2 position_3,
    constant GlassParams& glass
) {
    float distance = {};
    uint index_1 = 1u;
    float _e4 = glass.state.z;
    uint count = naga_f2u32(_e4);
    float merge = glass.surface.y;
    float _e11 = shape_distance(position_3, 0u, glass);
    distance = _e11;
    uint2 loop_bound = uint2(4294967295u);
    bool loop_init = true;
    while(true) {
        if (metal::all(loop_bound == uint2(0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            uint _e37 = index_1;
            index_1 = _e37 + 1u;
        }
        loop_init = false;
        uint _e15 = index_1;
        if (_e15 < count) {
        } else {
            break;
        }
        {
            uint _e17 = index_1;
            float _e18 = shape_distance(position_3, _e17, glass);
            if (merge > 0.0) {
                float _e21 = distance;
                float blend = metal::max(merge - metal::abs(_e21 - _e18), 0.0) / merge;
                float _e28 = distance;
                distance = metal::min(_e28, _e18) - (((blend * blend) * merge) * 0.25);
            } else {
                float _e35 = distance;
                distance = metal::min(_e35, _e18);
            }
        }
    }
    float _e40 = distance;
    return _e40;
}

metal::float2 glass_normal(
    metal::float2 position_4,
    constant GlassParams& glass
) {
    float _e5 = glass_distance(position_4 + metal::float2(1.0, 0.0), glass);
    float _e10 = glass_distance(position_4 - metal::float2(1.0, 0.0), glass);
    float dx = _e5 - _e10;
    float _e16 = glass_distance(position_4 + metal::float2(0.0, 1.0), glass);
    float _e21 = glass_distance(position_4 - metal::float2(0.0, 1.0), glass);
    float dy = _e16 - _e21;
    metal::float2 gradient = metal::float2(dx, dy);
    float length_squared = metal::dot(gradient, gradient);
    if (length_squared < 0.00000001) {
        return metal::float2(0.0);
    }
    return gradient * metal::rsqrt(length_squared);
}

metal::float3 blurred_backdrop(
    metal::float2 position_5,
    metal::texture2d<float, metal::access::sample> t_primary,
    metal::sampler s_linear,
    constant GlassParams& glass
) {
    metal::float4 _e3 = glass.backdrop;
    metal::float4 _e11 = glass.backdrop_scale;
    metal::float4 _e16 = glass.backdrop_limit;
    metal::float2 uv_1 = metal::min(metal::max(position_5 - _e3.xy, metal::float2(0.0)) * _e11.xy, _e16.xy);
    metal::float4 _e22 = t_primary.sample(s_linear, uv_1, metal::level(0.0));
    return _e22.xyz;
}

metal::float3 backdrop_level(
    metal::float2 position_6,
    float level,
    metal::texture2d<float, metal::access::sample> t_secondary,
    metal::sampler s_linear,
    constant GlassParams& glass
) {
    metal::float4 _e4 = glass.backdrop;
    metal::float4 _e12 = glass.backdrop_scale;
    metal::float4 _e17 = glass.backdrop_limit;
    metal::float2 uv_2 = metal::min(metal::max(position_6 - _e4.xy, metal::float2(0.0)) * _e12.zw, _e17.zw);
    metal::float4 _e22 = t_secondary.sample(s_linear, uv_2, metal::level(level));
    return _e22.xyz;
}

float erf_approx(
    float x
) {
    float s = metal::sign(x);
    float a = metal::abs(x);
    float t = 1.0 + ((0.278393 + ((0.230389 + ((0.000972 + (0.078108 * a)) * a)) * a)) * a);
    float t2_ = t * t;
    return s - (s / (t2_ * t2_));
}

float busyness(
    metal::float2 position_7,
    metal::texture2d<float, metal::access::sample> t_secondary,
    metal::sampler s_linear,
    constant GlassParams& glass
) {
    float detail = 0.0;
    uint tap_1 = 0u;
    uint2 loop_bound_1 = uint2(4294967295u);
    bool loop_init_1 = true;
    while(true) {
        if (metal::all(loop_bound_1 == uint2(0u))) { break; }
        loop_bound_1 -= uint2(loop_bound_1.y == 0u, 1u);
        if (!loop_init_1) {
            uint _e37 = tap_1;
            tap_1 = _e37 + 1u;
        }
        loop_init_1 = false;
        uint _e5 = tap_1;
        if (_e5 < 4u) {
        } else {
            break;
        }
        {
            uint _e8 = tap_1;
            uint _e12 = tap_1;
            metal::float2 corner_2 = (metal::float2(static_cast<float>(_e8 & 1u), static_cast<float>(_e12 >> 1u)) * 2.0) - metal::float2(1.0);
            metal::float2 at = position_7 + (corner_2 * BUSY_REACH);
            metal::float3 _e26 = backdrop_level(at, 1.0, t_secondary, s_linear, glass);
            metal::float3 _e28 = linear_to_srgb(metal::saturate(_e26));
            metal::float3 _e30 = backdrop_level(at, 4.0, t_secondary, s_linear, glass);
            metal::float3 _e32 = linear_to_srgb(metal::saturate(_e30));
            float _e33 = detail;
            detail = _e33 + metal::length(_e28 - _e32);
        }
    }
    float _e42 = detail;
    return metal::smoothstep(0.04, 0.16, _e42 * 0.25);
}

float adaptive_shadow(
    metal::float2 position_8,
    metal::texture2d<float, metal::access::sample> t_secondary,
    metal::sampler s_linear,
    constant GlassParams& glass
) {
    metal::float3 _e2 = backdrop_level(position_8, 0.0, t_secondary, s_linear, glass);
    metal::float3 _e4 = backdrop_level(position_8, BACKDROP_DETAIL_LEVEL, t_secondary, s_linear, glass);
    float detail_1 = metal::length(_e2 - _e4);
    float brightness = metal::dot(_e4, LUMA);
    float adapted = metal::clamp((0.55 + (2.5 * detail_1)) + (0.6 * (1.0 - brightness)), 0.35, 1.6);
    float _e24 = glass.shading.w;
    return metal::mix(1.0, adapted, _e24);
}

float legible_alpha(
    metal::float3 backdrop,
    metal::float3 tint,
    float alpha_1,
    float bound
) {
    bool local_2 = {};
    bool local_3 = {};
    bool local_4 = {};
    bool local_5 = {};
    if (bound == 0.0) {
        return alpha_1;
    }
    float under = metal::dot(backdrop, LUMA);
    float over = metal::dot(tint, LUMA);
    float limit = metal::abs(bound);
    float seen = metal::mix(under, over, alpha_1);
    if (bound > 0.0) {
        local_2 = seen > limit;
    } else {
        local_2 = false;
    }
    bool _e18 = local_2;
    if (_e18) {
        local_3 = under > over;
    } else {
        local_3 = false;
    }
    bool _e23 = local_3;
    if (_e23) {
        return metal::clamp((under - limit) / (under - over), alpha_1, 1.0);
    }
    if (bound < 0.0) {
        local_4 = seen < limit;
    } else {
        local_4 = false;
    }
    bool _e35 = local_4;
    if (_e35) {
        local_5 = over > under;
    } else {
        local_5 = false;
    }
    bool _e40 = local_5;
    if (_e40) {
        return metal::clamp((limit - under) / (over - under), alpha_1, 1.0);
    }
    return alpha_1;
}

struct vs_full_screenInput {
};
struct vs_full_screenOutput {
    metal::float4 position [[position]];
};
vertex vs_full_screenOutput vs_full_screen(
  uint vertex_id [[vertex_id]]
) {
    FullScreenVarying out = {};
    metal::float2 corner_3 = metal::float2(static_cast<float>((vertex_id << 1u) & 2u), static_cast<float>(vertex_id & 2u));
    out.position = metal::float4((corner_3 * metal::float2(2.0, -2.0)) + metal::float2(-1.0, 1.0), 0.0, 1.0);
    FullScreenVarying _e23 = out;
    const auto _tmp = _e23;
    return vs_full_screenOutput { _tmp.position };
}

metal::int2 naga_f2i32(metal::float2 value) {
    return static_cast<metal::int2>(metal::clamp(value, -2147483600.0, 2147483500.0));
}


struct fs_blitInput {
};
struct fs_blitOutput {
    metal::float4 member_1 [[color(0)]];
};
fragment fs_blitOutput fs_blit(
  metal::float4 position_9 [[position]]
, metal::texture2d<float, metal::access::sample> t_primary [[texture(0)]]
) {
    const FullScreenVarying input = { position_9 };
    metal::float4 _e6 = t_primary.read(metal::uint2(naga_f2i32(input.position.xy)), 0);
    return fs_blitOutput { _e6 };
}


struct fs_captureInput {
};
struct fs_captureOutput {
    metal::float4 member_2 [[color(0)]];
};
fragment fs_captureOutput fs_capture(
  metal::float4 position_10 [[position]]
, metal::texture2d<float, metal::access::sample> t_primary [[texture(0)]]
) {
    const FullScreenVarying input_1 = { position_10 };
    metal::float4 color = t_primary.read(metal::uint2(naga_f2i32(input_1.position.xy)), 0);
    metal::float3 _e8 = srgb_to_linear(color.xyz);
    return fs_captureOutput { metal::float4(_e8, color.w) };
}


struct fs_downsampleInput {
};
struct fs_downsampleOutput {
    metal::float4 member_3 [[color(0)]];
};
fragment fs_downsampleOutput fs_downsample(
  metal::float4 position_11 [[position]]
, metal::texture2d<float, metal::access::sample> t_primary [[texture(0)]]
, metal::sampler s_linear [[sampler(0)]]
, constant BlurParams& blur [[buffer(11)]]
) {
    const FullScreenVarying input_2 = { position_11 };
    metal::float2 _e7 = blur.texel_size;
    metal::float2 center = (input_2.position.xy * 2.0) * _e7;
    metal::float2 _e11 = blur.texel_size;
    metal::float2 offset = 0.75 * _e11;
    metal::float4 _e20 = sample_source(center + metal::float2(-(offset.x), -(offset.y)), t_primary, s_linear, blur);
    metal::float4 _e26 = sample_source(center + metal::float2(offset.x, -(offset.y)), t_primary, s_linear, blur);
    metal::float4 _e33 = sample_source(center + metal::float2(-(offset.x), offset.y), t_primary, s_linear, blur);
    metal::float4 _e39 = sample_source(center + metal::float2(offset.x, offset.y), t_primary, s_linear, blur);
    return fs_downsampleOutput { 0.25 * (((_e20 + _e26) + _e33) + _e39) };
}

int naga_f2i32(float value) {
    return static_cast<int>(metal::clamp(value, -2147483600.0, 2147483500.0));
}


struct fs_blurInput {
};
struct fs_blurOutput {
    metal::float4 member_4 [[color(0)]];
};
fragment fs_blurOutput fs_blur(
  metal::float4 position_12 [[position]]
, metal::texture2d<float, metal::access::sample> t_primary [[texture(0)]]
, metal::sampler s_linear [[sampler(0)]]
, constant BlurParams& blur [[buffer(11)]]
) {
    const FullScreenVarying input_3 = { position_12 };
    bool local = {};
    metal::float4 sum = {};
    float weights = 1.0;
    int tap = 1;
    metal::float2 _e5 = blur.texel_size;
    metal::float2 center_1 = input_3.position.xy * _e5;
    metal::float2 _e9 = blur.direction;
    metal::float2 _e12 = blur.texel_size;
    metal::float2 step = _e9 * _e12;
    float _e16 = blur.radius;
    int radius_2 = naga_f2i32(_e16);
    if (!((radius_2 <= 0))) {
        float _e25 = blur.sigma;
        local = _e25 <= 0.0;
    } else {
        local = true;
    }
    bool _e29 = local;
    if (_e29) {
        metal::float4 _e30 = sample_source(center_1, t_primary, s_linear, blur);
        return fs_blurOutput { _e30 };
    }
    float _e33 = blur.sigma;
    float _e36 = blur.sigma;
    float falloff = -0.5 / (_e33 * _e36);
    metal::float4 _e40 = sample_source(center_1, t_primary, s_linear, blur);
    sum = _e40;
    uint2 loop_bound_2 = uint2(4294967295u);
    bool loop_init_2 = true;
    while(true) {
        if (metal::all(loop_bound_2 == uint2(0u))) { break; }
        loop_bound_2 -= uint2(loop_bound_2.y == 0u, 1u);
        if (!loop_init_2) {
            int _e67 = tap;
            tap = as_type<int>(as_type<uint>(_e67) + as_type<uint>(1));
        }
        loop_init_2 = false;
        int _e46 = tap;
        if (_e46 <= radius_2) {
        } else {
            break;
        }
        {
            int _e48 = tap;
            float distance_1 = static_cast<float>(_e48);
            float weight = metal::exp((distance_1 * distance_1) * falloff);
            metal::float4 _e53 = sum;
            metal::float4 _e56 = sample_source(center_1 + (step * distance_1), t_primary, s_linear, blur);
            metal::float4 _e59 = sample_source(center_1 - (step * distance_1), t_primary, s_linear, blur);
            sum = _e53 + (weight * (_e56 + _e59));
            float _e63 = weights;
            weights = _e63 + (2.0 * weight);
        }
    }
    metal::float4 _e70 = sum;
    float _e71 = weights;
    return fs_blurOutput { _e70 / metal::float4(_e71) };
}


struct vs_glassInput {
};
struct vs_glassOutput {
    metal::float4 position [[position]];
};
vertex vs_glassOutput vs_glass(
  uint vertex_id_1 [[vertex_id]]
, constant GlobalParams& globals [[buffer(10)]]
, constant GlassParams& glass [[buffer(11)]]
) {
    GlassVarying out_1 = {};
    metal::float2 _e3 = unit_vertex(vertex_id_1);
    metal::float4 _e6 = glass.bounds;
    metal::float4 _e9 = glass.content_mask;
    metal::float2 _e10 = clipped_corner(_e3, _e6, _e9);
    metal::float4 _e11 = to_device_position(_e10, globals);
    out_1.position = _e11;
    GlassVarying _e12 = out_1;
    const auto _tmp_1 = _e12;
    return vs_glassOutput { _tmp_1.position };
}


struct fs_glassInput {
};
struct fs_glassOutput {
    metal::float4 member_6 [[color(0)]];
};
fragment fs_glassOutput fs_glass(
  metal::float4 position_13 [[position]]
, constant GlobalParams& globals [[buffer(10)]]
, metal::texture2d<float, metal::access::sample> t_primary [[texture(0)]]
, metal::texture2d<float, metal::access::sample> t_secondary [[texture(1)]]
, metal::sampler s_linear [[sampler(0)]]
, constant GlassParams& glass [[buffer(11)]]
) {
    const GlassVarying input_4 = { position_13 };
    float shadow_alpha = 0.0;
    bool local_1 = {};
    metal::float3 body = {};
    float highlight = {};
    metal::float2 position_14 = input_4.position.xy;
    float materialize = glass.state.x;
    float _e7 = glass_distance(position_14, glass);
    float coverage = metal::saturate(0.5 - _e7);
    float _e16 = glass.shadow.w;
    if (_e16 > 0.0) {
        local_1 = coverage < 1.0;
    } else {
        local_1 = false;
    }
    bool _e24 = local_1;
    if (_e24) {
        metal::float4 _e27 = glass.shading;
        float _e30 = glass_distance(position_14 - _e27.yz, glass);
        float _e34 = glass.shading.x;
        float _e38 = erf_approx(_e30 / (_e34 * 1.4142135));
        float falloff_1 = 0.5 - (0.5 * _e38);
        float _e46 = glass.shadow.w;
        float _e48 = adaptive_shadow(position_14, t_secondary, s_linear, glass);
        shadow_alpha = ((_e46 * falloff_1) * _e48) * materialize;
    }
    metal::float4 _e53 = glass.shadow;
    float _e55 = shadow_alpha;
    metal::float3 shadow = _e53.xyz * _e55;
    if (coverage <= 0.0) {
        float _e59 = shadow_alpha;
        metal::float4 _e60 = finish_color(shadow, _e59, globals);
        return fs_glassOutput { _e60 };
    }
    float _e65 = glass.optics.z;
    float depth = metal::saturate(-(_e7) / _e65);
    float rim_side = 1.0 - depth;
    metal::float2 _e70 = glass_normal(position_14, glass);
    float rim_side_4_ = ((rim_side * rim_side) * rim_side) * rim_side;
    float slope = ((rim_side * rim_side) * rim_side) * metal::pow(metal::max(1.0 - rim_side_4_, 0.0001), -0.75);
    float tilt = metal::atan(slope);
    float deviation = tilt - metal::asin(metal::sin(tilt) / GLASS_IOR);
    float bend = deviation / 0.8410687;
    metal::float4 _e93 = glass.glow;
    metal::float2 from_touch = position_14 - _e93.xy;
    float _e99 = glass.glow.z;
    float moved_reach = metal::max(_e99, 1.0) * 1.5;
    float moved = metal::exp(-(metal::dot(from_touch, from_touch)) / (moved_reach * moved_reach));
    float _e112 = glass.optics.w;
    metal::float4 _e116 = glass.motion;
    metal::float2 displacement = (((_e70 * _e112) + (_e116.xy * moved)) * bend) * materialize;
    float dispersion = glass.surface.x;
    metal::float3 _e130 = blurred_backdrop(position_14 + (displacement * (1.0 + dispersion)), t_primary, s_linear, glass);
    metal::float3 _e133 = blurred_backdrop(position_14 + displacement, t_primary, s_linear, glass);
    metal::float3 _e139 = blurred_backdrop(position_14 + (displacement * (1.0 - dispersion)), t_primary, s_linear, glass);
    body = metal::float3(_e130.x, _e133.y, _e139.z);
    float _e143 = busyness(position_14, t_secondary, s_linear, glass);
    float blur_adaptivity = glass.glow.w;
    if (blur_adaptivity > 0.0) {
        metal::float3 _e155 = backdrop_level(position_14 + (displacement * (1.0 + dispersion)), 0.0, t_secondary, s_linear, glass);
        metal::float3 _e159 = backdrop_level(position_14 + displacement, 0.0, t_secondary, s_linear, glass);
        metal::float3 _e166 = backdrop_level(position_14 + (displacement * (1.0 - dispersion)), 0.0, t_secondary, s_linear, glass);
        metal::float3 sharp = metal::float3(_e155.x, _e159.y, _e166.z);
        metal::float3 _e169 = body;
        body = metal::mix(sharp, _e169, metal::mix(1.0, _e143, blur_adaptivity));
    }
    float flat = 1.0 - _e143;
    if (materialize < 1.0) {
        metal::float3 _e178 = backdrop_level(position_14, 0.0, t_secondary, s_linear, glass);
        metal::float3 _e179 = body;
        body = metal::mix(_e178, _e179, materialize);
    }
    metal::float3 _e181 = body;
    float backdrop_luma = metal::dot(_e181, LUMA);
    metal::float3 _e185 = body;
    float _e189 = glass.optics.y;
    body = metal::max(metal::mix(metal::float3(backdrop_luma), _e185, metal::mix(1.0, _e189, materialize)), metal::float3(0.0));
    metal::float4 _e198 = glass.tint;
    metal::float3 _e200 = srgb_to_linear(_e198.xyz);
    float tint_luma = metal::max(metal::dot(_e200, LUMA), 0.0001);
    float _e208 = glass.state.y;
    float _e212 = glass.shading.w;
    float tone = metal::mix(tint_luma, backdrop_luma, _e208 * _e212);
    metal::float3 toned_tint = metal::min(_e200 * (tone / tint_luma), metal::float3(1.0));
    metal::float3 _e221 = backdrop_level(position_14, BACKDROP_DETAIL_LEVEL, t_secondary, s_linear, glass);
    float _e225 = glass.tint.w;
    float _e229 = glass.motion.z;
    float _e235 = glass.state.w;
    float _e236 = legible_alpha(_e221, toned_tint, metal::max(_e225, _e229 * flat), _e235);
    metal::float3 _e237 = body;
    body = metal::mix(_e237, toned_tint, _e236 * materialize);
    metal::float4 _e242 = glass.light;
    float facing = metal::dot(_e70, _e242.xy);
    float toward = metal::saturate(facing);
    float away = metal::saturate(-(facing));
    float _e251 = glass.rim.w;
    float _e255 = glass.motion.w;
    float rim_strength = (_e251 * (1.0 + (_e255 * flat))) * materialize;
    float _e264 = glass.light.w;
    float shade = (((_e264 * materialize) * rim_side) * rim_side) * metal::pow(away, 1.5);
    metal::float3 _e271 = body;
    body = _e271 * (1.0 - shade);
    float fresnel = metal::pow(1.0 - metal::cos(tilt), 5.0);
    float _e283 = glass.light.z;
    highlight = (_e283 * fresnel) * ((toward * toward) + ((0.45 * away) * away));
    float _e296 = glass.surface.z;
    float line = metal::saturate(1.0 - (-(_e7) / metal::max(_e296, 0.5)));
    float _e303 = highlight;
    highlight = _e303 + (line * (0.35 + (0.65 * metal::saturate(toward + (0.5 * away)))));
    metal::float3 _e314 = body;
    metal::float4 _e317 = glass.rim;
    metal::float3 _e319 = srgb_to_linear(_e317.xyz);
    float _e320 = highlight;
    body = _e314 + ((_e319 * _e320) * rim_strength);
    float _e327 = glass.glow_color.w;
    if (_e327 > 0.0) {
        metal::float4 _e332 = glass.glow;
        metal::float2 offset_1 = position_14 - _e332.xy;
        float _e338 = glass.glow.z;
        float spread = metal::max(_e338, 1.0);
        float falloff_2 = metal::exp((-2.5 * metal::dot(offset_1, offset_1)) / (spread * spread));
        float away_from_touch = metal::saturate(metal::dot(_e70, offset_1 / metal::float2(metal::max(metal::length(offset_1), 0.001))));
        float edge = (rim_side * rim_side) * (0.35 + (0.65 * away_from_touch));
        float _e363 = glass.glow_color.w;
        float glow = ((_e363 * materialize) * falloff_2) * (0.25 + (1.5 * edge));
        metal::float3 _e371 = body;
        metal::float4 _e374 = glass.glow_color;
        metal::float3 _e376 = srgb_to_linear(_e374.xyz);
        body = _e371 + (_e376 * glow);
    }
    metal::float3 _e379 = body;
    metal::float3 _e381 = linear_to_srgb(metal::saturate(_e379));
    float _e382 = dither(position_14);
    metal::float3 color_1 = metal::saturate(_e381 + metal::float3(_e382 / 510.0));
    float _e388 = shadow_alpha;
    float alpha_2 = coverage + (_e388 * (1.0 - coverage));
    metal::float4 _e398 = finish_color((color_1 * coverage) + (shadow * (1.0 - coverage)), alpha_2, globals);
    return fs_glassOutput { _e398 };
}


struct vs_meshInput {
    metal::float4 position_9 [[attribute(0)]];
    metal::float4 normal_1 [[attribute(1)]];
    metal::float4 color [[attribute(2)]];
};
struct vs_meshOutput {
    metal::float4 position [[position]];
    metal::float3 normal [[user(loc0), center_perspective]];
    metal::float4 color [[user(loc1), center_perspective]];
};
vertex vs_meshOutput vs_mesh(
  vs_meshInput varyings_7 [[stage_in]]
, constant MeshParams& mesh [[buffer(11)]]
) {
    const MeshVertex vertex_ = { varyings_7.position_9, varyings_7.normal_1, varyings_7.color };
    MeshVarying out_2 = {};
    float _e6 = mesh.viewport.z;
    metal::float2 device_ = vertex_.position.xy * _e6;
    metal::float4 _e12 = mesh.viewport;
    out_2.position = metal::float4(((device_ / _e12.xy) * metal::float2(2.0, -2.0)) + metal::float2(-1.0, 1.0), vertex_.position.z, 1.0);
    out_2.normal = vertex_.normal.xyz;
    out_2.color = vertex_.color;
    MeshVarying _e32 = out_2;
    const auto _tmp_2 = _e32;
    return vs_meshOutput { _tmp_2.position, _tmp_2.normal, _tmp_2.color };
}


struct fs_meshInput {
    metal::float3 normal_1 [[user(loc0), center_perspective]];
    metal::float4 color [[user(loc1), center_perspective]];
};
struct fs_meshOutput {
    metal::float4 member_8 [[color(0)]];
};
fragment fs_meshOutput fs_mesh(
  fs_meshInput varyings_8 [[stage_in]]
, metal::float4 position_15 [[position]]
, constant MeshParams& mesh [[buffer(11)]]
) {
    const MeshVarying input_5 = { position_15, varyings_8.normal_1, varyings_8.color };
    metal::float3 normal = {};
    normal = metal::normalize(input_5.normal);
    float _e5 = normal.z;
    if (_e5 < 0.0) {
        metal::float3 _e8 = normal;
        normal = -(_e8);
    }
    metal::float4 _e12 = mesh.light;
    metal::float3 light = _e12.xyz;
    metal::float3 view = metal::float3(0.0, 0.0, 1.0);
    metal::float3 _e20 = srgb_to_linear(input_5.color.xyz);
    metal::float3 _e21 = normal;
    float _e28 = mesh.material.x;
    float diffuse = metal::max(metal::dot(_e21, light), 0.0) * _e28;
    metal::float3 half_vector = metal::normalize(light + view);
    metal::float3 _e32 = normal;
    float _e39 = mesh.material.z;
    float _e44 = mesh.material.y;
    float specular = metal::pow(metal::max(metal::dot(_e32, half_vector), 0.0), _e39) * _e44;
    metal::float3 _e46 = normal;
    float _e57 = mesh.material.w;
    float rim = metal::pow(1.0 - metal::max(metal::dot(_e46, view), 0.0), 3.0) * _e57;
    float _e62 = mesh.light.w;
    metal::float3 color_2 = (_e20 * (_e62 + diffuse)) + metal::float3(specular + rim);
    metal::float3 _e69 = linear_to_srgb(metal::saturate(color_2));
    return fs_meshOutput { metal::float4(_e69, input_5.color.w) };
}


struct vs_mesh_compositeInput {
};
struct vs_mesh_compositeOutput {
    metal::float4 position [[position]];
};
vertex vs_mesh_compositeOutput vs_mesh_composite(
  uint vertex_id_2 [[vertex_id]]
, constant GlobalParams& globals [[buffer(10)]]
, constant CompositeParams& composite [[buffer(11)]]
) {
    FullScreenVarying out_3 = {};
    metal::float2 _e3 = unit_vertex(vertex_id_2);
    metal::float4 _e6 = composite.bounds;
    metal::float4 _e9 = composite.content_mask;
    metal::float2 _e10 = clipped_corner(_e3, _e6, _e9);
    metal::float4 _e11 = to_device_position(_e10, globals);
    out_3.position = _e11;
    FullScreenVarying _e12 = out_3;
    const auto _tmp_3 = _e12;
    return vs_mesh_compositeOutput { _tmp_3.position };
}


struct fs_mesh_compositeInput {
};
struct fs_mesh_compositeOutput {
    metal::float4 member_10 [[color(0)]];
};
fragment fs_mesh_compositeOutput fs_mesh_composite(
  metal::float4 position_16 [[position]]
, constant GlobalParams& globals [[buffer(10)]]
, metal::texture2d<float, metal::access::sample> t_primary [[texture(0)]]
, metal::sampler s_linear [[sampler(0)]]
, constant CompositeParams& composite [[buffer(11)]]
) {
    const FullScreenVarying input_6 = { position_16 };
    float radius = {};
    metal::float2 position_17 = input_6.position.xy;
    metal::float4 _e5 = composite.bounds;
    metal::float2 local_6 = position_17 - _e5.xy;
    metal::float2 uv_3 = local_6 / static_cast<metal::float2>(metal::uint2(t_primary.get_width(0), t_primary.get_height(0)));
    metal::float4 color_3 = t_primary.sample(s_linear, uv_3, metal::level(0.0));
    metal::float4 _e19 = composite.bounds;
    metal::float2 half_size_1 = _e19.zw * 0.5;
    metal::float2 from_center_1 = local_6 - half_size_1;
    metal::float4 radii_1 = composite.corner_radii;
    radius = (from_center_1.y < 0.0) ? radii_1.x : radii_1.w;
    if (from_center_1.x >= 0.0) {
        radius = (from_center_1.y < 0.0) ? radii_1.y : radii_1.z;
    }
    float _e45 = radius;
    metal::float2 corner_4 = (metal::abs(from_center_1) - half_size_1) + metal::float2(_e45);
    float _e58 = radius;
    float distance_2 = (metal::length(metal::max(corner_4, metal::float2(0.0))) + metal::min(metal::max(corner_4.x, corner_4.y), 0.0)) - _e58;
    float clip = metal::saturate(0.5 - distance_2);
    metal::float4 _e67 = finish_color(color_3.xyz * clip, color_3.w * clip, globals);
    return fs_mesh_compositeOutput { _e67 };
}
