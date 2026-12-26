//! Render egui's meshes offscreen without creating a native window.
//! Run: cargo test -p dockpilot snapshots -- --ignored
use super::{Login, Pilot, visuals};
use eframe::egui::{
    Color32, ColorImage, Context, ImageData, Pos2, RawInput, Rect, TextureId,
    epaint::{Primitive, Vertex},
    pos2, vec2,
};
use std::{collections::HashMap, fs, path::Path};

const WIDTH: usize = 1420;
const HEIGHT: usize = 940;
type Atlas = HashMap<TextureId, ColorImage>;

fn sample(image: &ColorImage, uv: Pos2) -> Color32 {
    let [width, height] = image.size;
    let x = (uv.x * width as f32 - 0.5).clamp(0., (width - 1) as f32);
    let y = (uv.y * height as f32 - 0.5).clamp(0., (height - 1) as f32);
    let (left, top) = (x as usize, y as usize);
    let right = (left + 1).min(width - 1);
    let bottom = (top + 1).min(height - 1);
    let row = |r| image[(left, r)].lerp_to_gamma(image[(right, r)], x.fract());
    row(top).lerp_to_gamma(row(bottom), y.fract())
}

fn edge(a: Pos2, b: Pos2, p: Pos2) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

// Resolve shared edges once, including for partly transparent shapes.
fn covered(value: f32, a: Pos2, b: Pos2) -> bool {
    value > 0. || (value == 0. && (b.y < a.y || b.y == a.y && b.x > a.x))
}

fn triangle(
    canvas: &mut ColorImage,
    texture: &ColorImage,
    clip: Rect,
    [a, mut b, mut c]: [Vertex; 3],
) {
    let signed = edge(a.pos, b.pos, c.pos);
    if signed.abs() < f32::EPSILON {
        return;
    }
    if signed < 0. {
        std::mem::swap(&mut b, &mut c);
    }
    let area = signed.abs();
    let bounds = Rect::from_points(&[a.pos, b.pos, c.pos]).intersect(clip);
    let solid = a.color == b.color && b.color == c.color;
    let fixed = (a.uv == b.uv && b.uv == c.uv).then(|| sample(texture, a.uv));
    for y in bounds.top().floor() as usize..(bounds.bottom().ceil() as usize).min(canvas.height()) {
        for x in
            bounds.left().floor() as usize..(bounds.right().ceil() as usize).min(canvas.width())
        {
            let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
            let weights = [
                edge(b.pos, c.pos, at),
                edge(c.pos, a.pos, at),
                edge(a.pos, b.pos, at),
            ];
            if !covered(weights[0], b.pos, c.pos)
                || !covered(weights[1], c.pos, a.pos)
                || !covered(weights[2], a.pos, b.pos)
            {
                continue;
            }
            let [u, v, w] = weights.map(|n| n / area);
            let color = if solid {
                a.color
            } else {
                let component = |i: usize| {
                    (u * a.color[i] as f32 + v * b.color[i] as f32 + w * c.color[i] as f32).round()
                        as u8
                };
                Color32::from_rgba_premultiplied(
                    component(0),
                    component(1),
                    component(2),
                    component(3),
                )
            };
            let pixel = fixed.unwrap_or_else(|| {
                let uv = a.uv.to_vec2() * u + b.uv.to_vec2() * v + c.uv.to_vec2() * w;
                sample(texture, uv.to_pos2())
            });
            canvas[(x, y)] = canvas[(x, y)].blend(pixel * color);
        }
    }
}

fn capture(name: &str, demo: bool, width: usize, height: usize) {
    let ctx = Context::default();
    let mut app = Pilot::new(&ctx);
    // Never use persisted addresses or credentials in distributable screenshots.
    app.form = Login {
        port: "22".into(),
        user: "root".into(),
        ..Default::default()
    };
    app.dark = name.contains("migration");
    visuals::style(&ctx, app.dark);
    if demo {
        app.state.demo = Some(Default::default());
        if name.contains("compose") {
            app.go(super::Page::Projects);
            app.call("inventory", serde_json::json!({}));
            app.process();
            let project = super::arr(&app.state.inv["projects"])
                .iter()
                .find(|p| p["name"] == "cloud")
                .unwrap()
                .clone();
            app.open_editor(Some(&project));
            app.process();
        }
        if name.contains("migration") {
            app.go(super::Page::Containers);
            app.state.updates.open = true;
            app.call("inventory", serde_json::json!({}));
            app.process();
            assert!(app.start_migration("media", "immich"));
            if name.contains("plan") {
                app.preview_migration_demo();
            }
        }
        if name.contains("updates") {
            app.go(super::Page::Containers);
            app.state.updates.open = true;
            app.call("inventory", serde_json::json!({}));
            app.process();
            app.scan_images(None);
        }
    } else if name.contains("api-login") {
        app.api.open = true;
    } else if name.contains("access") {
        app.form.user = "alex".into();
        app.form.choose_access = name.contains("methods");
        app.form.access = super::access::Mode::Su;
    }
    let mut atlas = Atlas::new();
    let size = vec2(width as f32, height as f32);
    let mut canvas = ColorImage::filled([width, height], Color32::WHITE);
    for frame in 0..5 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(frame as f64 / 4.0),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| app.draw(ctx));
        for (id, delta) in output.textures_delta.set {
            let ImageData::Color(image) = delta.image;
            if let Some([x, y]) = delta.pos {
                let whole = atlas.get_mut(&id).unwrap();
                for (line, row) in image.pixels.chunks_exact(image.width()).enumerate() {
                    let start = (y + line) * whole.width() + x;
                    whole.pixels[start..start + row.len()].copy_from_slice(row);
                }
            } else {
                atlas.insert(id, (*image).clone());
            }
        }
        if frame == 4 {
            assert_eq!(output.pixels_per_point, 1.);
            assert!(!output.shapes.is_empty());
            for item in ctx.tessellate(output.shapes, output.pixels_per_point) {
                let Primitive::Mesh(mesh) = item.primitive else {
                    panic!("Unexpected native callback in snapshot")
                };
                let texture = &atlas[&mesh.texture_id];
                for indices in mesh.indices.as_chunks::<3>().0 {
                    let vertices = std::array::from_fn(|i| mesh.vertices[indices[i] as usize]);
                    triangle(&mut canvas, texture, item.clip_rect, vertices);
                }
            }
        }
        for id in output.textures_delta.free {
            atlas.remove(&id);
        }
    }
    if demo {
        assert!(
            app.state.inv["containers"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        );
    }
    let rgb: Vec<_> = canvas
        .pixels
        .iter()
        .flat_map(|p| [p.r(), p.g(), p.b()])
        .collect();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("screenshots");
    fs::create_dir_all(&dir).unwrap();
    image::save_buffer(
        dir.join(name),
        &rgb,
        width as u32,
        height as u32,
        image::ColorType::Rgb8,
    )
    .unwrap();
}

