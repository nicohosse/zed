//! Liquid glass: a translucent surface that lenses, blurs, tints and lights
//! whatever was painted beneath it.
//!
//! Glass is painted with [`Window::paint_glass`](crate::Window::paint_glass)
//! or with the [`glass`](crate::Styled::glass) style. Each renderer captures
//! what was drawn before the glass, blurs it with a Gaussian of the style's
//! radius, and runs one fragment shader over the result. That shader models
//! the glass as a slab whose rim curves down like a squircle, so it
//!
//! - refracts the backdrop through the curved rim, with a little chromatic
//!   dispersion, while the flat middle shows the blurred backdrop undisturbed,
//! - tints like colored glass, with the tint's lightness following the
//!   brightness of what is beneath it,
//! - lights the rim with a Fresnel highlight from a movable light, darkens the
//!   rim facing away from it, and can glow where it is touched,
//! - drops a soft shadow that deepens over busy content and fades over plain
//!   light backgrounds, and
//! - melts shapes of one group into each other when they come close.
//!
//! The shader is the same on every platform, so glass looks the same on each.

use crate::{
    Bounds, ContentMask, Corners, DevicePixels, DrawOrder, Hsla, Pixels, Point, Rgba, ScaledPixels,
    Size, point, px, size,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The most shapes one glass group can hold.
pub const MAX_GLASS_SHAPES: usize = 4;

/// How a glass surface treats what is beneath it.
///
/// Lengths are in logical pixels and scale with the window. The defaults are
/// a neutral starting point; applications usually derive every value from
/// their design tokens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlassStyle {
    /// The glass's color. Its alpha is how strongly it tints the backdrop.
    pub tint: Hsla,
    /// How far the tint's lightness follows the backdrop's, from 0 (a flat
    /// tint) to 1 (the tint takes the backdrop's lightness).
    pub tone_range: f32,
    /// The standard deviation of the Gaussian blur applied to the backdrop.
    pub blur: Pixels,
    /// How saturated the backdrop is beneath the tint. 1 leaves it unchanged.
    pub saturation: f32,
    /// How wide the curved rim is. Refraction and the rim light happen there.
    pub bevel: Pixels,
    /// How far the rim displaces the backdrop at its steepest point. Positive
    /// values pull in what lies just outside the glass, as thick glass does.
    pub refraction: Pixels,
    /// How far the color channels separate under refraction, as a fraction
    /// of the displacement.
    pub dispersion: f32,
    /// The corner exponent: 2 draws circular corners, larger values draw the
    /// continuous corners of a superellipse.
    pub corner_exponent: f32,
    /// How close shapes of one group must come before they melt together.
    pub merge: Pixels,
    /// The highlight color on the rim. Its alpha is the highlight's strength.
    pub rim: Hsla,
    /// The width of the bright line along the edge.
    pub rim_width: Pixels,
    /// Where the light comes from, in degrees clockwise from the top of the
    /// window: 315 is the top left.
    pub light_angle: f32,
    /// How bright the Fresnel highlight across the rim is.
    pub specular: f32,
    /// How much the rim facing away from the light darkens.
    pub shade: f32,
    /// The drop shadow's color. Its alpha is the shadow's strength.
    pub shadow: Hsla,
    /// The standard deviation of the drop shadow.
    pub shadow_blur: Pixels,
    /// How far the drop shadow falls from the glass.
    pub shadow_offset: Point<Pixels>,
    /// How much the tint and shadow adapt to the backdrop, from 0 to 1.
    pub adaptivity: f32,
    /// A glow where the glass is touched, if any.
    pub glow: Option<GlassGlow>,
    /// How far the glass has materialized, from 0 (invisible) to 1. Glass
    /// appears by gaining its lensing, blur and light, not by fading in.
    pub materialize: f32,
}

impl Default for GlassStyle {
    fn default() -> Self {
        Self {
            tint: Hsla {
                h: 0.,
                s: 0.,
                l: 1.,
                a: 0.2,
            },
            tone_range: 0.2,
            blur: px(12.),
            saturation: 1.6,
            bevel: px(14.),
            refraction: px(10.),
            dispersion: 0.15,
            corner_exponent: 2.,
            merge: px(16.),
            rim: Hsla {
                h: 0.,
                s: 0.,
                l: 1.,
                a: 0.6,
            },
            rim_width: px(1.),
            light_angle: 315.,
            specular: 0.5,
            shade: 0.15,
            shadow: Hsla {
                h: 0.,
                s: 0.,
                l: 0.,
                a: 0.25,
            },
            shadow_blur: px(16.),
            shadow_offset: point(px(0.), px(6.)),
            adaptivity: 1.,
            glow: None,
            materialize: 1.,
        }
    }
}

