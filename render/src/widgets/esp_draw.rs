// Shared ESP renderer used by both the live world overlay and the menu preview.
// Pure DrawList work — no game reads happen here.
use crate::draw::DrawList;
use crate::pixel_font;
use yandere_config::settings::{esp_bits, has_flag, EspPlayerSettings, Rgba};
use yandere_core::bone::{ids, SKELETON_PAIRS};
use yandere_core::math::Vec2;

const FLAG_LINE: f32 = pixel_font::HEIGHT + 3.0;
const HEALTH_BAR_WIDTH: f32 = 3.0;
const HEALTH_BAR_GAP: f32 = 5.0;
const AMMO_BAR_HEIGHT: f32 = 2.5;
const AMMO_OFFSET: f32 = 3.0;
const NAME_SCALE: f32 = 0.85;

const OUTLINE_DARK: Rgba = [6, 8, 12, 220];
const OUTLINE_INNER: Rgba = [6, 8, 12, 150];
const TRACK_DARK: Rgba = [14, 16, 22, 180];
const SKEL_SHADOW: Rgba = [6, 8, 12, 165];
const TEXT_SHADOW: Rgba = [4, 6, 10, 215];
const BAR_HIGHLIGHT: Rgba = [255, 255, 255, 130];

const FLAG_COLOR_MONEY: Rgba = [135, 235, 165, 240];
const FLAG_COLOR_ARMOR: Rgba = [150, 208, 255, 240];
const FLAG_COLOR_SCOPED: Rgba = [255, 205, 95, 245];
const FLAG_COLOR_BOMB: Rgba = [255, 95, 110, 250];

/// Highest bone index the skeleton pairs touch (spine_3 lives at 23).
pub const BONE_SLOTS: usize = 24;

/// One ESP target reduced to screen space. Bones are indexed by the CS2 bone id
/// (`yandere_core::bone::ids`); `None` means the point was not available.
pub struct EspTargetView<'a> {
    pub box_min: Vec2,
    pub box_max: Vec2,
    pub bones: [Option<Vec2>; BONE_SLOTS],
    pub name: Option<&'a str>,
    pub health: i32,
    pub animated_health: f32,
    pub armor: i32,
    pub money: i32,
    pub helmet: bool,
    pub scoped: bool,
    pub has_c4: bool,
    pub weapon: Option<&'a str>,
    pub weapon_definition: i16,
    pub clip: i32,
    pub max_clip: i32,
    pub distance: f32,
}

#[inline]
fn lerp_color(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
        (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t) as u8,
    ]
}

#[inline]
fn with_alpha(c: Rgba, a: u8) -> Rgba {
    [c[0], c[1], c[2], a]
}

/// Crisp outlined label using the main UI font.
fn draw_outlined_text(dl: &mut DrawList, x: f32, y: f32, text: &str, color: Rgba, scale: f32) {
    let shadow = with_alpha(
        TEXT_SHADOW,
        ((color[3] as u16 * TEXT_SHADOW[3] as u16) / 255) as u8,
    );
    dl.text(x - 1.0, y, text, shadow, scale);
    dl.text(x + 1.0, y, text, shadow, scale);
    dl.text(x, y - 1.0, text, shadow, scale);
    dl.text(x, y + 1.0, text, shadow, scale);
    dl.text(x, y, text, color, scale);
}

