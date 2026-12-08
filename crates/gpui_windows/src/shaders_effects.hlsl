// Generated from crates/gpui_wgpu/src/shaders_effects.wgsl. Do not edit.
// Regenerate with `GPUI_UPDATE_EFFECT_SHADERS=1 cargo test -p gpui_wgpu effect_shaders`.

struct GlobalParams {
    float2 viewport_size;
    uint path_paint_base;
    uint path_curve_base;
    float depth_scale;
    uint quad_count;
    uint premultiplied_alpha;
    uint pad;
};

struct FullScreenVarying {
    float4 position : SV_Position;
};

struct BlurParams {
    float2 texel_size;
    float2 limit;
    float2 direction;
    float sigma;
    float radius;
};

struct GlassParams {
    float4 bounds;
    float4 content_mask;
    float4 backdrop;
    float4 backdrop_scale;
    float4 backdrop_limit;
    float4 tint;
    float4 rim;
    float4 shadow;
    float4 glow_color;
    float4 glow;
    float4 light;
    float4 optics;
    float4 surface;
    float4 shading;
    float4 state;
    float4 motion;
    float4 shapes[8];
};

struct GlassVarying {
    float4 position : SV_Position;
};

struct MeshParams {
    float4 viewport;
    float4 light;
    float4 material;
};

struct MeshVertex {
    float4 position : LOC0;
    float4 normal : LOC1;
    float4 color : LOC2;
};

struct MeshVarying {
    float4 position : SV_Position;
    float3 normal : LOC0;
    float4 color : LOC1;
};

struct CompositeParams {
    float4 bounds;
    float4 content_mask;
    float4 corner_radii;
};

static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);
static const float HALF_PI = 1.5707964;
static const float GLASS_IOR = 1.5;
static const float BACKDROP_DETAIL_LEVEL = 3.0;
static const float2 BUSY_DETAIL = float2(0.04, 0.16);
static const float2 BUSY_LEVELS = float2(1.0, 4.0);
static const float BUSY_REACH = 6.0;

cbuffer globals : register(b2) { GlobalParams globals; }
Texture2D<float4> t_primary : register(t4);
Texture2D<float4> t_secondary : register(t5);
SamplerState s_linear : register(s1);
cbuffer blur : register(b3) { BlurParams blur; }
cbuffer glass : register(b3) { GlassParams glass; }
cbuffer mesh : register(b3) { MeshParams mesh; }
cbuffer composite : register(b3) { CompositeParams composite; }

struct VertexOutput_vs_full_screen {
    float4 position_9 : SV_Position;
};

struct FragmentInput_fs_blit {
    float4 position_10 : SV_Position;
};

struct FragmentInput_fs_capture {
    float4 position_11 : SV_Position;
};

struct FragmentInput_fs_downsample {
    float4 position_12 : SV_Position;
};

struct FragmentInput_fs_blur {
    float4 position_13 : SV_Position;
};

struct VertexOutput_vs_glass {
    float4 position_14 : SV_Position;
};

struct FragmentInput_fs_glass {
    float4 position_15 : SV_Position;
};

struct VertexOutput_vs_mesh {
    float3 normal_1 : LOC0;
    float4 color : LOC1;
    float4 position_16 : SV_Position;
};

struct FragmentInput_fs_mesh {
    float3 normal_2 : LOC0;
    float4 color_1 : LOC1;
    float4 position_17 : SV_Position;
};

struct VertexOutput_vs_mesh_composite {
    float4 position_18 : SV_Position;
};

struct FragmentInput_fs_mesh_composite {
    float4 position_19 : SV_Position;
};

float3 srgb_to_linear(float3 srgb)
{
    bool3 cutoff = (srgb < (0.04045).xxx);
    float3 higher = pow(((max(srgb, (0.0).xxx) + (0.055).xxx) / (1.055).xxx), (2.4).xxx);
    float3 lower = (srgb / (12.92).xxx);
    return (cutoff ? lower : higher);
}