impl GlassStyle {
    /// How far beyond its shapes the glass draws, for its shadow.
    pub fn overhang(&self) -> Pixels {
        if self.shadow.a <= 0. {
            return px(1.);
        }
        let offset = self.shadow_offset.x.abs().max(self.shadow_offset.y.abs());
        self.shadow_blur * 3. + offset + px(1.)
    }

    /// How far beyond its shapes the glass reads the backdrop.
    pub fn reach(&self) -> Pixels {
        self.blur * 3. + self.refraction.abs() * (1. + self.dispersion.abs()) + px(2.)
    }
}

/// A glow on glass, where it is touched.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlassGlow {
    /// The centre of the glow.
    pub center: Point<Pixels>,
    /// How far the glow spreads.
    pub radius: Pixels,
    /// The glow's color. Its alpha is the glow's strength.
    pub color: Hsla,
}

/// One shape of a glass group, in device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GlassShape {
    /// The shape's bounds.
    pub bounds: Bounds<ScaledPixels>,
    /// The radii of the shape's corners.
    pub corner_radii: Corners<ScaledPixels>,
}

/// Glass in the scene: up to [`MAX_GLASS_SHAPES`] shapes that refract and
/// blur what was drawn before them, in device pixels.
#[derive(Clone, Copy, Debug)]
pub struct PaintGlass {
    /// The glass's position among the scene's other primitives.
    pub order: DrawOrder,
    /// Where the glass draws: its shapes, merged, with room for the shadow.
    pub bounds: Bounds<ScaledPixels>,
    /// The clip applied to the glass.
    pub content_mask: ContentMask<ScaledPixels>,
    /// The shapes. Only the first `shape_count` are used.
    pub shapes: [GlassShape; MAX_GLASS_SHAPES],
    /// How many shapes the glass has, at least one.
    pub shape_count: u32,
    /// The glass's optics, scaled to device pixels.
    pub style: GlassStyle,
    /// The window's scale factor, which scales the style's lengths.
    pub scale_factor: f32,
}

impl PaintGlass {
    /// The area whose backdrop the glass reads: its bounds and the reach of
    /// its blur and refraction.
    pub fn backdrop_bounds(&self) -> Bounds<ScaledPixels> {
        let reach = self.style.reach().scale(self.scale_factor);
        self.bounds.dilate(reach)
    }

    /// The Gaussian blur's standard deviation, in device pixels.
    pub fn blur_sigma(&self) -> f32 {
        (self.style.blur.0 * self.scale_factor).max(0.)
    }

    /// The values the glass shaders read. Each renderer uploads this struct
    /// as it is, so its layout is shared by every shading language: four
    /// float vectors per field, with no padding.
    ///
    /// `backdrop` is the captured area of the window, and `sampling` says how
    /// the renderer stored it.
    pub fn uniforms(
        &self,
        backdrop: Bounds<ScaledPixels>,
        sampling: BackdropSampling,
    ) -> GlassUniforms {
        let scale = self.scale_factor;
        let style = &self.style;
        let device = |length: Pixels| length.0 * scale;
        let light = style.light_angle.to_radians();
        let glow = style.glow.unwrap_or(GlassGlow {
            center: Point::default(),
            radius: px(1.),
            color: Hsla::transparent_black(),
        });
        let mut shapes = [[0.; 8]; MAX_GLASS_SHAPES];
        for (target, shape) in shapes.iter_mut().zip(&self.shapes) {
            let radii = &shape.corner_radii;
            *target = [
                shape.bounds.origin.x.0,
                shape.bounds.origin.y.0,
                shape.bounds.size.width.0,
                shape.bounds.size.height.0,
                radii.top_left.0,
                radii.top_right.0,
                radii.bottom_right.0,
                radii.bottom_left.0,
            ];
        }
        GlassUniforms {
            bounds: bounds_vector(self.bounds),
            content_mask: bounds_vector(self.content_mask.bounds),
            backdrop: bounds_vector(backdrop),
            backdrop_scale: sampling.scale,
            backdrop_limit: sampling.limit,
            tint: rgba_vector(style.tint),
            rim: rgba_vector(style.rim),
            shadow: rgba_vector(style.shadow),
            glow_color: rgba_vector(glow.color),
            glow: [
                glow.center.x.0 * scale,
                glow.center.y.0 * scale,
                device(glow.radius).max(1.),
                0.,
            ],
            light: [light.sin(), -light.cos(), style.specular, style.shade],
            optics: [
                self.blur_sigma(),
                style.saturation,
                device(style.bevel).max(1.),
                device(style.refraction),
            ],
            surface: [
                style.dispersion,
                device(style.merge).max(0.),
                device(style.rim_width).max(0.),
                style.corner_exponent.max(1.),
            ],
            shading: [
                device(style.shadow_blur).max(0.5),
                device(style.shadow_offset.x),
                device(style.shadow_offset.y),
                style.adaptivity.clamp(0., 1.),
            ],
            state: [
                style.materialize.clamp(0., 1.),
                style.tone_range.clamp(0., 1.),
                self.shape_count.clamp(1, MAX_GLASS_SHAPES as u32) as f32,
                0.,
            ],
            shapes,
        }
    }
}