/// Full or corner bounding box with subtle vertical vignette and 4-sided crisp outlines.
fn draw_box(dl: &mut DrawList, cfg: &EspPlayerSettings, box_min: Vec2, box_max: Vec2) {
    if !cfg.r#box {
        return;
    }
    let x1 = box_min.x.floor();
    let y1 = box_min.y.floor();
    let x2 = box_max.x.floor();
    let y2 = box_max.y.floor();
    let w = (x2 - x1).max(1.0);
    let h = (y2 - y1).max(1.0);
    let color = cfg.box_color;
    let alpha_scale = color[3] as f32 / 255.0;

    // Subtle translucent vertical vignette inside the box so the target pops cleanly.
    let fill_top = with_alpha(color, (16.0 * alpha_scale) as u8);
    let fill_bot = [6, 8, 12, (36.0 * alpha_scale) as u8];
    dl.rect_multicolor(x1, y1, w, h, fill_top, fill_top, fill_bot, fill_bot);

    let outer = with_alpha(OUTLINE_DARK, (OUTLINE_DARK[3] as f32 * alpha_scale) as u8);
    let inner = with_alpha(OUTLINE_INNER, (OUTLINE_INNER[3] as f32 * alpha_scale) as u8);
    let fraction = cfg.corner_length.clamp(0.005, 0.5);

    if fraction >= 0.5 {
        dl.outline(x1 - 1.0, y1 - 1.0, w + 2.0, h + 2.0, 1.0, outer);
        if w > 3.0 && h > 3.0 {
            dl.outline(x1 + 1.0, y1 + 1.0, w - 2.0, h - 2.0, 1.0, inner);
        }
        dl.outline(x1, y1, w, h, 1.0, color);
        return;
    }

    let len = (w.min(h) * fraction).max(3.0);
    let corners = [
        (x1, y1, 1.0f32, 1.0f32),
        (x2, y1, -1.0f32, 1.0f32),
        (x1, y2, 1.0f32, -1.0f32),
        (x2, y2, -1.0f32, -1.0f32),
    ];

    // Pass 1: crisp 3px dark casing around every horizontal and vertical corner leg.
    for (cx, cy, sx, sy) in corners {
        let hx = if sx > 0.0 { cx - 1.0 } else { cx - len - 1.0 };
        dl.rect(hx, cy - 1.0, len + 2.0, 3.0, outer);
        let vy = if sy > 0.0 { cy - 1.0 } else { cy - len - 1.0 };
        dl.rect(cx - 1.0, vy, 3.0, len + 2.0, outer);
    }
    // Pass 2: razor-sharp 1px colored corner legs.
    for (cx, cy, sx, sy) in corners {
        let hx = if sx > 0.0 { cx } else { cx - len };
        dl.rect(hx, cy, len + 1.0, 1.0, color);
        let vy = if sy > 0.0 { cy } else { cy - len };
        dl.rect(cx, vy, 1.0, len + 1.0, color);
    }
}

fn draw_health_bar(
    dl: &mut DrawList,
    cfg: &EspPlayerSettings,
    health: i32,
    animated_health: f32,
    box_min: Vec2,
    box_max: Vec2,
) {
    if !cfg.health_bar || health <= 0 || animated_health <= 0.0 {
        return;
    }
    let fraction = (animated_health / 100.0).clamp(0.0, 1.0);
    let x1 = box_min.x.floor();
    let y1 = box_min.y.floor();
    let y2 = box_max.y.floor();
    let box_h = (y2 - y1).max(1.0);
    let fill_h = (box_h * fraction).clamp(1.0, box_h);
    let bar_x = x1 - HEALTH_BAR_GAP - 1.0;
    let bar_y = (y2 - fill_h).floor();

    let show_bar = has_flag(cfg.health_type, esp_bits::BAR);
    let show_gradient = has_flag(cfg.health_type, esp_bits::GRADIENT);
    let show_text = has_flag(cfg.health_type, esp_bits::TEXT);

    let draw_value = |dl: &mut DrawList, anchor_x: f32, anchor_y: f32| {
        let text = format!("{health}");
        let text_w = pixel_font::text_width(&text);
        let tx = (anchor_x - text_w - 2.0).floor();
        let ty = anchor_y
            .clamp(y1, (y2 - pixel_font::HEIGHT).max(y1))
            .floor();
        pixel_font::draw(dl, tx, ty, [242, 245, 250, 245], &text);
    };

    if show_bar {
        // Outer dark border + recessed empty track.
        dl.rect(
            bar_x - 1.0,
            y1 - 1.0,
            HEALTH_BAR_WIDTH + 2.0,
            box_h + 2.0,
            OUTLINE_DARK,
        );
        dl.rect(bar_x, y1, HEALTH_BAR_WIDTH, box_h, TRACK_DARK);

        let top_col = lerp_color(cfg.health_low_color, cfg.health_high_color, fraction);
        if show_gradient {
            dl.rect_multicolor(
                bar_x,
                bar_y,
                HEALTH_BAR_WIDTH,
                (y2 - bar_y).max(1.0),
                top_col,
                top_col,
                cfg.health_low_color,
                cfg.health_low_color,
            );
        } else {
            dl.rect(
                bar_x,
                bar_y,
                HEALTH_BAR_WIDTH,
                (y2 - bar_y).max(1.0),
                top_col,
            );
        }
        // Subtle 1px specular cap on top of the active fill.
        dl.rect(bar_x, bar_y, HEALTH_BAR_WIDTH, 1.0, BAR_HIGHLIGHT);

        if show_text && health < 100 {
            draw_value(dl, bar_x, bar_y - 1.0);
        }
    } else if show_text && health < 100 {
        draw_value(dl, x1 - 3.0, y1);
    }
}