float3 linear_to_srgb(float3 linear_)
{
    bool3 cutoff_1 = (linear_ < (0.0031308).xxx);
    float3 higher_1 = (((1.055).xxx * pow(max(linear_, (0.0).xxx), (0.41666666).xxx)) - (0.055).xxx);
    float3 lower_1 = (linear_ * (12.92).xxx);
    return (cutoff_1 ? lower_1 : higher_1);
}

float4 to_device_position(float2 position)
{
    float2 _e3 = globals.viewport_size;
    float2 device_position = (((position / _e3) * float2(2.0, -2.0)) + float2(-1.0, 1.0));
    return float4(device_position, 0.0, 1.0);
}

float2 unit_vertex(uint vertex_id_3)
{
    return float2(float((vertex_id_3 & 1u)), (0.5 * float((vertex_id_3 & 2u))));
}

float2 clipped_corner(float2 unit, float4 bounds, float4 mask)
{
    float2 origin = max(bounds.xy, mask.xy);
    float2 corner = min((bounds.xy + bounds.zw), (mask.xy + mask.zw));
    float2 size = max((corner - origin), (0.0).xx);
    return (origin + (unit * size));
}

float4 finish_color(float3 premultiplied, float alpha)
{
    uint _e4 = globals.premultiplied_alpha;
    if ((_e4 != 0u)) {
        return float4(premultiplied, alpha);
    }
    return float4((premultiplied / (max(alpha, 1e-6)).xxx), alpha);
}

uint2 naga_f2u32(float2 value) {
    return uint2(clamp(value, 0.0, 4294967000.0));
}

float dither(float2 position_1)
{
    uint2 cell = (naga_f2u32(position_1) & (3u).xx);
    uint z = (cell.x ^ cell.y);
    uint threshold = (((((z & 1u) << 3u) | ((cell.y & 1u) << 2u)) | (z & 2u)) | ((cell.y & 2u) >> 1u));
    return (((float(threshold) + 0.5) * 0.125) - 1.0);
}

float4 sample_source(float2 uv)
{
    float2 _e5 = blur.limit;
    float4 _e8 = t_primary.SampleLevel(s_linear, min(uv, _e5), 0.0);
    return _e8;
}

float shape_distance(float2 position_2, uint index)
{
    float radius_1 = (float)0;
    float corner_distance = 0.0;

    float4 rect = glass.shapes[(index * 2u)];
    float4 radii = glass.shapes[((index * 2u) + 1u)];
    float2 half_size = (rect.zw * 0.5);
    float2 from_center = (position_2 - (rect.xy + half_size));
    radius_1 = ((from_center.y < 0.0) ? radii.x : radii.w);
    if ((from_center.x >= 0.0)) {
        radius_1 = ((from_center.y < 0.0) ? radii.y : radii.z);
    }
    float _e38 = radius_1;
    radius_1 = min(_e38, min(half_size.x, half_size.y));
    float _e45 = radius_1;
    float2 corner_1 = ((abs(from_center) - half_size) + (_e45).xx);
    float2 outside = max(corner_1, (0.0).xx);
    float exponent = glass.surface.w;
    float largest = max(outside.x, outside.y);
    if ((largest > 0.0)) {
        float2 ratio = (outside / (largest).xx);
        corner_distance = (largest * pow((pow(ratio.x, exponent) + pow(ratio.y, exponent)), (1.0 / exponent)));
    }
    float _e73 = corner_distance;
    float _e80 = radius_1;
    return ((_e73 + min(max(corner_1.x, corner_1.y), 0.0)) - _e80);
}

uint naga_f2u32(float value) {
    return uint(clamp(value, 0.0, 4294967000.0));
}