fn bounds_vector(bounds: Bounds<ScaledPixels>) -> [f32; 4] {
    [
        bounds.origin.x.0,
        bounds.origin.y.0,
        bounds.size.width.0,
        bounds.size.height.0,
    ]
}

fn rgba_vector(color: Hsla) -> [f32; 4] {
    let rgba = Rgba::from(color);
    [rgba.r, rgba.g, rgba.b, rgba.a]
}

/// The values the glass shaders read, in device pixels and sRGB colors.
///
/// Every field is a vector of four floats, so the struct needs no padding in
/// WGSL, Metal or HLSL constant buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct GlassUniforms {
    /// The drawn area: origin and size.
    pub bounds: [f32; 4],
    /// The clip: origin and size.
    pub content_mask: [f32; 4],
    /// The captured backdrop's area in the window: origin and size.
    pub backdrop: [f32; 4],
    /// See [`BackdropSampling::scale`].
    pub backdrop_scale: [f32; 4],
    /// See [`BackdropSampling::limit`].
    pub backdrop_limit: [f32; 4],
    /// The tint, with its strength as alpha.
    pub tint: [f32; 4],
    /// The rim highlight, with its strength as alpha.
    pub rim: [f32; 4],
    /// The drop shadow, with its strength as alpha.
    pub shadow: [f32; 4],
    /// The glow, with its strength as alpha.
    pub glow_color: [f32; 4],
    /// The glow's centre and radius.
    pub glow: [f32; 4],
    /// The direction towards the light, the specular strength and the shade.
    pub light: [f32; 4],
    /// The blur's deviation, the saturation, the bevel and the refraction.
    pub optics: [f32; 4],
    /// The dispersion, the merge distance, the rim width and the corner exponent.
    pub surface: [f32; 4],
    /// The shadow's deviation and offset, and the adaptivity.
    pub shading: [f32; 4],
    /// The materialization, the tone range and the shape count.
    pub state: [f32; 4],
    /// Each shape's origin, size and corner radii.
    pub shapes: [[f32; 8]; MAX_GLASS_SHAPES],
}

impl GlassUniforms {
    /// The struct as bytes, for uploading.
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: the struct is `repr(C)` and holds only `f32`s, so it has no
        // padding and every byte is initialized.
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        }
    }
}

/// How a renderer stored the captured backdrop, for the glass shader to read
/// it. Positions are relative to the backdrop's origin, in device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BackdropSampling {
    /// What turns a position into texture coordinates: x and y for the
    /// blurred backdrop, z and w for the unblurred pyramid, whose levels
    /// halve the backdrop's size.
    pub scale: [f32; 4],
    /// The largest texture coordinates that hold the backdrop, in the same
    /// order, so that reads past its edge repeat the edge.
    pub limit: [f32; 4],
}

/// The values the backdrop's downsampling and blur shaders read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct BlurUniforms {
    /// The size of one texel of the source, in texture coordinates.
    pub texel_size: [f32; 2],
    /// The largest texture coordinates of the source that hold the backdrop.
    pub limit: [f32; 2],
    /// The axis of a blur pass: (1, 0) or (0, 1).
    pub direction: [f32; 2],
    /// The standard deviation, in texels of the source.
    pub sigma: f32,
    /// How many taps on each side of the centre.
    pub radius: f32,
}

impl BlurUniforms {
    /// The struct as bytes, for uploading.
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: the struct is `repr(C)` and holds only `f32`s.
        unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        }
    }
}

/// How a renderer blurs the backdrop for one deviation: it halves the
/// captured backdrop `level` times, then runs a separable Gaussian of
/// `sigma` texels at that size.
///
/// A Gaussian of more than a few texels needs many taps, so the backdrop is
/// first reduced until the remaining deviation is small. Downsampling a
/// Gaussian-blurred image loses nothing visible, and the bilinear upsampling
/// that follows is smooth because the result is already blurred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlurPlan {
    /// How many times the backdrop is halved first.
    pub level: u32,
    /// The deviation left to blur at that level, in its texels.
    pub sigma: f32,
    /// How many taps on each side of the centre.
    pub radius: u32,
}

