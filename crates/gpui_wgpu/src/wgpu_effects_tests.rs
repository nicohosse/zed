//! Pixel tests of glass, drawn by the headless renderer.

use super::*;
use gpui::{
    BorderStyle, ContentMask, Corners, Edges, GlassShape, GlassStyle, Hsla, MAX_GLASS_SHAPES,
    PaintGlass, PlatformHeadlessRenderer, Quad, point, px,
};

const WIDTH: i32 = 160;
const HEIGHT: i32 = 96;

fn target_size() -> Size<DevicePixels> {
    Size {
        width: DevicePixels(WIDTH),
        height: DevicePixels(HEIGHT),
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: point(ScaledPixels(x), ScaledPixels(y)),
        size: Size {
            width: ScaledPixels(width),
            height: ScaledPixels(height),
        },
    }
}

fn whole_target() -> ContentMask<ScaledPixels> {
    ContentMask {
        bounds: rect(0., 0., WIDTH as f32, HEIGHT as f32),
    }
}

fn quad(bounds: Bounds<ScaledPixels>, color: Hsla) -> Quad {
    Quad {
        order: 0,
        border_style: BorderStyle::Solid,
        bounds,
        content_mask: whole_target(),
        background: color.into(),
        border_color: color,
        corner_radii: Corners::default(),
        border_widths: Edges::default(),
    }
}

/// Glass that only blurs: no tint, light, refraction or shadow.
fn plain_glass() -> GlassStyle {
    GlassStyle {
        tint: Hsla::transparent_black(),
        tone_range: 0.,
        blur: px(0.),
        saturation: 1.,
        refraction: px(0.),
        dispersion: 0.,
        rim: Hsla::transparent_black(),
        specular: 0.,
        shade: 0.,
        shadow: Hsla::transparent_black(),
        adaptivity: 0.,
        ..GlassStyle::default()
    }
}

fn glass(bounds: Bounds<ScaledPixels>, radius: f32, style: GlassStyle) -> PaintGlass {
    let mut shapes = [GlassShape::default(); MAX_GLASS_SHAPES];
    shapes[0] = GlassShape {
        bounds,
        corner_radii: Corners::all(ScaledPixels(radius)),
    };
    PaintGlass {
        order: 0,
        bounds: bounds.dilate(style.overhang().scale(1.)),
        content_mask: whole_target(),
        shapes,
        shape_count: 1,
        style,
        scale_factor: 1.,
    }
}

fn render(scene: &mut Scene) -> anyhow::Result<image::RgbaImage> {
    scene.finish();
    let mut renderer = WgpuHeadlessRenderer::new()?;
    renderer.render_scene_to_image(scene, target_size())
}

fn channel(image: &image::RgbaImage, x: u32, y: u32, channel: usize) -> f32 {
    f32::from(image.get_pixel(x, y).0[channel]) / 255.
}

fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Black on the left half, white on the right.
fn split_backdrop(scene: &mut Scene) {
    scene.insert_primitive(quad(rect(0., 0., 80., 96.), gpui::black()));
    scene.insert_primitive(quad(rect(80., 0., 80., 96.), gpui::white()));
}

#[test]
fn glass_blurs_with_the_deviation_it_asks_for() -> anyhow::Result<()> {
    let sigma = 6.;
    let mut scene = Scene::default();
    split_backdrop(&mut scene);
    scene.insert_primitive(glass(
        rect(20., 16., 120., 64.),
        0.,
        GlassStyle {
            blur: px(sigma),
            ..plain_glass()
        },
    ));
    let image = render(&mut scene)?;

    // A Gaussian blurs a step edge into the normal distribution's cumulative
    // function, whose 10% to 90% rise spans 2.563 deviations.
    let row: Vec<f32> = (40..120)
        .map(|x| srgb_to_linear(channel(&image, x, 48, 1)))
        .collect();
    let rise = |level: f32| {
        row.iter()
            .position(|value| *value >= level)
            .unwrap_or(row.len())
    };
    let width = (rise(0.9) - rise(0.1)) as f32;
    let expected = 2.563 * sigma;
    assert!(
        (width - expected).abs() <= expected * 0.2,
        "edge rose over {width} pixels, expected about {expected}: {row:?}"
    );
    // Halfway across the edge is half the light, not half the sRGB value.
    let middle = srgb_to_linear(channel(&image, 80, 48, 1));
    assert!((middle - 0.5).abs() < 0.08, "middle was {middle}");
    Ok(())
}

#[test]
fn glass_without_blur_shows_its_backdrop_as_it_is() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    split_backdrop(&mut scene);
    scene.insert_primitive(glass(rect(20., 16., 120., 64.), 0., plain_glass()));
    let image = render(&mut scene)?;
    assert!(channel(&image, 70, 48, 1) < 0.02);
    assert!(channel(&image, 90, 48, 1) > 0.98);
    Ok(())
}

#[test]
fn glass_never_reads_what_was_painted_after_it() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::black()));
    scene.insert_primitive(glass(
        rect(20., 16., 60., 64.),
        0.,
        GlassStyle {
            blur: px(8.),
            ..plain_glass()
        },
    ));
    // White, beside the glass, within the reach of its blur.
    scene.insert_primitive(quad(rect(84., 16., 40., 64.), gpui::white()));
    let image = render(&mut scene)?;
    assert!(
        channel(&image, 78, 48, 1) < 0.02,
        "the glass blurred in later paint"
    );
    assert!(channel(&image, 90, 48, 1) > 0.98);
    Ok(())
}