fn draw_skeleton(
    dl: &mut DrawList,
    cfg: &EspPlayerSettings,
    bones: &[Option<Vec2>; BONE_SLOTS],
    box_min: Vec2,
    box_max: Vec2,
) {
    if !cfg.skeleton {
        return;
    }
    let box_h = (box_max.y - box_min.y).max(1.0);
    let max_segment_sq = (box_h * 0.48).powi(2);
    let min_x = box_min.x - box_h * 0.35;
    let max_x = box_max.x + box_h * 0.35;
    let min_y = box_min.y - box_h * 0.08;
    let max_y = box_max.y + box_h * 0.08;

    let in_bounds = |p: Vec2| p.x >= min_x && p.x <= max_x && p.y >= min_y && p.y <= max_y;

    let mut segments = [(Vec2::default(), Vec2::default()); 18];
    let mut count = 0usize;
    for (index_a, index_b) in SKELETON_PAIRS {
        let (Some(a), Some(b)) = (bones[index_a], bones[index_b]) else {
            continue;
        };
        if !in_bounds(a) || !in_bounds(b) {
            continue;
        }
        let dx = a.x - b.x;
        let dy = a.y - b.y;
        if dx * dx + dy * dy > max_segment_sq {
            continue;
        }
        if count < segments.len() {
            segments[count] = (a, b);
            count += 1;
        }
    }
    if count == 0 {
        return;
    }

    let alpha_scale = cfg.skeleton_color[3] as f32 / 255.0;
    let shadow = with_alpha(SKEL_SHADOW, (SKEL_SHADOW[3] as f32 * alpha_scale) as u8);

    // Pass 1: soft dark casing for crisp readability on bright maps.
    for &(a, b) in &segments[..count] {
        dl.line(a.x, a.y, b.x, b.y, 2.6, shadow);
    }
    // Pass 2: clean core bone lines.
    for &(a, b) in &segments[..count] {
        dl.line(a.x, a.y, b.x, b.y, 1.2, cfg.skeleton_color);
    }
    // Subtle outlined head marker for instant head-level alignment.
    if let Some(head) = bones[ids::HEAD] {
        if in_bounds(head) {
            dl.circle_filled(head.x, head.y, 2.5, shadow);
            dl.circle_filled(head.x, head.y, 1.4, cfg.skeleton_color);
        }
    }
}

fn draw_name(
    dl: &mut DrawList,
    cfg: &EspPlayerSettings,
    name: Option<&str>,
    box_min: Vec2,
    box_max: Vec2,
) {
    if !cfg.name {
        return;
    }
    let Some(raw) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let box_w = (box_max.x - box_min.x).max(1.0);
    let label = dl.truncate(raw, (box_w + 80.0).max(96.0), NAME_SCALE);
    if label.is_empty() {
        return;
    }
    let text_w = dl.text_width(&label, NAME_SCALE);
    let text_h = dl.text_height(NAME_SCALE);
    let x = (box_min.x + (box_w - text_w) * 0.5).floor();
    let y = (box_min.y - text_h - 4.0).floor();
    draw_outlined_text(dl, x, y, &label, cfg.name_color, NAME_SCALE);
}