/// The deviation, in texels, that the separable blur aims for after
/// halving: small enough for few taps, large enough to hide the halving.
const BLUR_TARGET_SIGMA: f32 = 2.;

/// The most halvings, which bounds the blur at about 64 times the target.
pub const MAX_BLUR_LEVEL: u32 = 5;

/// The pyramid level whose difference from the full-size backdrop measures
/// how busy the backdrop is, which deepens the glass's shadow. Renderers build
/// the pyramid at least this deep.
pub const BACKDROP_DETAIL_LEVEL: u32 = 3;

impl BlurPlan {
    /// Plans the blur of a deviation of `sigma` device pixels.
    ///
    /// Each halving applies a 4x4 tent filter, `[1, 3, 3, 1] / 8` along each
    /// axis, which blurs by a variance of 0.75 texels of the level it reads.
    /// The remaining deviation accounts for that.
    pub fn new(sigma: f32) -> Self {
        let sigma = sigma.max(0.);
        let mut level = 0;
        while level < MAX_BLUR_LEVEL && sigma / 2f32.powi(level as i32 + 1) >= BLUR_TARGET_SIGMA {
            level += 1;
        }
        let scale = 2f32.powi(level as i32);
        let halving = halving_deviation(level);
        let remaining = (sigma * sigma - halving * halving).max(0.).sqrt() / scale;
        let radius = (remaining * 3.).ceil() as u32;
        Self {
            level,
            sigma: remaining,
            radius,
        }
    }

    /// The deviation the halvings alone blur by, in device pixels.
    pub fn halving_deviation(&self) -> f32 {
        halving_deviation(self.level)
    }

    /// Whether the plan blurs at all.
    pub fn blurs(&self) -> bool {
        self.radius > 0
    }
}

/// The deviation, in pixels of the full-size image, of `level` tent-filtered
/// halvings. Halving `j` reads level `j - 1`, whose texels are `2^(j - 1)`
/// pixels wide, so the variances `0.75 * 4^(j - 1)` sum to `(4^k - 1) / 4`.
fn halving_deviation(level: u32) -> f32 {
    ((4f32.powi(level as i32) - 1.) / 4.).sqrt()
}

/// Backdrop textures are allocated in multiples of this many pixels, so that
/// every level of the pyramid is exactly half the size of the one above it.
pub const PYRAMID_ALIGNMENT: u32 = 1 << MAX_BLUR_LEVEL;

/// The levels of the backdrop pyramid: the full-size backdrop and each
/// halving.
pub const PYRAMID_LEVELS: u32 = MAX_BLUR_LEVEL + 1;

/// The area of the target that a glass batch reads, in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackdropRegion {
    /// The left edge.
    pub x: u32,
    /// The top edge.
    pub y: u32,
    /// The width.
    pub width: u32,
    /// The height.
    pub height: u32,
}

impl BackdropRegion {
    /// The area that a batch of glass reads, or `None` if all of it lies
    /// outside a target of `target_size`.
    pub fn of(glass: &[PaintGlass], target_size: Size<DevicePixels>) -> Option<Self> {
        let target_width = target_size.width.0.max(0) as u32;
        let target_height = target_size.height.0.max(0) as u32;
        let target = Bounds {
            origin: point(ScaledPixels(0.), ScaledPixels(0.)),
            size: size(
                ScaledPixels(target_width as f32),
                ScaledPixels(target_height as f32),
            ),
        };
        let bounds = glass
            .iter()
            .map(PaintGlass::backdrop_bounds)
            .reduce(|union, bounds| union.union(&bounds))?
            .intersect(&target);
        let left = bounds.origin.x.0.floor().max(0.) as u32;
        let top = bounds.origin.y.0.floor().max(0.) as u32;
        let right =
            ((bounds.origin.x.0 + bounds.size.width.0).ceil().max(0.) as u32).min(target_width);
        let bottom =
            ((bounds.origin.y.0 + bounds.size.height.0).ceil().max(0.) as u32).min(target_height);
        (right > left && bottom > top).then_some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }

    /// The size of the region after `level` halvings, rounded up.
    pub fn level_size(&self, level: u32) -> (u32, u32) {
        (
            self.width.div_ceil(1 << level).max(1),
            self.height.div_ceil(1 << level).max(1),
        )
    }

    /// The region as bounds.
    pub fn bounds(&self) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(self.x as f32), ScaledPixels(self.y as f32)),
            size: size(
                ScaledPixels(self.width as f32),
                ScaledPixels(self.height as f32),
            ),
        }
    }
}