float glass_distance(float2 position_3)
{
    float distance_ = (float)0;
    uint index_1 = 1u;

    float _e4 = glass.state.z;
    uint count = naga_f2u32(_e4);
    float merge = glass.surface.y;
    const float _e11 = shape_distance(position_3, 0u);
    distance_ = _e11;
    uint2 loop_bound = uint2(4294967295u, 4294967295u);
    bool loop_init = true;
    while(true) {
        if (all(loop_bound == uint2(0u, 0u))) { break; }
        loop_bound -= uint2(loop_bound.y == 0u, 1u);
        if (!loop_init) {
            uint _e37 = index_1;
            index_1 = (_e37 + 1u);
        }
        loop_init = false;
        uint _e15 = index_1;
        if ((_e15 < count)) {
        } else {
            break;
        }
        {
            uint _e17 = index_1;
            const float _e18 = shape_distance(position_3, _e17);
            if ((merge > 0.0)) {
                float _e21 = distance_;
                float blend = (max((merge - abs((_e21 - _e18))), 0.0) / merge);
                float _e28 = distance_;
                distance_ = (min(_e28, _e18) - (((blend * blend) * merge) * 0.25));
            } else {
                float _e35 = distance_;
                distance_ = min(_e35, _e18);
            }
        }
    }
    float _e40 = distance_;
    return _e40;
}

float2 glass_normal(float2 position_4)
{
    const float _e5 = glass_distance((position_4 + float2(1.0, 0.0)));
    const float _e10 = glass_distance((position_4 - float2(1.0, 0.0)));
    float dx = (_e5 - _e10);
    const float _e16 = glass_distance((position_4 + float2(0.0, 1.0)));
    const float _e21 = glass_distance((position_4 - float2(0.0, 1.0)));
    float dy = (_e16 - _e21);
    float2 gradient = float2(dx, dy);
    float length_squared = dot(gradient, gradient);
    if ((length_squared < 1e-8)) {
        return (0.0).xx;
    }
    return (gradient * rsqrt(length_squared));
}

float3 blurred_backdrop(float2 position_5)
{
    float4 _e3 = glass.backdrop;
    float4 _e11 = glass.backdrop_scale;
    float4 _e16 = glass.backdrop_limit;
    float2 uv_1 = min((max((position_5 - _e3.xy), (0.0).xx) * _e11.xy), _e16.xy);
    float4 _e22 = t_primary.SampleLevel(s_linear, uv_1, 0.0);
    return _e22.xyz;
}

float3 backdrop_level(float2 position_6, float level)
{
    float4 _e4 = glass.backdrop;
    float4 _e12 = glass.backdrop_scale;
    float4 _e17 = glass.backdrop_limit;
    float2 uv_2 = min((max((position_6 - _e4.xy), (0.0).xx) * _e12.zw), _e17.zw);
    float4 _e22 = t_secondary.SampleLevel(s_linear, uv_2, level);
    return _e22.xyz;
}

float erf_approx(float x)
{
    float s = sign(x);
    float a = abs(x);
    float t = (1.0 + ((0.278393 + ((0.230389 + ((0.000972 + (0.078108 * a)) * a)) * a)) * a));
    float t2_ = (t * t);
    return (s - (s / (t2_ * t2_)));
}

float busyness(float2 position_7)
{
    float detail = 0.0;
    uint tap_1 = 0u;

    uint2 loop_bound_1 = uint2(4294967295u, 4294967295u);
    bool loop_init_1 = true;
    while(true) {
        if (all(loop_bound_1 == uint2(0u, 0u))) { break; }
        loop_bound_1 -= uint2(loop_bound_1.y == 0u, 1u);
        if (!loop_init_1) {
            uint _e37 = tap_1;
            tap_1 = (_e37 + 1u);
        }
        loop_init_1 = false;
        uint _e5 = tap_1;
        if ((_e5 < 4u)) {
        } else {
            break;
        }
        {
            uint _e8 = tap_1;
            uint _e12 = tap_1;
            float2 corner_2 = ((float2(float((_e8 & 1u)), float((_e12 >> 1u))) * 2.0) - (1.0).xx);
            float2 at = (position_7 + (corner_2 * BUSY_REACH));
            const float3 _e26 = backdrop_level(at, 1.0);
            const float3 _e28 = linear_to_srgb(saturate(_e26));
            const float3 _e30 = backdrop_level(at, 4.0);
            const float3 _e32 = linear_to_srgb(saturate(_e30));
            float _e33 = detail;
            detail = (_e33 + length((_e28 - _e32)));
        }
    }
    float _e42 = detail;
    return smoothstep(0.04, 0.16, (_e42 * 0.25));
}

