//! Pixel tests of glass and meshes, drawn by the headless renderer.

use super::*;
use gpui::{
    BorderStyle, ContentMask, Corners, Edges, GlassGlow, GlassLegibility, GlassShape, GlassStyle,
    Hsla, MAX_GLASS_SHAPES, Mesh, MeshLighting, MeshVertex, PaintGlass, PaintMesh,
    PlatformHeadlessRenderer, Quad, Rgba, point, px,
};
use std::sync::Arc;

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
fn adaptive_blur_stays_clear_over_plain_content_and_blurs_busy_content() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    // Plain grey on the left, fine stripes on the right.
    scene.insert_primitive(quad(rect(0., 0., 80., 96.), gpui::hsla(0., 0., 0.5, 1.)));
    for stripe in 0..20 {
        let color = if stripe % 2 == 0 {
            gpui::black()
        } else {
            gpui::white()
        };
        scene.insert_primitive(quad(rect(80. + stripe as f32 * 4., 0., 4., 96.), color));
    }
    scene.insert_primitive(glass(
        rect(8., 16., 144., 64.),
        0.,
        GlassStyle {
            blur: px(6.),
            blur_adaptivity: 1.,
            ..plain_glass()
        },
    ));
    let image = render(&mut scene)?;
    let green = |x: u32| channel(&image, x, 48, 1);

    // Over plain grey the glass is clear: the grey shows as it is.
    assert!((green(40) - 0.5).abs() < 0.03, "{}", green(40));
    // Over the stripes it blurs them: neighbouring stripes come close.
    let swing = (120..128).map(green).fold(0.0_f32, f32::max)
        - (120..128).map(green).fold(1.0_f32, f32::min);
    assert!(swing < 0.3, "the stripes still swing by {swing}");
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
fn glass_thickens_its_tint_to_keep_its_text_legible() -> anyhow::Result<()> {
    let thin_dark_glass = GlassStyle {
        tint: gpui::black().opacity(0.3),
        ..plain_glass()
    };
    let white_text = GlassLegibility {
        text: gpui::white(),
        contrast: 4.5,
    };
    let luminance = |image: &image::RgbaImage, x: u32| srgb_to_linear(channel(image, x, 48, 1));

    let mut plain = Scene::default();
    split_backdrop(&mut plain);
    plain.insert_primitive(glass(rect(20., 16., 120., 64.), 0., thin_dark_glass));
    let plain = render(&mut plain)?;

    let mut legible = Scene::default();
    split_backdrop(&mut legible);
    legible.insert_primitive(glass(
        rect(20., 16., 120., 64.),
        0.,
        GlassStyle {
            legibility: Some(white_text),
            ..thin_dark_glass
        },
    ));
    let legible = render(&mut legible)?;

    // Over white, thin glass is too bright for white text, so the tint
    // thickens until the text keeps its contrast, and no further.
    let limit = white_text.luminance_bound();
    assert!(luminance(&plain, 120) > limit + 0.1);
    let over_white = luminance(&legible, 120);
    assert!(over_white <= limit + 0.02, "{over_white} above {limit}");
    assert!(over_white >= limit - 0.05, "{over_white} far below {limit}");
    // Over black the text already holds, and the glass stays as thin.
    assert!((luminance(&legible, 40) - luminance(&plain, 40)).abs() < 0.01);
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
fn a_touch_lights_the_glass_softly_and_its_far_rim_most() -> anyhow::Result<()> {
    let mut scene = Scene::default();
    scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::black()));
    scene.insert_primitive(glass(
        rect(20., 16., 120., 64.),
        24.,
        GlassStyle {
            glow: Some(GlassGlow {
                center: point(px(60.), px(48.)),
                radius: px(48.),
                color: gpui::white(),
            }),
            bevel: px(14.),
            ..plain_glass()
        },
    ));
    let image = render(&mut scene)?;
    let green = |x: u32| channel(&image, x, 48, 1);

    // Through the flat middle the light fades smoothly with distance, with
    // no edge where a circle would end.
    let steps: Vec<f32> = (60..100).step_by(4).map(green).collect();
    for pair in steps.windows(2) {
        assert!(pair[1] <= pair[0] + 1e-3, "{steps:?}");
        assert!(pair[0] - pair[1] < 0.08, "a step in the light: {steps:?}");
    }
    // The rim facing away from the touch lights more than the middle near
    // it does.
    assert!(green(22) > green(70), "{} <= {}", green(22), green(70));
    Ok(())
}