fn draw_flags(
    dl: &mut DrawList,
    cfg: &EspPlayerSettings,
    target: &EspTargetView,
    box_min: Vec2,
    box_max: Vec2,
) {
    if !cfg.flags {
        return;
    }
    let x = (box_max.x + 4.0).floor();
    let mut y = box_min.y.floor();
    let mut line = |text: &str, color: Rgba| {
        pixel_font::draw(dl, x, y, color, text);
        y += FLAG_LINE;
    };
    if has_flag(cfg.flags_type, esp_bits::FLAG_DISTANCE) {
        line(&format!("{:.0}M", target.distance), cfg.flags_color);
    }
    if has_flag(cfg.flags_type, esp_bits::FLAG_CASH) && target.money > 0 {
        line(&format!("${}", target.money), FLAG_COLOR_MONEY);
    }
    if has_flag(cfg.flags_type, esp_bits::FLAG_ARMOR) && target.armor > 0 {
        line(if target.helmet { "HK" } else { "K" }, FLAG_COLOR_ARMOR);
    }
    if has_flag(cfg.flags_type, esp_bits::FLAG_SCOPED) && target.scoped {
        line("SCOPED", FLAG_COLOR_SCOPED);
    }
    if has_flag(cfg.flags_type, esp_bits::FLAG_BOMB) && target.has_c4 {
        line("C4", FLAG_COLOR_BOMB);
    }
}

fn draw_ammo(
    dl: &mut DrawList,
    cfg: &EspPlayerSettings,
    target: &EspTargetView,
    box_min: Vec2,
    box_max: Vec2,
    offset_y: f32,
) -> f32 {
    if !cfg.ammo || target.clip < 0 || target.max_clip <= 0 {
        return 0.0;
    }
    let fraction = (target.clip as f32 / target.max_clip as f32).clamp(0.0, 1.0);
    let x1 = box_min.x.floor();
    let box_w = (box_max.x.floor() - x1).max(1.0);
    let fill_w = (box_w * fraction).max(0.0);
    let bar_y = (box_max.y + offset_y).floor();
    let mut total_height = 0.0;

    if has_flag(cfg.ammo_type, esp_bits::BAR) {
        dl.rect(
            x1 - 1.0,
            bar_y - 1.0,
            box_w + 2.0,
            AMMO_BAR_HEIGHT + 2.0,
            OUTLINE_DARK,
        );
        dl.rect(x1, bar_y, box_w, AMMO_BAR_HEIGHT, TRACK_DARK);
        if fill_w > 0.5 {
            let right_col = lerp_color(cfg.ammo_low_color, cfg.ammo_high_color, fraction);
            if has_flag(cfg.ammo_type, esp_bits::GRADIENT) {
                dl.rect_multicolor(
                    x1,
                    bar_y,
                    fill_w,
                    AMMO_BAR_HEIGHT,
                    cfg.ammo_low_color,
                    right_col,
                    right_col,
                    cfg.ammo_low_color,
                );
            } else {
                dl.rect(x1, bar_y, fill_w, AMMO_BAR_HEIGHT, right_col);
            }
            dl.rect(
                (x1 + fill_w - 1.0).max(x1),
                bar_y,
                1.0,
                AMMO_BAR_HEIGHT,
                BAR_HIGHLIGHT,
            );
        }
        total_height += AMMO_BAR_HEIGHT + 3.0;
    }
    if has_flag(cfg.ammo_type, esp_bits::TEXT) {
        let text = format!("{}/{}", target.clip, target.max_clip);
        let text_w = pixel_font::text_width(&text);
        let x = (x1 + (box_w - text_w) * 0.5).floor();
        let y = (bar_y + total_height).floor();
        pixel_font::draw(dl, x, y, [230, 235, 245, 235], &text);
        total_height += pixel_font::HEIGHT + 2.0;
    }
    total_height
}