float adaptive_shadow(float2 position_8)
{
    const float3 _e2 = backdrop_level(position_8, 0.0);
    const float3 _e4 = backdrop_level(position_8, BACKDROP_DETAIL_LEVEL);
    float detail_1 = length((_e2 - _e4));
    float brightness = dot(_e4, LUMA);
    float adapted = clamp(((0.55 + (2.5 * detail_1)) + (0.6 * (1.0 - brightness))), 0.35, 1.6);
    float _e24 = glass.shading.w;
    return lerp(1.0, adapted, _e24);
}

float legible_alpha(float3 backdrop, float3 tint, float alpha_1, float bound)
{
    bool local_2 = (bool)0;
    bool local_3 = (bool)0;
    bool local_4 = (bool)0;
    bool local_5 = (bool)0;

    if ((bound == 0.0)) {
        return alpha_1;
    }
    float under = dot(backdrop, LUMA);
    float over = dot(tint, LUMA);
    float limit = abs(bound);
    float seen = lerp(under, over, alpha_1);
    if ((bound > 0.0)) {
        local_2 = (seen > limit);
    } else {
        local_2 = false;
    }
    bool _e18 = local_2;
    if (_e18) {
        local_3 = (under > over);
    } else {
        local_3 = false;
    }
    bool _e23 = local_3;
    if (_e23) {
        return clamp(((under - limit) / (under - over)), alpha_1, 1.0);
    }
    if ((bound < 0.0)) {
        local_4 = (seen < limit);
    } else {
        local_4 = false;
    }
    bool _e35 = local_4;
    if (_e35) {
        local_5 = (over > under);
    } else {
        local_5 = false;
    }
    bool _e40 = local_5;
    if (_e40) {
        return clamp(((limit - under) / (over - under)), alpha_1, 1.0);
    }
    return alpha_1;
}

VertexOutput_vs_full_screen vs_full_screen(uint vertex_id : SV_VertexID)
{
    FullScreenVarying out_ = (FullScreenVarying)0;

    float2 corner_3 = float2(float(((vertex_id << 1u) & 2u)), float((vertex_id & 2u)));
    out_.position = float4(((corner_3 * float2(2.0, -2.0)) + float2(-1.0, 1.0)), 0.0, 1.0);
    FullScreenVarying _e23 = out_;
    const FullScreenVarying fullscreenvarying = _e23;
    const VertexOutput_vs_full_screen fullscreenvarying_1 = { fullscreenvarying.position };
    return fullscreenvarying_1;
}

int2 naga_f2i32(float2 value) {
    return int2(clamp(value, -2147483600.0, 2147483500.0));
}

float4 fs_blit(FragmentInput_fs_blit fragmentinput_fs_blit) : SV_Target0
{
    FullScreenVarying input = { fragmentinput_fs_blit.position_10 };
    float4 _e6 = t_primary.Load(int3(naga_f2i32(input.position.xy), int(0)));
    return _e6;
}

float4 fs_capture(FragmentInput_fs_capture fragmentinput_fs_capture) : SV_Target0
{
    FullScreenVarying input_1 = { fragmentinput_fs_capture.position_11 };
    float4 color_2 = t_primary.Load(int3(naga_f2i32(input_1.position.xy), int(0)));
    const float3 _e8 = srgb_to_linear(color_2.xyz);
    return float4(_e8, color_2.w);
}

float4 fs_downsample(FragmentInput_fs_downsample fragmentinput_fs_downsample) : SV_Target0
{
    FullScreenVarying input_2 = { fragmentinput_fs_downsample.position_12 };
    float2 _e7 = blur.texel_size;
    float2 center_ = ((input_2.position.xy * 2.0) * _e7);
    float2 _e11 = blur.texel_size;
    float2 offset = (0.75 * _e11);
    const float4 _e20 = sample_source((center_ + float2(-(offset.x), -(offset.y))));
    const float4 _e26 = sample_source((center_ + float2(offset.x, -(offset.y))));
    const float4 _e33 = sample_source((center_ + float2(-(offset.x), offset.y)));
    const float4 _e39 = sample_source((center_ + float2(offset.x, offset.y)));
    return (0.25 * (((_e20 + _e26) + _e33) + _e39));
}