#[test]
#[ignore = "Creates visual regression artifacts"]
fn snapshots() {
    capture("connexion.png", false, WIDTH, HEIGHT);
    capture("dashboard.png", true, WIDTH, HEIGHT);
    capture("android-login.png", false, 390, 844);
    capture("android-dashboard.png", true, 390, 844);
    capture("android-small.png", false, 320, 640);
    capture("android-updates.png", true, 390, 844);
    capture("android-access.png", false, 390, 844);
    capture("android-access-methods.png", false, 390, 844);
    capture("desktop-updates.png", true, WIDTH, HEIGHT);
}

#[test]
#[ignore = "Creates visual regression artifacts"]
fn compose_snapshots() {
    capture("android-compose.png", true, 390, 844);
    capture("android-compose-small.png", true, 320, 640);
    capture("desktop-compose.png", true, WIDTH, HEIGHT);
}

/// Exercise the actual egui hit targets, including the overlay on top of the table.
#[test]
fn desktop_navigation() {
    use super::Page;
    use eframe::egui::{Event, Modifiers, PointerButton};
    let ctx = Context::default();
    let mut app = Pilot::new(&ctx);
    let mut time = 0.;
    let mut frame = |app: &mut Pilot, events| {
        time += 0.05;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(WIDTH as f32, HEIGHT as f32),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.draw(ctx));
    };
    let mut click = |app: &mut Pilot, x, y| {
        let pos = pos2(x, y);
        frame(app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::default(),
                }],
            );
        }
        for _ in 0..4 {
            frame(app, vec![]);
        }
    };
    click(&mut app, 568., 520.);
    assert!(app.form.by_key);
    click(&mut app, 367., 520.);
    assert!(!app.form.by_key);
    click(&mut app, 465., 706.);
    assert!(app.demo());
    assert_eq!(super::arr(&app.state.inv["containers"]).len(), 12);
    click(&mut app, 392., 744.);
    assert_eq!(app.state.drawer.as_ref().unwrap().tab, 0);
    click(&mut app, 400., 450.);
    assert!(app.state.drawer.is_none());
    click(&mut app, 1258., 744.);
    assert_eq!(app.state.drawer.as_ref().unwrap().tab, 1);
    assert!(!app.state.errors.contains_key("logs"));
    click(&mut app, 400., 450.);
    assert!(app.state.drawer.is_none());
    click(&mut app, 1322., 744.);
    assert_eq!(app.state.confirm.as_ref().unwrap().op, "action");
    click(&mut app, 300., 100.);
    assert!(app.state.confirm.is_none());
    assert_eq!(app.state.inv["containers"][0]["state"], "running");
    click(&mut app, 1320., 640.);
    assert!(app.state.page == Page::Containers);
    for (y, page) in [
        (429., Page::Performance),
        (478., Page::Storage),
        (527., Page::Settings),
        (329., Page::Projects),
    ] {
        click(&mut app, 100., y);
        assert!(app.state.page == page);
    }
    assert!(app.state.errors.is_empty(), "{:?}", app.state.errors);
    click(&mut app, 1300., 44.);
    assert!(app.state.editor.is_some());
}

#[test]
#[ignore = "Creates migration previews"]
fn migration_snapshots() {
    capture("android-migration.png", true, 390, 844);
    capture("android-migration-plan.png", true, 390, 844);
    capture("android-migration-small.png", true, 320, 640);
    capture("desktop-migration-plan.png", true, WIDTH, HEIGHT);
}

#[test]
#[ignore = "Creates API login previews"]
fn api_login_snapshots() {
    capture("api-login-mobile.png", false, 390, 844);
    capture("api-login-desktop.png", false, WIDTH, HEIGHT);
}