#[test]
fn glass_tints_like_colored_glass() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    split_backdrop(&mut scene);
    scene.insert_primitive(glass(
        rect(20., 16., 120., 64.),
        0.,
        GlassStyle {
            tint: gpui::blue().opacity(0.5),
            tone_range: 0.5,
            adaptivity: 1.,
            ..plain_glass()
        },
    ));
    let image = render(&mut scene)?;
    // Blue tints both halves, and the tint is lighter over white.
    assert!(channel(&image, 40, 48, 2) > channel(&image, 40, 48, 0) + 0.2);
    assert!(channel(&image, 120, 48, 2) > channel(&image, 120, 48, 0));
    let over_black = channel(&image, 40, 48, 2);
    let over_white = channel(&image, 120, 48, 2);
    assert!(over_white > over_black, "{over_white} <= {over_black}");
    Ok(())
}

#[test]
fn glass_refracts_what_lies_beyond_its_rim() -> anyhow::Result<()> {
    let refracted = |refraction: f32| -> anyhow::Result<f32> {
        let mut scene = Scene::default();
        scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::black()));
        // A red stripe just outside the glass's left edge.
        scene.insert_primitive(quad(rect(34., 0., 6., 96.), gpui::red()));
        scene.insert_primitive(glass(
            rect(40., 16., 80., 64.),
            16.,
            GlassStyle {
                bevel: px(16.),
                refraction: px(refraction),
                ..plain_glass()
            },
        ));
        let image = render(&mut scene)?;
        Ok(channel(&image, 41, 48, 0))
    };
    assert!(refracted(0.)? < 0.02);
    assert!(refracted(12.)? > 0.5);
    Ok(())
}

#[test]
fn glass_lights_its_rim_toward_the_light() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::black()));
    scene.insert_primitive(glass(
        rect(30., 16., 100., 64.),
        20.,
        GlassStyle {
            rim: gpui::white(),
            rim_width: px(1.5),
            specular: 1.,
            light_angle: 315.,
            ..plain_glass()
        },
    ));
    let image = render(&mut scene)?;
    let top_left = channel(&image, 36, 22, 1);
    let bottom_right = channel(&image, 123, 73, 1);
    let center = channel(&image, 80, 48, 1);
    assert!(top_left > bottom_right, "{top_left} <= {bottom_right}");
    assert!(top_left > 0.3, "the lit corner was {top_left}");
    assert!(center < 0.02, "the flat middle was lit: {center}");
    Ok(())
}

#[test]
fn glass_drops_a_shadow_that_deepens_over_busy_content() -> anyhow::Result<()> {
    let shadow_at = |busy: bool| -> anyhow::Result<f32> {
        let mut scene = Scene::default();
        scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::white()));
        if busy {
            for stripe in 0..40 {
                let x = stripe as f32 * 4.;
                scene.insert_primitive(quad(rect(x, 0., 2., 96.), gpui::black().opacity(0.3)));
            }
        }
        scene.insert_primitive(glass(
            rect(40., 10., 80., 50.),
            12.,
            GlassStyle {
                shadow: gpui::black().opacity(0.4),
                shadow_blur: px(6.),
                shadow_offset: point(px(0.), px(6.)),
                adaptivity: 1.,
                ..plain_glass()
            },
        ));
        let image = render(&mut scene)?;
        // Below the glass, on a light column of the stripes.
        let below = channel(&image, 81, 66, 1);
        let far = channel(&image, 81, 92, 1);
        Ok(far - below)
    };
    let plain = shadow_at(false)?;
    let busy = shadow_at(true)?;
    assert!(plain > 0.02, "no shadow on a plain background: {plain}");
    assert!(
        busy > plain,
        "the shadow over busy content ({busy}) wasn't deeper than {plain}"
    );
    Ok(())
}

#[test]
fn glass_that_has_not_materialized_is_invisible() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    split_backdrop(&mut scene);
    scene.insert_primitive(glass(
        rect(20., 16., 120., 64.),
        12.,
        GlassStyle {
            materialize: 0.,
            ..GlassStyle::default()
        },
    ));
    let image = render(&mut scene)?;
    assert!(channel(&image, 70, 48, 1) < 0.02);
    assert!(channel(&image, 90, 48, 1) > 0.98);
    Ok(())
}

#[test]
fn glass_on_a_target_that_cannot_be_read_is_drawn_offscreen() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    split_backdrop(&mut scene);
    scene.insert_primitive(glass(
        rect(20., 16., 120., 64.),
        0.,
        GlassStyle {
            blur: px(6.),
            ..plain_glass()
        },
    ));
    scene.finish();
    let mut renderer = WgpuHeadlessRenderer::new()?;
    renderer.ensure_render_target(target_size())?;
    let render_target = renderer
        .render_target
        .as_ref()
        .context("render target missing")?;
    let target = FrameTarget {
        texture: &render_target.texture,
        view: &render_target.view,
        copyable: false,
    };
    renderer
        .core
        .render_frame(&scene, target, target_size(), wgpu::Color::BLACK)?;
    let image = renderer.read_image()?;
    let middle = srgb_to_linear(channel(&image, 80, 48, 1));
    assert!((middle - 0.5).abs() < 0.08, "middle was {middle}");
    assert!(channel(&image, 5, 48, 1) < 0.02);
    assert!(channel(&image, 155, 48, 1) > 0.98);
    Ok(())
}