int naga_f2i32(float value) {
    return int(clamp(value, -2147483600.0, 2147483500.0));
}

float4 fs_blur(FragmentInput_fs_blur fragmentinput_fs_blur) : SV_Target0
{
    FullScreenVarying input_3 = { fragmentinput_fs_blur.position_13 };
    bool local = (bool)0;
    float4 sum = (float4)0;
    float weights = 1.0;
    int tap = int(1);

    float2 _e5 = blur.texel_size;
    float2 center_1 = (input_3.position.xy * _e5);
    float2 _e9 = blur.direction;
    float2 _e12 = blur.texel_size;
    float2 step_ = (_e9 * _e12);
    float _e16 = blur.radius;
    int radius_2 = naga_f2i32(_e16);
    if (!((radius_2 <= int(0)))) {
        float _e25 = blur.sigma;
        local = (_e25 <= 0.0);
    } else {
        local = true;
    }
    bool _e29 = local;
    if (_e29) {
        const float4 _e30 = sample_source(center_1);
        return _e30;
    }
    float _e33 = blur.sigma;
    float _e36 = blur.sigma;
    float falloff = (-0.5 / (_e33 * _e36));
    const float4 _e40 = sample_source(center_1);
    sum = _e40;
    uint2 loop_bound_2 = uint2(4294967295u, 4294967295u);
    bool loop_init_2 = true;
    while(true) {
        if (all(loop_bound_2 == uint2(0u, 0u))) { break; }
        loop_bound_2 -= uint2(loop_bound_2.y == 0u, 1u);
        if (!loop_init_2) {
            int _e67 = tap;
            tap = asint(asuint(_e67) + asuint(int(1)));
        }
        loop_init_2 = false;
        int _e46 = tap;
        if ((_e46 <= radius_2)) {
        } else {
            break;
        }
        {
            int _e48 = tap;
            float distance_1 = float(_e48);
            float weight = exp(((distance_1 * distance_1) * falloff));
            float4 _e53 = sum;
            const float4 _e56 = sample_source((center_1 + (step_ * distance_1)));
            const float4 _e59 = sample_source((center_1 - (step_ * distance_1)));
            sum = (_e53 + (weight * (_e56 + _e59)));
            float _e63 = weights;
            weights = (_e63 + (2.0 * weight));
        }
    }
    float4 _e70 = sum;
    float _e71 = weights;
    return (_e70 / (_e71).xxxx);
}

VertexOutput_vs_glass vs_glass(uint vertex_id_1 : SV_VertexID)
{
    GlassVarying out_1 = (GlassVarying)0;

    const float2 _e3 = unit_vertex(vertex_id_1);
    float4 _e6 = glass.bounds;
    float4 _e9 = glass.content_mask;
    const float2 _e10 = clipped_corner(_e3, _e6, _e9);
    const float4 _e11 = to_device_position(_e10);
    out_1.position = _e11;
    GlassVarying _e12 = out_1;
    const GlassVarying glassvarying = _e12;
    const VertexOutput_vs_glass glassvarying_1 = { glassvarying.position };
    return glassvarying_1;
}

