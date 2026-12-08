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
    Bounds, ContentMask, Corners, DevicePixels, DrawOrder, Hsla, Pixels, Point, PrimitiveBatch,
    Rgba, ScaledPixels, Scene, Size, point, px, size,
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
    /// How far the blur adapts to what lies beneath, from 0 (the full blur
    /// everywhere) to 1 (the full blur only over busy content, so the glass
    /// stays clear over plain content and blurs only where detail would
    /// show through its text).
    pub blur_adaptivity: f32,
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
    /// How far the refraction lags behind the glass, as when the glass
    /// moves over content: the backdrop the rim bends is drawn from this
    /// much further along, scaled by how much the rim bends. It applies
    /// around the touch that moves the glass, through the reach of its
    /// glow, so other glass of the same group keeps its refraction still.
    /// Zero when nothing moves.
    pub parallax: Point<Pixels>,
    /// Text the glass must keep legible, if any: where the backdrop would
    /// leave that text below its contrast, the tint thickens just enough to
    /// restore it, so glass can stay clear over plain content and still
    /// hold its text over bright or busy content.
    pub legibility: Option<GlassLegibility>,
    /// The least tint strength over a flat backdrop, from 0 to 1. Glass
    /// shows by bending what lies beneath it, so over a plain ground it
    /// would vanish; there its tint thickens to at least this, and over
    /// detail it keeps the tint's own alpha. 0 leaves the tint as it is.
    pub flat_tint: f32,
    /// How much brighter the rim is over a flat backdrop, as a share of its
    /// strength: 0.5 is half again as bright. Over detail the rim keeps its
    /// own strength. 0 leaves it as it is.
    pub flat_rim: f32,
}

/// Text that glass keeps legible over any backdrop.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GlassLegibility {
    /// The text's color.
    pub text: Hsla,
    /// The contrast ratio the text keeps against the glass beneath it, such
    /// as 4.5 for body text under WCAG 2.
    pub contrast: f32,
}

impl GlassLegibility {
    /// The bound the glass shader holds the luminance beneath the text to,
    /// in linear light: positive for light text, which the glass keeps at
    /// most that bright, and negative for dark text, which it keeps at least
    /// that bright. 0 holds nothing.
    pub fn luminance_bound(&self) -> f32 {
        let text = relative_luminance(self.text);
        let contrast = self.contrast.max(1.);
        let darkest = (text + 0.05) / contrast - 0.05;
        let brightest = contrast * (text + 0.05) - 0.05;

        // Text keeps its contrast on the side of the glass it can reach:
        // light text over glass darker than it, dark text over lighter.
        if darkest > 0. {
            darkest.max(f32::EPSILON)
        } else if brightest < 1. {
            -brightest.max(f32::EPSILON)
        } else {
            0.
        }
    }
}

