// Config: layout-only PNG from the same DrawList as the loader; no process access.
#[allow(dead_code, unused_attributes)]
#[path = "../src/bin/yandere_gui.rs"]
mod gui;
#[allow(dead_code)]
#[path = "../../src/render/examples/preview.rs"]
mod raster;
fn main() {
    let mut draw = yandere_render::DrawList::new();
    gui::draw_frame(&mut draw, 520.0, 410.0);
    let (atlas, width, height) = yandere_render::font::atlas_rgba();
    let pixels = raster::rasterize(
        draw.vertices(),
        atlas,
        width,
        height,
        520,
        410,
        [8, 8, 8, 255],
    );
    let path = std::env::args()
        .nth(1)
        .unwrap_or("previews/loader.png".into());
    raster::save_png(&path, 520, 410, &pixels);
    println!("Saved {path}");
}