#[test]
fn moving_glass_lags_its_refraction_only_near_the_touch() -> anyhow::Result<()> {
    let style = |parallax| GlassStyle {
        refraction: px(10.),
        bevel: px(12.),
        parallax,
        glow: Some(GlassGlow {
            center: point(px(30.), px(48.)),
            radius: px(16.),
            color: Hsla::transparent_black(),
        }),
        ..plain_glass()
    };
    let draw = |parallax| -> anyhow::Result<image::RgbaImage> {
        let mut scene = Scene::default();
        for stripe in 0..40 {
            let color = if stripe % 2 == 0 {
                gpui::black()
            } else {
                gpui::white()
            };
            scene.insert_primitive(quad(rect(stripe as f32 * 4., 0., 4., 96.), color));
        }
        // Two pieces of one glass group: one under the touch, one far away.
        let mut both = glass(rect(10., 28., 40., 40.), 12., style(parallax));
        both.shapes[1] = GlassShape {
            bounds: rect(110., 28., 40., 40.),
            corner_radii: Corners::all(ScaledPixels(12.)),
        };
        both.shape_count = 2;
        both.bounds = rect(0., 0., 160., 96.);
        scene.insert_primitive(both);
        render(&mut scene)
    };

    let still = draw(point(px(0.), px(0.)))?;
    let moving = draw(point(px(8.), px(0.)))?;
    let differs = |x: u32| (channel(&still, x, 48, 1) - channel(&moving, x, 48, 1)).abs();

    // The rim under the touch bends a different part of the backdrop; the
    // far piece's rim is untouched.
    assert!(
        differs(12) > 0.05 || differs(13) > 0.05,
        "the touched rim did not lag"
    );
    assert!(
        differs(112) < 0.01 && differs(113) < 0.01,
        "the far rim lagged too"
    );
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

fn triangle(points: [(f32, f32); 3], depth: f32, color: Rgba) -> Mesh {
    Mesh {
        vertices: points
            .iter()
            .map(|(x, y)| MeshVertex::new(*x, *y, depth, [0., 0., 1.], color))
            .collect(),
        indices: vec![0, 1, 2],
    }
}

fn mesh(mesh: Mesh, bounds: Bounds<ScaledPixels>) -> PaintMesh {
    PaintMesh {
        order: 0,
        bounds,
        content_mask: whole_target(),
        corner_radii: Corners::default(),
        mesh: Arc::new(mesh),
        lighting: MeshLighting {
            direction: [0., 0., 1.],
            ambient: 0.,
            diffuse: 1.,
            specular: 0.,
            shininess: 1.,
            rim: 0.,
        },
        scale_factor: 1.,
    }
}

#[test]
fn meshes_hide_what_lies_behind_them_by_depth() -> anyhow::Result<()> {
    let red = Rgba {
        r: 1.,
        g: 0.,
        b: 0.,
        a: 1.,
    };
    let green = Rgba {
        r: 0.,
        g: 1.,
        b: 0.,
        a: 1.,
    };
    // The near triangle comes first, the far one second: depth, not order,
    // decides what shows.
    let mut both = triangle([(0., 0.), (80., 0.), (0., 80.)], 0.2, red);
    let far = triangle([(0., 0.), (80., 0.), (0., 80.)], 0.6, green);
    both.vertices.extend(far.vertices);
    both.indices.extend([3, 4, 5]);

    let mut scene = Scene::default();
    scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::blue()));
    scene.insert_primitive(mesh(both, rect(10., 8., 80., 80.)));
    let image = render(&mut scene)?;
    assert!(channel(&image, 20, 20, 0) > 0.95 && channel(&image, 20, 20, 1) < 0.05);
    // Beyond the triangles, the background shows through.
    assert!(channel(&image, 85, 80, 2) > 0.95);
    // The diagonal edge is antialiased.
    let edge = (10..90).any(|x| {
        let red = channel(&image, x, 50, 0);
        red > 0.1 && red < 0.9
    });
    assert!(edge, "the mesh's edge has no partial coverage");
    Ok(())
}

#[test]
fn meshes_are_lit_from_the_light_direction() -> anyhow::Result<()> {
    let white = Rgba {
        r: 1.,
        g: 1.,
        b: 1.,
        a: 1.,
    };
    let facing = |normal: [f32; 3]| -> anyhow::Result<f32> {
        let mut triangle = triangle([(0., 0.), (60., 0.), (0., 60.)], 0.5, white);
        for vertex in &mut triangle.vertices {
            *vertex = MeshVertex::new(vertex.position[0], vertex.position[1], 0.5, normal, white);
        }
        let mut scene = Scene::default();
        scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::black()));
        scene.insert_primitive(mesh(triangle, rect(0., 0., 60., 60.)));
        let image = render(&mut scene)?;
        Ok(channel(&image, 10, 10, 1))
    };
    let toward = facing([0., 0., 1.])?;
    let tilted = facing([1., 0., 1.])?;
    assert!(toward > tilted, "{toward} <= {tilted}");
    Ok(())
}

#[test]
fn glass_shapes_melt_together_when_close() -> anyhow::Result<()> {
    let mut style = GlassStyle {
        tint: gpui::white(),
        merge: px(24.),
        ..plain_glass()
    };
    style.tint.a = 1.;
    let mut shapes = [GlassShape::default(); MAX_GLASS_SHAPES];
    shapes[0] = GlassShape {
        bounds: rect(20., 30., 50., 36.),
        corner_radii: Corners::all(ScaledPixels(18.)),
    };
    shapes[1] = GlassShape {
        bounds: rect(78., 30., 50., 36.),
        corner_radii: Corners::all(ScaledPixels(18.)),
    };
    let mut scene = Scene::default();
    scene.insert_primitive(quad(rect(0., 0., 160., 96.), gpui::black()));
    scene.insert_primitive(PaintGlass {
        order: 0,
        bounds: rect(0., 0., 160., 96.),
        content_mask: whole_target(),
        shapes,
        shape_count: 2,
        style,
        scale_factor: 1.,
    });
    let image = render(&mut scene)?;
    // The gap between the shapes is bridged at their centre line.
    assert!(
        channel(&image, 74, 48, 1) > 0.9,
        "no bridge between the shapes"
    );
    // But not far from it, where the shapes are rounded off.
    assert!(channel(&image, 74, 31, 1) < 0.1);
    Ok(())
}