/// The relative luminance of `color` as WCAG 2 defines it, in linear light.
fn relative_luminance(color: Hsla) -> f32 {
    let rgba = crate::Rgba::from(color);
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };

    0.2126 * linear(rgba.r) + 0.7152 * linear(rgba.g) + 0.0722 * linear(rgba.b)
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
            blur_adaptivity: 0.,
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
            parallax: Point::default(),
            legibility: None,
            flat_tint: 0.,
            flat_rim: 0.,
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
                style.blur_adaptivity.clamp(0., 1.),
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
                style
                    .legibility
                    .map_or(0., |legibility| legibility.luminance_bound()),
            ],
            motion: [
                device(style.parallax.x),
                device(style.parallax.y),
                style.flat_tint.clamp(0., 1.),
                style.flat_rim.max(0.),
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
    /// The glow's centre and radius, and the blur adaptivity.
    pub glow: [f32; 4],
    /// The direction towards the light, the specular strength and the shade.
    pub light: [f32; 4],
    /// The blur's deviation, the saturation, the bevel and the refraction.
    pub optics: [f32; 4],
    /// The dispersion, the merge distance, the rim width and the corner exponent.
    pub surface: [f32; 4],
    /// The shadow's deviation and offset, and the adaptivity.
    pub shading: [f32; 4],
    /// The materialization, the tone range, the shape count and the
    /// luminance bound of [`GlassLegibility::luminance_bound`].
    pub state: [f32; 4],
    /// The parallax, the flat tint and the flat rim.
    pub motion: [f32; 4],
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

/// The coarse pyramid level that the glass shader compares with a finer one
/// to measure how busy the backdrop is, which adapts the blur and thickens
/// glass over flat content. Renderers build the pyramid at least this deep.
pub const BUSY_COARSE_LEVEL: u32 = 4;

/// How many halvings every glass batch builds, however little it blurs: as
/// deep as the shader reads, since a level the frame leaves unbuilt holds
/// another frame's backdrop or none, and reading it there would call a flat
/// backdrop busy wherever it is not black.
fn pyramid_depth(deepest_blur: u32) -> u32 {
    let floor = if BACKDROP_DETAIL_LEVEL > BUSY_COARSE_LEVEL {
        BACKDROP_DETAIL_LEVEL
    } else {
        BUSY_COARSE_LEVEL
    };
    deepest_blur.clamp(floor, MAX_BLUR_LEVEL)
}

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

/// The sizes of the textures a renderer keeps for glass between frames.
/// A [`GlassFramePlan`] grows them to fit its frame, and the renderer
/// reallocates whichever differ from what it holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlassTextureSizes {
    /// The size of the capture texture and of the pyramid's full-size level,
    /// in multiples of [`PYRAMID_ALIGNMENT`]. The pyramid has
    /// [`PYRAMID_LEVELS`] levels.
    pub pyramid: (u32, u32),
    /// The size of both textures of each blur, by blur index.
    pub blurs: Vec<(u32, u32)>,
}

impl GlassTextureSizes {
    fn fit_pyramid(&mut self, (width, height): (u32, u32)) {
        // Growing by a margin keeps a window that is being resized from
        // reallocating on every frame.
        let grow = |needed: u32, current: u32| {
            if needed <= current {
                current
            } else {
                needed
                    .saturating_add(needed / 4)
                    .next_multiple_of(PYRAMID_ALIGNMENT)
            }
        };
        if width > self.pyramid.0 || height > self.pyramid.1 {
            self.pyramid = (grow(width, self.pyramid.0), grow(height, self.pyramid.1));
        }
    }

    fn fit_blur(&mut self, index: usize, (width, height): (u32, u32)) {
        if self.blurs.len() <= index {
            self.blurs.resize(index + 1, (0, 0));
        }
        let current = &mut self.blurs[index];
        if width > current.0 || height > current.1 {
            *current = (
                width.max(current.0).saturating_add(width / 4).max(1),
                height.max(current.1).saturating_add(height / 4).max(1),
            );
        }
    }
}

/// One separable blur of a glass batch's backdrop.
#[derive(Clone, Debug, PartialEq)]
pub struct GlassBlurPass {
    /// The pyramid level the horizontal pass reads.
    pub level: u32,
    /// The horizontal pass, which reads the pyramid level and writes the
    /// blur's first texture.
    pub horizontal: BlurUniforms,
    /// The vertical pass, which reads the first texture and writes the
    /// second, which the glass reads.
    pub vertical: BlurUniforms,
}

/// One glass of a batch, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct GlassDraw {
    /// The values its shaders read.
    pub uniforms: GlassUniforms,
    /// The blur whose second texture it reads as its blurred backdrop, or
    /// `None` to read the unblurred pyramid instead.
    pub blur: Option<usize>,
}

/// How a renderer draws one glass batch:
///
/// 1. It copies `region` of the target into the capture texture, at its
///    origin.
/// 2. It converts the capture into the pyramid's level 0, in linear light,
///    then writes each level from the one above with `downsamples[level - 1]`,
///    always drawing into the top left `region.level_size(level)` texels.
/// 3. It runs each blur's two passes over `region.level_size(blur.level)`.
/// 4. It draws each glass over the target, reading its blur's second texture
///    and the pyramid.
#[derive(Clone, Debug, PartialEq)]
pub struct GlassBatchPlan {
    /// The area of the target the batch reads.
    pub region: BackdropRegion,
    /// The halvings: entry `i` writes level `i + 1` from level `i`.
    pub downsamples: Vec<BlurUniforms>,
    /// The blurs, by index.
    pub blurs: Vec<GlassBlurPass>,
    /// The glass, in drawing order.
    pub draws: Vec<GlassDraw>,
}