float4 fs_glass(FragmentInput_fs_glass fragmentinput_fs_glass) : SV_Target0
{
    GlassVarying input_4 = { fragmentinput_fs_glass.position_15 };
    float shadow_alpha = 0.0;
    bool local_1 = (bool)0;
    float3 body = (float3)0;
    float highlight = (float)0;

    float2 position_20 = input_4.position.xy;
    float materialize = glass.state.x;
    const float _e7 = glass_distance(position_20);
    float coverage = saturate((0.5 - _e7));
    float _e16 = glass.shadow.w;
    if ((_e16 > 0.0)) {
        local_1 = (coverage < 1.0);
    } else {
        local_1 = false;
    }
    bool _e24 = local_1;
    if (_e24) {
        float4 _e27 = glass.shading;
        const float _e30 = glass_distance((position_20 - _e27.yz));
        float _e34 = glass.shading.x;
        const float _e38 = erf_approx((_e30 / (_e34 * 1.4142135)));
        float falloff_1 = (0.5 - (0.5 * _e38));
        float _e46 = glass.shadow.w;
        const float _e48 = adaptive_shadow(position_20);
        shadow_alpha = (((_e46 * falloff_1) * _e48) * materialize);
    }
    float4 _e53 = glass.shadow;
    float _e55 = shadow_alpha;
    float3 shadow = (_e53.xyz * _e55);
    if ((coverage <= 0.0)) {
        float _e59 = shadow_alpha;
        const float4 _e60 = finish_color(shadow, _e59);
        return _e60;
    }
    float _e65 = glass.optics.z;
    float depth = saturate((-(_e7) / _e65));
    float rim_side = (1.0 - depth);
    const float2 _e70 = glass_normal(position_20);
    float rim_side_4_ = (((rim_side * rim_side) * rim_side) * rim_side);
    float slope = (((rim_side * rim_side) * rim_side) * pow(max((1.0 - rim_side_4_), 0.0001), -0.75));
    float tilt = atan(slope);
    float deviation = (tilt - asin((sin(tilt) / GLASS_IOR)));
    float bend = (deviation / 0.8410687);
    float4 _e93 = glass.glow;
    float2 from_touch = (position_20 - _e93.xy);
    float _e99 = glass.glow.z;
    float moved_reach = (max(_e99, 1.0) * 1.5);
    float moved = exp((-(dot(from_touch, from_touch)) / (moved_reach * moved_reach)));
    float _e112 = glass.optics.w;
    float4 _e116 = glass.motion;
    float2 displacement = ((((_e70 * _e112) + (_e116.xy * moved)) * bend) * materialize);
    float dispersion = glass.surface.x;
    const float3 _e130 = blurred_backdrop((position_20 + (displacement * (1.0 + dispersion))));
    const float3 _e133 = blurred_backdrop((position_20 + displacement));
    const float3 _e139 = blurred_backdrop((position_20 + (displacement * (1.0 - dispersion))));
    body = float3(_e130.x, _e133.y, _e139.z);
    const float _e143 = busyness(position_20);
    float blur_adaptivity = glass.glow.w;
    if ((blur_adaptivity > 0.0)) {
        const float3 _e155 = backdrop_level((position_20 + (displacement * (1.0 + dispersion))), 0.0);
        const float3 _e159 = backdrop_level((position_20 + displacement), 0.0);
        const float3 _e166 = backdrop_level((position_20 + (displacement * (1.0 - dispersion))), 0.0);
        float3 sharp = float3(_e155.x, _e159.y, _e166.z);
        float3 _e169 = body;
        body = lerp(sharp, _e169, lerp(1.0, _e143, blur_adaptivity));
    }
    float flat = (1.0 - _e143);
    if ((materialize < 1.0)) {
        const float3 _e178 = backdrop_level(position_20, 0.0);
        float3 _e179 = body;
        body = lerp(_e178, _e179, materialize);
    }
    float3 _e181 = body;
    float backdrop_luma = dot(_e181, LUMA);
    float3 _e185 = body;
    float _e189 = glass.optics.y;
    body = max(lerp((backdrop_luma).xxx, _e185, lerp(1.0, _e189, materialize)), (0.0).xxx);
    float4 _e198 = glass.tint;
    const float3 _e200 = srgb_to_linear(_e198.xyz);
    float tint_luma = max(dot(_e200, LUMA), 0.0001);
    float _e208 = glass.state.y;
    float _e212 = glass.shading.w;
    float tone = lerp(tint_luma, backdrop_luma, (_e208 * _e212));
    float3 toned_tint = min((_e200 * (tone / tint_luma)), (1.0).xxx);
    const float3 _e221 = backdrop_level(position_20, BACKDROP_DETAIL_LEVEL);
    float _e225 = glass.tint.w;
    float _e229 = glass.motion.z;
    float _e235 = glass.state.w;
    const float _e236 = legible_alpha(_e221, toned_tint, max(_e225, (_e229 * flat)), _e235);
    float3 _e237 = body;
    body = lerp(_e237, toned_tint, (_e236 * materialize));
    float4 _e242 = glass.light;
    float facing = dot(_e70, _e242.xy);
    float toward = saturate(facing);
    float away = saturate(-(facing));
    float _e251 = glass.rim.w;
    float _e255 = glass.motion.w;
    float rim_strength = ((_e251 * (1.0 + (_e255 * flat))) * materialize);
    float _e264 = glass.light.w;
    float shade = ((((_e264 * materialize) * rim_side) * rim_side) * pow(away, 1.5));
    float3 _e271 = body;
    body = (_e271 * (1.0 - shade));
    float fresnel = pow((1.0 - cos(tilt)), 5.0);
    float _e283 = glass.light.z;
    highlight = ((_e283 * fresnel) * ((toward * toward) + ((0.45 * away) * away)));
    float _e296 = glass.surface.z;
    float line_ = saturate((1.0 - (-(_e7) / max(_e296, 0.5))));
    float _e303 = highlight;
    highlight = (_e303 + (line_ * (0.35 + (0.65 * saturate((toward + (0.5 * away)))))));
    float3 _e314 = body;
    float4 _e317 = glass.rim;
    const float3 _e319 = srgb_to_linear(_e317.xyz);
    float _e320 = highlight;
    body = (_e314 + ((_e319 * _e320) * rim_strength));
    float _e327 = glass.glow_color.w;
    if ((_e327 > 0.0)) {
        float4 _e332 = glass.glow;
        float2 offset_1 = (position_20 - _e332.xy);
        float _e338 = glass.glow.z;
        float spread = max(_e338, 1.0);
        float falloff_2 = exp(((-2.5 * dot(offset_1, offset_1)) / (spread * spread)));
        float away_from_touch = saturate(dot(_e70, (offset_1 / (max(length(offset_1), 0.001)).xx)));
        float edge = ((rim_side * rim_side) * (0.35 + (0.65 * away_from_touch)));
        float _e363 = glass.glow_color.w;
        float glow = (((_e363 * materialize) * falloff_2) * (0.25 + (1.5 * edge)));
        float3 _e371 = body;
        float4 _e374 = glass.glow_color;
        const float3 _e376 = srgb_to_linear(_e374.xyz);
        body = (_e371 + (_e376 * glow));
    }
    float3 _e379 = body;
    const float3 _e381 = linear_to_srgb(saturate(_e379));
    const float _e382 = dither(position_20);
    float3 color_3 = saturate((_e381 + ((_e382 / 510.0)).xxx));
    float _e388 = shadow_alpha;
    float alpha_2 = (coverage + (_e388 * (1.0 - coverage)));
    const float4 _e398 = finish_color(((color_3 * coverage) + (shadow * (1.0 - coverage))), alpha_2);
    return _e398;
}