fn draw_weapon(
    dl: &mut DrawList,
    cfg: &EspPlayerSettings,
    target: &EspTargetView,
    box_min: Vec2,
    box_max: Vec2,
    offset_y: f32,
) -> f32 {
    if !cfg.weapon {
        return 0.0;
    }
    let Some(name) = target.weapon else {
        return 0.0;
    };
    let icon = has_flag(cfg.weapon_type, esp_bits::WEAPON_ICON) && target.weapon_definition > 0;
    let text_enabled = has_flag(cfg.weapon_type, esp_bits::WEAPON_TEXT) || !icon;
    let center_x = (box_min.x + box_max.x) * 0.5;
    let mut height = 0.0;
    if icon {
        dl.inventory_icon(
            target.weapon_definition,
            0,
            (
                (center_x - 20.0).floor(),
                (box_max.y + offset_y).floor(),
                40.0,
                16.0,
            ),
        );
        height = 18.0;
    }
    if !text_enabled {
        return height;
    }
    let text = name.to_ascii_uppercase();
    let text_w = pixel_font::text_width(&text);
    let x = (center_x - text_w * 0.5).floor();
    let y = (box_max.y + offset_y + height).floor();
    pixel_font::draw(dl, x, y, cfg.weapon_color, &text);
    height + pixel_font::HEIGHT
}

/// Draws every enabled ESP element for one target. Shared by the world overlay
/// and the menu preview.
pub fn draw_target(dl: &mut DrawList, cfg: &EspPlayerSettings, target: &EspTargetView) {
    if !cfg.enabled {
        return;
    }
    let (box_min, box_max) = (target.box_min, target.box_max);
    if box_max.x <= box_min.x || box_max.y <= box_min.y {
        return;
    }
    // Draw skeleton behind box borders and typography so text/bars stay unobstructed.
    draw_skeleton(dl, cfg, &target.bones, box_min, box_max);
    draw_box(dl, cfg, box_min, box_max);
    draw_health_bar(
        dl,
        cfg,
        target.health,
        target.animated_health,
        box_min,
        box_max,
    );
    draw_name(dl, cfg, target.name, box_min, box_max);
    draw_flags(dl, cfg, target, box_min, box_max);
    let mut offset_y = AMMO_OFFSET;
    let ammo_height = draw_ammo(dl, cfg, target, box_min, box_max, offset_y);
    if ammo_height > 0.0 {
        offset_y += ammo_height + 1.0;
    }
    draw_weapon(dl, cfg, target, box_min, box_max, offset_y);
}

#[cfg(test)]
mod tests {
    use super::{draw_target, lerp_color, EspTargetView, BONE_SLOTS};
    use yandere_config::settings::EspPlayerSettings;
    use yandere_core::math::Vec2;

    #[test]
    fn colours_interpolate_both_ends() {
        let a = [255, 102, 170, 255];
        let b = [255, 255, 255, 255];
        assert_eq!(lerp_color(a, b, 0.0), a);
        assert_eq!(lerp_color(a, b, 1.0), b);
        assert_eq!(lerp_color(a, b, 0.5), [255, 178, 212, 255]);
    }

    #[test]
    fn target_draws_with_expected_geometry() {
        let mut dl = crate::draw::DrawList::new();
        dl.begin(400.0, 300.0);
        let mut cfg = EspPlayerSettings::default();
        cfg.enabled = true;
        cfg.r#box = true;
        cfg.health_bar = true;
        cfg.ammo = true;
        cfg.weapon = true;
        let target = EspTargetView {
            box_min: Vec2::new(100.0, 50.0),
            box_max: Vec2::new(160.0, 170.0),
            bones: [None; BONE_SLOTS],
            name: Some("player"),
            health: 84,
            animated_health: 84.0,
            armor: 100,
            money: 800,
            helmet: true,
            scoped: false,
            has_c4: false,
            weapon_definition: 7,
            weapon: Some("AK-47"),
            clip: 30,
            max_clip: 90,
            distance: 12.0,
        };
        draw_target(&mut dl, &cfg, &target);
        assert!(!dl.vertices().is_empty());
    }
}