/// The glass of one frame, planned for the textures it needs. Every renderer
/// draws glass from this plan, so they agree on every texel the shaders read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GlassFramePlan {
    /// The texture sizes the plan's uniforms assume.
    pub sizes: GlassTextureSizes,
    /// One entry per glass batch of the scene, in drawing order; `None` where
    /// all of a batch's glass lies outside the target.
    pub batches: Vec<Option<GlassBatchPlan>>,
}

impl GlassFramePlan {
    /// Plans the scene's glass for a target of `target_size`, growing the
    /// textures a renderer holds, `allocated`, where the frame needs more.
    pub fn new(
        scene: &Scene,
        target_size: Size<DevicePixels>,
        allocated: &GlassTextureSizes,
    ) -> Self {
        struct Layout<'a> {
            glass: &'a [PaintGlass],
            region: BackdropRegion,
            plans: Vec<BlurPlan>,
            glass_plans: Vec<Option<usize>>,
        }

        // Textures are sized for the whole frame before any uniform is
        // written, since every batch reads them at the final size.
        let mut sizes = allocated.clone();
        let mut layouts = Vec::new();
        for batch in scene.batches() {
            let PrimitiveBatch::Glass(range) = batch else {
                continue;
            };
            let glass = &scene.glass[range];
            let Some(region) = BackdropRegion::of(glass, target_size) else {
                layouts.push(None);
                continue;
            };
            let mut plans: Vec<BlurPlan> = Vec::new();
            let glass_plans = glass
                .iter()
                .map(|glass| {
                    let plan = BlurPlan::new(glass.blur_sigma());
                    plan.blurs().then(|| {
                        plans
                            .iter()
                            .position(|known| *known == plan)
                            .unwrap_or_else(|| {
                                plans.push(plan);
                                plans.len() - 1
                            })
                    })
                })
                .collect();
            sizes.fit_pyramid((region.width, region.height));
            for (index, plan) in plans.iter().enumerate() {
                sizes.fit_blur(index, region.level_size(plan.level));
            }
            layouts.push(Some(Layout {
                glass,
                region,
                plans,
                glass_plans,
            }));
        }

        let (pyramid_width, pyramid_height) = sizes.pyramid;
        let level_texel = |level: u32| {
            (
                1. / (pyramid_width >> level).max(1) as f32,
                1. / (pyramid_height >> level).max(1) as f32,
            )
        };
        let batches = layouts
            .into_iter()
            .map(|layout| {
                let layout = layout?;
                let region = layout.region;
                let deepest = layout
                    .plans
                    .iter()
                    .map(|plan| plan.level)
                    .max()
                    .unwrap_or(0);
                let levels = pyramid_depth(deepest);
                let downsamples = (1..=levels)
                    .map(|level| {
                        let (texel_x, texel_y) = level_texel(level - 1);
                        let (used_width, used_height) = region.level_size(level - 1);
                        BlurUniforms {
                            texel_size: [texel_x, texel_y],
                            limit: [
                                (used_width as f32 - 0.5) * texel_x,
                                (used_height as f32 - 0.5) * texel_y,
                            ],
                            ..Default::default()
                        }
                    })
                    .collect();

                let blurs = layout
                    .plans
                    .iter()
                    .zip(&sizes.blurs)
                    .map(|(plan, &(blur_width, blur_height))| {
                        let (used_width, used_height) = region.level_size(plan.level);
                        let (texel_x, texel_y) = level_texel(plan.level);
                        let horizontal = BlurUniforms {
                            texel_size: [texel_x, texel_y],
                            limit: [
                                (used_width as f32 - 0.5) * texel_x,
                                (used_height as f32 - 0.5) * texel_y,
                            ],
                            direction: [1., 0.],
                            sigma: plan.sigma,
                            radius: plan.radius as f32,
                        };
                        let (blur_width, blur_height) = (blur_width as f32, blur_height as f32);
                        let vertical = BlurUniforms {
                            texel_size: [1. / blur_width, 1. / blur_height],
                            limit: [
                                (used_width as f32 - 0.5) / blur_width,
                                (used_height as f32 - 0.5) / blur_height,
                            ],
                            direction: [0., 1.],
                            ..horizontal
                        };
                        GlassBlurPass {
                            level: plan.level,
                            horizontal,
                            vertical,
                        }
                    })
                    .collect();

                let pyramid_scale = [1. / pyramid_width as f32, 1. / pyramid_height as f32];
                let pyramid_limit = [
                    (region.width as f32 - 0.5) / pyramid_width as f32,
                    (region.height as f32 - 0.5) / pyramid_height as f32,
                ];
                let draws = layout
                    .glass
                    .iter()
                    .zip(layout.glass_plans)
                    .map(|(glass, blur)| {
                        let (blur_scale, blur_limit) = match blur {
                            Some(index) => {
                                let level = layout.plans[index].level;
                                let (blur_width, blur_height) = sizes.blurs[index];
                                let (used_width, used_height) = region.level_size(level);
                                let step = (1u32 << level) as f32;
                                (
                                    [
                                        1. / (step * blur_width as f32),
                                        1. / (step * blur_height as f32),
                                    ],
                                    [
                                        (used_width as f32 - 0.5) / blur_width as f32,
                                        (used_height as f32 - 0.5) / blur_height as f32,
                                    ],
                                )
                            }
                            None => (pyramid_scale, pyramid_limit),
                        };
                        let sampling = BackdropSampling {
                            scale: [
                                blur_scale[0],
                                blur_scale[1],
                                pyramid_scale[0],
                                pyramid_scale[1],
                            ],
                            limit: [
                                blur_limit[0],
                                blur_limit[1],
                                pyramid_limit[0],
                                pyramid_limit[1],
                            ],
                        };
                        GlassDraw {
                            uniforms: glass.uniforms(region.bounds(), sampling),
                            blur,
                        }
                    })
                    .collect();

                Some(GlassBatchPlan {
                    region,
                    downsamples,
                    blurs,
                    draws,
                })
            })
            .collect();