VertexOutput_vs_mesh vs_mesh(MeshVertex vertex)
{
    MeshVarying out_2 = (MeshVarying)0;

    float _e6 = mesh.viewport.z;
    float2 device = (vertex.position.xy * _e6);
    float4 _e12 = mesh.viewport;
    out_2.position = float4((((device / _e12.xy) * float2(2.0, -2.0)) + float2(-1.0, 1.0)), vertex.position.z, 1.0);
    out_2.normal = vertex.normal.xyz;
    out_2.color = vertex.color;
    MeshVarying _e32 = out_2;
    const MeshVarying meshvarying = _e32;
    const VertexOutput_vs_mesh meshvarying_1 = { meshvarying.normal, meshvarying.color, meshvarying.position };
    return meshvarying_1;
}

float4 fs_mesh(FragmentInput_fs_mesh fragmentinput_fs_mesh) : SV_Target0
{
    MeshVarying input_5 = { fragmentinput_fs_mesh.position_17, fragmentinput_fs_mesh.normal_2, fragmentinput_fs_mesh.color_1 };
    float3 normal = (float3)0;

    normal = normalize(input_5.normal);
    float _e5 = normal.z;
    if ((_e5 < 0.0)) {
        float3 _e8 = normal;
        normal = -(_e8);
    }
    float4 _e12 = mesh.light;
    float3 light = _e12.xyz;
    float3 view = float3(0.0, 0.0, 1.0);
    const float3 _e20 = srgb_to_linear(input_5.color.xyz);
    float3 _e21 = normal;
    float _e28 = mesh.material.x;
    float diffuse = (max(dot(_e21, light), 0.0) * _e28);
    float3 half_vector = normalize((light + view));
    float3 _e32 = normal;
    float _e39 = mesh.material.z;
    float _e44 = mesh.material.y;
    float specular = (pow(max(dot(_e32, half_vector), 0.0), _e39) * _e44);
    float3 _e46 = normal;
    float _e57 = mesh.material.w;
    float rim = (pow((1.0 - max(dot(_e46, view), 0.0)), 3.0) * _e57);
    float _e62 = mesh.light.w;
    float3 color_4 = ((_e20 * (_e62 + diffuse)) + ((specular + rim)).xxx);
    const float3 _e69 = linear_to_srgb(saturate(color_4));
    return float4(_e69, input_5.color.w);
}

