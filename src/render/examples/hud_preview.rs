// Config: CPU-only preview of the actual HUD/tracer draw functions. No game/media access.
#[allow(dead_code)]
#[path = "preview.rs"]
mod raster;
use std::time::Instant;
use yandere_core::math::Vec3;
use yandere_render::{font, hud, music::Track, tracers, DrawList};

fn main() {
    let mut dl = DrawList::new();
    let (width, height) = (1100, 640);
    dl.begin(width as f32, height as f32);
    let accent = [224, 104, 154, 255];
    dl.text_brand(48.0, 28.0, "yandere", accent, 1.5);
    dl.text(
        166.0,
        37.0,
        "HUD / menu collection",
        [140, 140, 140, 255],
        0.9,
    );
    dl.line(48.0, 65.0, 1052.0, 65.0, 1.0, [25, 25, 25, 255]);
    let playing = Track {
        title: "After Dark".into(),
        artist: "Mr.Kitty".into(),
        playing: true,
        position: 64.0,
        duration: 257.0,
        sampled: Instant::now(),
        art: None,
        revision: 1,
    };
    hud::draw_music(&mut dl, 48.0, 96.0, Some(&playing), accent, None);
    let rows = [
        hud::BindRow {
            name: "bhop",
            key: "Space".into(),
            mode: "hold",
            active: true,
        },
        hud::BindRow {
            name: "edgejump",
            key: "MB4".into(),
            mode: "hold",
            active: false,
        },
        hud::BindRow {
            name: "jumpbug",
            key: "C".into(),
            mode: "toggle",
            active: true,
        },
    ];
    hud::draw_binds(&mut dl, 430.0, 96.0, &rows, accent);
    dl.text(48.0, 276.0, "PAUSED / long title", [77, 77, 77, 255], 0.7);
    let paused = Track {
        title: "The song that stays with you after midnight".into(),
        playing: false,
        ..playing
    };
    hud::draw_music(&mut dl, 48.0, 298.0, Some(&paused), accent, None);
    dl.text(430.0, 276.0, "NO SESSION", [77, 77, 77, 255], 0.7);
    hud::draw_music(&mut dl, 430.0, 298.0, None, accent, None);
    dl.text(48.0, 485.0, "YANDERE / bullet tracer", accent, 0.85);
    let matrix = [
        0.002, 0.0, 0.0, 0.0, 0.0, 0.002, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let mut budget = tracers::HEARTS_PER_FRAME;
    tracers::draw_trace(
        &mut dl,
        &matrix,
        (width as f32, height as f32),
        Vec3::new(-430.0, -390.0, 0.0),
        Vec3::new(430.0, -330.0, 0.0),
        1,
        accent,
        1.5,
        &mut budget,
    );
    let (atlas, aw, ah) = font::atlas_rgba();
    let pixels = raster::rasterize(dl.vertices(), atlas, aw, ah, width, height, [8, 8, 8, 255]);
    let output = "previews/hud-yandere.png";
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    raster::save_png(
        root.join(output).to_str().unwrap(),
        width as u32,
        height as u32,
        &pixels,
    );
    println!("Saved {output}");
    let state = yandere_core::state::GameState::new();
    let mut menu = yandere_render::menu::Menu::new();
    {
        let mut settings = state.settings_mut();
        settings.visual.viewmodel.custom_scope = true;
        settings.visual.viewmodel.custom_scope_mode = 1;
    }
    yandere_render::menu::publish_extensions(yandere_render::menu::ExtensionStatus {
        directory: "%LOCALAPPDATA%/yandere/lua/scripts".into(),
        message: "Offline preview; runtime not started".into(),
        ..Default::default()
    });
    for (tab, subtab, path) in [
        (7, 0, "previews/extensions-scripts.png"),
        (7, 1, "previews/extensions-api.png"),
        (5, 0, "previews/misc-movement.png"),
        (5, 1, "previews/misc-recorder.png"),
        (5, 2, "previews/misc-interface.png"),
        (3, 3, "previews/visuals-removals.png"),
    ] {
        dl.begin(1280.0, 720.0);
        menu.render_preview_frame(&mut dl, &state, 1280.0, 720.0, tab, subtab);
        let pixels = raster::rasterize(dl.vertices(), atlas, aw, ah, 1280, 720, [8, 8, 8, 255]);
        raster::save_png(root.join(path).to_str().unwrap(), 1280, 720, &pixels);
        println!("Saved {path}");
    }
}

#[test]
fn renders_actual_hud_and_yandere_tracer_for_review() {
    main();
}