        Self { sizes, batches }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_plans_keep_taps_few_and_deviation_whole() {
        for sigma in [0.5_f32, 2., 4., 8., 12., 24., 40., 80.] {
            let plan = BlurPlan::new(sigma);
            assert!(plan.radius <= 13, "{sigma}: {plan:?}");
            let scale = 2f32.powi(plan.level as i32);
            let halving = halving_deviation(plan.level);
            let total = ((plan.sigma * scale).powi(2) + halving.powi(2)).sqrt();
            assert!(
                (total - sigma).abs() < 0.01,
                "{sigma}: {plan:?} gives {total}"
            );
        }
    }

    #[test]
    fn every_batch_builds_the_levels_the_shader_reads() {
        for deepest_blur in 0..=MAX_BLUR_LEVEL {
            let depth = pyramid_depth(deepest_blur);
            assert!(depth >= BUSY_COARSE_LEVEL && depth >= BACKDROP_DETAIL_LEVEL);
            assert!(depth >= deepest_blur && depth <= MAX_BLUR_LEVEL);
        }
    }

    #[test]
    fn no_blur_plans_nothing() {
        assert!(!BlurPlan::new(0.).blurs());
    }

    #[test]
    fn uniforms_have_no_padding() {
        // Sixteen four-float vectors and the shapes, each eight floats.
        let floats = 16 * 4 + MAX_GLASS_SHAPES * 8;
        assert_eq!(std::mem::size_of::<GlassUniforms>(), floats * 4);
        assert_eq!(std::mem::size_of::<BlurUniforms>(), 32);
    }

    #[test]
    fn legible_text_bounds_the_glass_on_the_side_it_can_reach() {
        let bound = |text, contrast| GlassLegibility { text, contrast }.luminance_bound();

        // White text needs the glass at most this bright, black text at
        // least this bright, and text no glass can serve holds nothing.
        assert!((bound(crate::white(), 4.5) - (1.05 / 4.5 - 0.05)).abs() < 1e-4);
        assert!((bound(crate::black(), 4.5) + (4.5 * 0.05 - 0.05)).abs() < 1e-4);
        assert_eq!(bound(crate::hsla(0., 0., 0.5, 1.), 21.), 0.);
    }

    #[test]
    fn reach_covers_blur_and_refraction() {
        let style = GlassStyle::default();
        assert!(style.reach() > style.blur * 3.);
        assert!(style.reach() > style.refraction);
    }
}