VertexOutput_vs_mesh_composite vs_mesh_composite(uint vertex_id_2 : SV_VertexID)
{
    FullScreenVarying out_3 = (FullScreenVarying)0;

    const float2 _e3 = unit_vertex(vertex_id_2);
    float4 _e6 = composite.bounds;
    float4 _e9 = composite.content_mask;
    const float2 _e10 = clipped_corner(_e3, _e6, _e9);
    const float4 _e11 = to_device_position(_e10);
    out_3.position = _e11;
    FullScreenVarying _e12 = out_3;
    const FullScreenVarying fullscreenvarying_2 = _e12;
    const VertexOutput_vs_mesh_composite fullscreenvarying_2_ = { fullscreenvarying_2.position };
    return fullscreenvarying_2_;
}

uint2 NagaMipDimensions2D(Texture2D<float4> tex, uint mip_level)
{
    uint4 ret;
    tex.GetDimensions(mip_level, ret.x, ret.y, ret.z);
    return ret.xy;
}

float4 fs_mesh_composite(FragmentInput_fs_mesh_composite fragmentinput_fs_mesh_composite) : SV_Target0
{
    FullScreenVarying input_6 = { fragmentinput_fs_mesh_composite.position_19 };
    float radius = (float)0;

    float2 position_21 = input_6.position.xy;
    float4 _e5 = composite.bounds;
    float2 local_6 = (position_21 - _e5.xy);
    float2 uv_3 = (local_6 / float2(NagaMipDimensions2D(t_primary, int(0))));
    float4 color_5 = t_primary.SampleLevel(s_linear, uv_3, 0.0);
    float4 _e19 = composite.bounds;
    float2 half_size_1 = (_e19.zw * 0.5);
    float2 from_center_1 = (local_6 - half_size_1);
    float4 radii_1 = composite.corner_radii;
    radius = ((from_center_1.y < 0.0) ? radii_1.x : radii_1.w);
    if ((from_center_1.x >= 0.0)) {
        radius = ((from_center_1.y < 0.0) ? radii_1.y : radii_1.z);
    }
    float _e45 = radius;
    float2 corner_4 = ((abs(from_center_1) - half_size_1) + (_e45).xx);
    float _e58 = radius;
    float distance_2 = ((length(max(corner_4, (0.0).xx)) + min(max(corner_4.x, corner_4.y), 0.0)) - _e58);
    float clip_ = saturate((0.5 - distance_2));
    const float4 _e67 = finish_color((color_5.xyz * clip_), (color_5.w * clip_));
    return _e67;
}