/// Plain `ground` on the left and fine black and white stripes on the
/// right, under one glass layer drawn in `style`.
fn over_plain_and_busy(style: GlassStyle, ground: Hsla) -> anyhow::Result<image::RgbaImage> {
    let mut scene = Scene::default();
    scene.insert_primitive(quad(rect(0., 0., 80., 96.), ground));
    for stripe in 0..20 {
        let color = if stripe % 2 == 0 {
            gpui::black()
        } else {
            gpui::white()
        };
        scene.insert_primitive(quad(rect(80. + stripe as f32 * 4., 0., 4., 96.), color));
    }
    scene.insert_primitive(glass(rect(8., 16., 144., 64.), 16., style));
    render(&mut scene)
}

/// The mean of `channel` over the eight pixels from `x` along row `y`,
/// which spans a black and a white stripe.
fn mean(image: &image::RgbaImage, x: u32, y: u32, channel_index: usize) -> f32 {
    (x..x + 8)
        .map(|at| channel(image, at, y, channel_index))
        .sum::<f32>()
        / 8.
}

#[test]
fn glass_thickens_its_tint_over_a_flat_backdrop_only() -> anyhow::Result<()> {
    let thin = GlassStyle {
        tint: gpui::blue().opacity(0.1),
        ..plain_glass()
    };
    let plain = over_plain_and_busy(thin, gpui::black())?;
    let floored = over_plain_and_busy(
        GlassStyle {
            flat_tint: 0.6,
            ..thin
        },
        gpui::black(),
    )?;

    // Over plain black the tint thickens to the flat tint.
    let (before, after) = (channel(&plain, 40, 48, 2), channel(&floored, 40, 48, 2));
    assert!(after > before + 0.2, "{after} <= {before} + 0.2");
    // Over the stripes it keeps its own.
    let (before, after) = (mean(&plain, 120, 48, 2), mean(&floored, 120, 48, 2));
    assert!((after - before).abs() < 0.03, "{after} != {before}");
    Ok(())
}

#[test]
fn glass_brightens_its_rim_over_a_flat_backdrop_only() -> anyhow::Result<()> {
    let lit = GlassStyle {
        rim: gpui::white().opacity(0.3),
        rim_width: px(1.5),
        specular: 1.,
        light_angle: 315.,
        ..plain_glass()
    };
    let plain = over_plain_and_busy(lit, gpui::black())?;
    let brightened = over_plain_and_busy(
        GlassStyle {
            flat_rim: 1.,
            ..lit
        },
        gpui::black(),
    )?;

    // On the top edge over plain black the rim is brighter.
    let (before, after) = (channel(&plain, 40, 16, 1), channel(&brightened, 40, 16, 1));
    assert!(after > before + 0.03, "{after} <= {before} + 0.03");
    // Over the stripes it keeps its strength.
    let (before, after) = (mean(&plain, 120, 16, 1), mean(&brightened, 120, 16, 1));
    assert!((after - before).abs() < 0.03, "{after} != {before}");
    Ok(())
}

#[test]
fn glass_that_barely_blurs_still_finds_a_white_backdrop_flat() -> anyhow::Result<()> {
    // Clear glass blurs too little to need the deep levels of the pyramid,
    // which the flat measure reads all the same; over white, a level left
    // unbuilt would call the backdrop busy.
    let thin = GlassStyle {
        tint: gpui::red().opacity(0.1),
        blur: px(1.),
        ..plain_glass()
    };
    let plain = over_plain_and_busy(thin, gpui::white())?;
    let floored = over_plain_and_busy(
        GlassStyle {
            flat_tint: 0.6,
            ..thin
        },
        gpui::white(),
    )?;

    // Over plain white the red tint thickens, taking green away.
    let (before, after) = (channel(&plain, 40, 48, 1), channel(&floored, 40, 48, 1));
    assert!(after < before - 0.2, "{after} >= {before} - 0.2");
    Ok(())
}

#[test]
fn the_shader_reads_the_pyramid_levels_the_plan_builds() {
    let shader = include_str!("shaders_effects.wgsl");
    let busy = format!("const BUSY_LEVELS: vec2<f32> = vec2<f32>(1.0, {}.0);", gpui::BUSY_COARSE_LEVEL);
    let detail = format!("const BACKDROP_DETAIL_LEVEL: f32 = {}.0;", gpui::BACKDROP_DETAIL_LEVEL);
    assert!(shader.contains(&busy), "the shader's busy levels differ from {busy}");
    assert!(shader.contains(&detail), "the shader's detail level differs from {detail}");
}
