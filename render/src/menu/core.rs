#![allow(dead_code)]
// Config block: 1:1 визуальный порт C++ меню (core, ragebot, legitbot, player+ESP preview, world, skins, misc, config).
use super::config_io::{
    Completion as ConfigCompletion, Request as ConfigRequest, Task as ConfigTask,
};
use crate::draw::{Color, DrawList};
use crate::preview::EspPreviewState;
use crate::ui::{Style, Ui, POPUP_W};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use yandere_config::constants::DEFAULT_PROFILE;
use yandere_config::settings::{
    has_flag, AppliedSkin, EspPlayerSettings, MenuLayout, SkinSettings,
};
use yandere_config::skin_catalog::{self, ITEM_PAINTS};
use yandere_config::storage::Storage;
use yandere_config::ui_state::{
    ChamsCfg, ChamsLayer, ExtendedUiState, PlayerOverlayCfg, SkinItem, CATALOG_ITEMS,
};
use yandere_core::input::{CursorController, KeyCapture};
use yandere_core::math::Vec2;
use yandere_core::state::GameState;

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(time: *mut SystemTime);
}

fn local_clock() -> String {
    let mut time = SystemTime::default();
    unsafe { GetLocalTime(&mut time) };
    format!("{:02}:{:02}", time.hour, time.minute)
}
const GAP: f32 = 12.0;
const SUBTAB_BAR_H: f32 = 44.0;
const HEADER_H: f32 = 70.0;
/// Which bind popup is currently capturing a key.
static BIND_CAPTURE: Mutex<Option<&'static str>> = Mutex::new(None);
/// Shared edge detector for the active key capture.
static BIND_KEYCAP: Mutex<KeyCapture> = Mutex::new(KeyCapture::new());

/// Human-readable name for a Win32 virtual key code.
fn key_label(vk: u16) -> String {
    match vk {
        0 => "None".to_owned(),
        0x01 => "Mouse1".to_owned(),
        0x02 => "Mouse2".to_owned(),
        0x04 => "Mouse3".to_owned(),
        0x05 => "Mouse4".to_owned(),
        0x06 => "Mouse5".to_owned(),
        0x08 => "Backspace".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x10 => "Shift".to_owned(),
        0x11 => "Ctrl".to_owned(),
        0x12 => "Alt".to_owned(),
        0x14 => "Caps".to_owned(),
        0x1B => "Esc".to_owned(),
        0x20 => "Space".to_owned(),
        0x21 => "PgUp".to_owned(),
        0x22 => "PgDn".to_owned(),
        0x23 => "End".to_owned(),
        0x24 => "Home".to_owned(),
        0x25 => "Left".to_owned(),
        0x26 => "Up".to_owned(),
        0x27 => "Right".to_owned(),
        0x28 => "Down".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        v @ 0x30..=0x39 => char::from(v as u8).to_string(),
        v @ 0x41..=0x5A => char::from(v as u8).to_string(),
        v @ 0x60..=0x69 => format!("Num{}", v - 0x60),
        v @ 0x70..=0x87 => format!("F{}", v - 0x6F),
        v => format!("VK_{v:02X}"),
    }
}

/// Key + mode editor with a "press a key" capture chip (inline capture chip).
fn movement_binding(
    ui: &mut Ui,
    dl: &mut DrawList,
    id: &'static str,
    bind: &mut yandere_config::settings::MovementBind,
    s: &Style,
) {
    let capturing = *BIND_CAPTURE.lock().unwrap() == Some(id);
    let shown = if capturing {
        "...".to_owned()
    } else {
        key_label(bind.key)
    };
    if ui.button(dl, &format!("{shown}##{id}"), 96.0, 24.0, s) {
        let mut active = BIND_CAPTURE.lock().unwrap();
        if capturing {
            *active = None;
        } else {
            BIND_KEYCAP.lock().unwrap().reset();
            *active = Some(id);
        }
    }
    if capturing {
        if let Some(vk) = BIND_KEYCAP.lock().unwrap().poll() {
            match vk {
                0x1B => {}                   // Escape cancels.
                0x08 | 0x2E => bind.key = 0, // Backspace/Delete clears.
                vk => bind.key = vk,
            }
            *BIND_CAPTURE.lock().unwrap() = None;
        }
    }
    ui.combo(
        dl,
        &format!("mode##{id}"),
        &mut bind.mode,
        &["Always", "Hold", "Toggle"],
        s,
    );
}
const DEFAULT_W: f32 = 1000.0;
const DEFAULT_H: f32 = 620.0;

/// Primary navigation follows user intent: combat, information, world,
/// inventory, movement, then persistence/UI settings.
const NEW_SIDEBAR_W: f32 = 184.0;
const PREVIEW_TAB: usize = 1;
const NEW_TABS: [&str; 5] = ["Combat", "Visuals", "Movement", "Inventory", "Settings"];

static MENU_OPEN: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
mod panel_tests {
    use super::*;

    #[test]
    fn delegated_players_and_config_pages_release_the_settings_lock() {
        let (completed, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let state = GameState::new();
            let style = Style::new(state.settings().menu.accent);
            for (tab, subtab, child) in [
                (0, 0, 0),
                (0, 1, 0),
                (0, 2, 0),
                (1, 0, 0),
                (1, 1, 0),
                (1, 2, 0),
                (1, 2, 1),
                (1, 2, 2),
                (1, 3, 0),
                (1, 4, 0),
                (1, 4, 1),
                (1, 4, 2),
                (2, 0, 0),
                (2, 1, 0),
                (4, 0, 0),
                (4, 1, 0),
            ] {
                let mut menu = Menu::new();
                menu.tab = tab;
                menu.subtab = subtab;
                menu.world_page = child;
                menu.camera_page = child;
                menu.need_refresh = false;
                menu.ui.test_pointer(-1000.0, -1000.0, false, 0.0);
                let mut list = DrawList::new();
                list.begin(1280.0, 720.0);
                menu.draw_content_v2(&mut list, &state, 0.0, 0.0, 900.0, 600.0, &style);
                assert!(state.try_settings().is_some());
            }
            completed.send(()).unwrap();
        });
        receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("a delegated page retained its parent's settings lock");
        worker.join().unwrap();
    }

    #[test]
    fn saved_inspect_selection_does_not_open_without_a_card_click() {
        let state = GameState::new();
        state.settings_mut().ui.skins_browsing = Some(7);
        let mut menu = Menu::new();
        menu.load_ui_settings(&state);
        assert!(menu.ext.skins_browsing.is_none());
        menu.ext.skins_browsing = Some(9);
        menu.load_ui_settings(&state);
        assert_eq!(menu.ext.skins_browsing, Some(9));
        menu.toggle();
        menu.load_ui_settings(&state);
        assert!(menu.ext.skins_browsing.is_none());
    }

    #[test]
    fn both_navigation_layouts_reach_combat() {
        let state = GameState::new();
        let mut menu = Menu::new();
        let mut list = DrawList::new();
        let style = Style::new(state.settings().menu.accent);
        list.begin(1280.0, 720.0);
        menu.tab = 4;
        menu.ui.test_pointer(50.0, HEADER_H + 14.0, true, 0.0);
        menu.draw_top_navigation(&mut list, 0.0, 0.0, 1000.0, &style);
        assert_eq!(menu.tab, 0);
        menu.tab = 4;
        menu.ui.test_pointer(50.0, HEADER_H + 18.0 + 8.0, true, 0.0);
        menu.draw_sidebar_v2(&mut list, 0.0, 0.0, 620.0, &style);
        assert_eq!(menu.tab, 0);
        assert_eq!(NEW_TABS.len(), 5);
        assert_eq!(
            NEW_TABS,
            ["Combat", "Visuals", "Movement", "Inventory", "Settings"]
        );
        assert_eq!(SUBTABS[0], &["rage", "legit", "anti-aim"]);
        assert_eq!(SUBTABS[1][0], "enemies");
        assert_eq!(SUBTABS[1][2], "world");
        assert_eq!(
            SUBTABS[1],
            &["enemies", "teammates", "world", "effects", "camera"]
        );
        assert_eq!(SUBTABS[2], &["assists & binds", "recorder"]);
        assert_eq!(SUBTABS[4], &["interface", "configs"]);
    }

    #[test]
    fn world_navigation_selects_weather_without_leaving_world() {
        let state = GameState::new();
        let style = Style::new(state.settings().menu.accent);
        let mut menu = Menu::new();
        menu.tab = PREVIEW_TAB;
        menu.subtab = 2;
        let mut list = DrawList::new();
        let weather_x = 20.0
            + list.text_width("World /", 0.85)
            + 16.0
            + (list.text_width(WORLD_PAGES[0], 0.9) + 24.0).max(76.0)
            + 6.0;
        list.begin(1280.0, 720.0);
        menu.ui.test_pointer(weather_x + 10.0, 28.0, true, 0.0);
        category_navigation(
            &mut menu.ui,
            &mut list,
            "World /",
            &mut menu.world_page,
            &WORLD_PAGES,
            (20.0, 20.0, 900.0),
            &style,
        );
        assert_eq!(menu.subtab, 2);
        assert_eq!(menu.world_page, 1);
    }

    #[test]
    fn world_and_camera_cannot_commit_hidden_player_controls() {
        let state = GameState::new();
        let mut menu = Menu::new();
        menu.tab = PREVIEW_TAB;
        menu.load_ui_settings(&state);
        menu.ext.overlays[0].box_on = false;
        state.settings_mut().esp.r#box = true;
        for subtab in [2, 3, 4] {
            menu.subtab = subtab;
            menu.commit_ui_settings(&state);
            assert!(state.settings().esp.r#box);
        }
    }

    #[test]
    fn inactive_ui_mirror_cannot_revert_direct_controls() {
        let state = GameState::new();
        let mut menu = Menu::new();
        menu.tab = 4;
        menu.load_ui_settings(&state);
        {
            let mut settings = state.settings_mut();
            settings.misc.movement.jumpbug = true;
            settings.misc.reveal_radar = true;
            settings.visual.ambience.gamma = true;
        }
        for _ in 0..3 {
            menu.commit_ui_settings(&state);
            menu.load_ui_settings(&state);
        }
        let settings = state.settings();
        assert!(settings.misc.movement.jumpbug);
        assert!(settings.misc.reveal_radar);
        assert!(settings.visual.ambience.gamma);
    }
}

pub fn is_menu_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed)
}
const PAGE_TITLES: [&str; 5] = NEW_TABS;

fn random_pattern_seed() -> i32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15);
    let mut x = nanos ^ (nanos >> 17) ^ 0x517c_c1b7_2722_0a95;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    (x % 1000) as i32 + 1
}

fn is_pattern_finish(paint_kit_id: u32) -> bool {
    paint_kit_id != 0 && !yandere_resources::weapon_finishes::has_texture(paint_kit_id)
}

const WEAPON_GROUPS: [&str; 6] = [
    "Pistols",
    "SMGs",
    "Rifles",
    "Shotguns",
    "Snipers",
    "Machine guns",
];
const HITBOXES: [&str; 6] = ["head", "chest", "stomach", "arms", "legs", "feet"];
const LEGIT_HITBOXES: [&str; 5] = ["head", "chest", "stomach", "arms", "legs"];
const PITCH_ITEMS: [&str; 4] = ["Zero", "Down", "Up", "Custom"];
const AA_BIND_KEYS: &[u16] = &[0, 0x25, 0x27, 0x05, 0x06, 0x5a, 0x58, 0x43, 0x51, 0x45];
const AA_BIND_NAMES: &[&str] = &[
    "None",
    "Left arrow",
    "Right arrow",
    "Mouse4",
    "Mouse5",
    "Z",
    "X",
    "C",
    "Q",
    "E",
];
fn anti_aim_controls(
    ui: &mut Ui,
    dl: &mut DrawList,
    cfg: &mut yandere_config::settings::AntiAimSettings,
    s: &Style,
) {
    ui.heading(dl, "Anti-aim", s);
    ui.separator(dl, s);
    ui.checkbox(dl, "Enabled##aa", &mut cfg.enabled, s);
    ui.checkbox(dl, "Spin", &mut cfg.spin, s);
    if cfg.spin {
        ui.slider_f32(
            dl,
            "Spin speed",
            &mut cfg.spin_speed,
            -1440.0,
            1440.0,
            0,
            "deg/s",
            s,
        );
    }
    ui.checkbox(dl, "Hide shots exploit", &mut cfg.hide_shots, s);
    if cfg.hide_shots {
        ui.text(dl, "Separates indexed shot and AA pose", s.text_dim, 0.8);
    }
    let mut pitch = cfg.pitch.clamp(0, 3) as usize;
    if ui.combo(dl, "Pitch##aa", &mut pitch, &PITCH_ITEMS, s) {
        cfg.pitch = pitch as i32;
    }
    if cfg.pitch == 3 {
        ui.slider_f32(
            dl,
            "Custom pitch",
            &mut cfg.custom_pitch,
            -89.0,
            89.0,
            0,
            " deg",
            s,
        );
    }
    cfg.yaw_mode = cfg.yaw_mode.min(1);
    ui.combo(
        dl,
        "Yaw##aa",
        &mut cfg.yaw_mode,
        &["Backward", "At target"],
        s,
    );
    for (label, key) in [
        ("Left key (hold)", &mut cfg.left_key),
        ("Right key (hold)", &mut cfg.right_key),
    ] {
        let mut selected = AA_BIND_KEYS.iter().position(|v| v == key).unwrap_or(0);
        if ui.combo(dl, label, &mut selected, AA_BIND_NAMES, s) {
            *key = AA_BIND_KEYS[selected.min(AA_BIND_KEYS.len() - 1)];
        }
    }
    ui.slider_f32(
        dl,
        "Yaw offset##aa",
        &mut cfg.yaw_offset,
        -180.0,
        180.0,
        0,
        " deg",
        s,
    );
    ui.checkbox(dl, "Jitter##aa", &mut cfg.jitter, s);
    if cfg.jitter {
        cfg.jitter_style = cfg.jitter_style.min(3);
        ui.combo(
            dl,
            "Jitter style##aa",
            &mut cfg.jitter_style,
            &["Offset", "Center", "Random", "Four-way"],
            s,
        );
        ui.slider_f32(
            dl,
            "Jitter range##aa",
            &mut cfg.jitter_range,
            0.0,
            180.0,
            0,
            " deg",
            s,
        );
        ui.checkbox(
            dl,
            "Disable jitter in air##aa",
            &mut cfg.jitter_disable_air,
            s,
        );
    }
}
const BOX_STYLES: [&str; 2] = ["full", "cornered"];
const DISPLAY_TYPES: [&str; 3] = ["text", "icon", "text + icon"];
const FLAG_NAMES: [&str; 5] = ["distance", "money", "armor", "scoped", "bomb"];
const ITEM_GROUPS: [&str; 6] = ["pistols", "smgs", "rifles", "snipers", "heavy", "grenades"];
const WORLD_MATERIAL_TYPES: [&str; 2] = ["Plastic", "Metallic"];

const RARITY_COLORS: [Color; 8] = [[138, 138, 138, 255]; 8];

const SORT_MODES: [&str; 3] = ["Default", "Name", "Rarity"];

/// Case-insensitive ASCII substring test for menu filtering, allocation-free.
fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let hay = haystack.as_bytes();
    let ned = needle.as_bytes();
    if ned.len() > hay.len() {
        return false;
    }
    (0..=hay.len() - ned.len()).any(|i| hay[i..i + ned.len()].eq_ignore_ascii_case(ned))
}

/// Every catalog paint compatible with an item definition (empty when none).
fn paints_for(definition: i16) -> &'static [(i16, u32)] {
    let start = ITEM_PAINTS.partition_point(|&(def, _)| def < definition);
    let end = ITEM_PAINTS.partition_point(|&(def, _)| def <= definition);
    &ITEM_PAINTS[start..end]
}

/// True when the item name or any of its finish names contains the search text,
/// so a search for a finish name still surfaces the weapon that wears it.
fn item_matches_search(item: &SkinItem, search: &str) -> bool {
    if contains_ci(item.name, search) {
        return true;
    }
    paints_for(item.def_index).iter().any(|&(_, paint)| {
        skin_catalog::paint_kit(paint).is_some_and(|kit| contains_ci(kit.name, search))
    })
}

/// The equipped skin for an item, if one is applied in the typed settings.
fn applied_for(skins: &SkinSettings, definition: i16) -> Option<AppliedSkin> {
    if skins.knife.def_index == definition && skins.knife.paint_kit_id > 0 {
        return Some(skins.knife.clone());
    }
    if skins.gloves.def_index == definition && skins.gloves.paint_kit_id > 0 {
        return Some(skins.gloves.clone());
    }
    skins
        .applied
        .iter()
        .find(|entry| entry.def_index == definition)
        .cloned()
}

const SUBTABS: [&[&str]; 5] = [
    &["rage", "legit", "anti-aim"],
    &["enemies", "teammates", "world", "effects", "camera"],
    &["assists & binds", "recorder"],
    &["guns", "knives", "gloves", "agents"],
    &["interface", "configs"],
];

const WORLD_PAGES: [&str; 3] = ["Environment", "Weather", "Grenades"];
const CAMERA_PAGES: [&str; 3] = ["View & cosmetics", "Image & motion", "Removals & scope"];
const CATEGORY_BAR_HEIGHT: f32 = 38.0;
const CINEMATIC_CAMERA_SECONDS: f32 = 0.06;
const CINEMATIC_BLUR_STRENGTH: f32 = 0.72;
const CINEMATIC_SHUTTER_DEGREES: f32 = 180.0;
const CINEMATIC_BLUR_PIXELS: f32 = 24.0;

fn category_navigation(
    ui: &mut Ui,
    dl: &mut DrawList,
    title: &str,
    selected: &mut usize,
    pages: &[&str],
    bounds: (f32, f32, f32),
    s: &Style,
) {
    let (x, y, w) = bounds;
    *selected = (*selected).min(pages.len().saturating_sub(1));
    dl.text(x, y + 6.0, title, s.text_dim, 0.85);
    let mut bx = x + dl.text_width(title, 0.85) + 16.0;
    for (index, name) in pages.iter().enumerate() {
        let width = (dl.text_width(name, 0.9) + 24.0).max(76.0);
        if bx + width > x + w {
            break;
        }
        let hover = !ui.overlay_blocking() && ui.inside(bx, y, width, 26.0);
        if hover && ui.mouse_clicked() {
            if *selected != index {
                ui.reset_scroll();
            }
            *selected = index;
            ui.close_overlays();
        }
        let active = *selected == index;
        if active || hover {
            dl.rect_rounded(
                bx,
                y,
                width,
                26.0,
                4.0,
                if active { s.active } else { s.hovered },
            );
        }
        dl.text(
            bx + 12.0,
            y + (26.0 - dl.text_height(0.9)) * 0.5,
            name,
            if active { s.accent } else { s.text_dim },
            0.9,
        );
        bx += width + 6.0;
    }
    dl.line(
        x,
        y + CATEGORY_BAR_HEIGHT - 6.0,
        x + w,
        y + CATEGORY_BAR_HEIGHT - 6.0,
        1.0,
        s.border,
    );
}

pub struct Menu {
    open: bool,
    top_nav: bool,
    world_page: usize,
    camera_page: usize,
    tab: usize,
    subtab: usize,
    ui: Ui,
    cursor: CursorController,
    storage: Storage,
    config_task: Option<ConfigTask>,
    config_list: Vec<String>,
    selected: Option<usize>,
    need_refresh: bool,
    create_buf: String,
    search_buf: String,
    confirm_delete: bool,
    confirm_reset: bool,
    status: String,
    toggle_held: bool,
    ext: ExtendedUiState,
    preview: EspPreviewState,
    menu_rect: (f32, f32, f32, f32),
    hud_drag_owner: Option<usize>,
    hud_drag_offset: Vec2,
    skin_dragging: bool,
    inventory_expand: f32,
    skin_scroll: usize,
    skin_sort: usize,
    chams_target: usize,
    inventory_enemy: bool,
    inspect_moving: bool,
    route_name: String,
    route_seek: i32,
    route_timeline: bool,
    skin_draft: yandere_config::settings::AppliedSkin,
}

impl Default for Menu {
    fn default() -> Self {
        Self::new()
    }
}

fn typed_layer_to_ui(layer: &yandere_config::settings::ChamsMaterialLayer) -> ChamsLayer {
    ChamsLayer {
        enabled: layer.enabled,
        material: layer.material,
        color: layer.color,
    }
}

fn typed_preset_to_ui(cfg: &yandere_config::settings::ChamsPreset) -> ChamsCfg {
    ChamsCfg {
        enabled: cfg.enabled,
        primary: typed_layer_to_ui(&cfg.primary),
        secondary: typed_layer_to_ui(&cfg.secondary),
        overlay: typed_layer_to_ui(&cfg.overlay),
    }
}

/// Copies the Per-target target config into the Players-tab control mirror.
fn esp_target_to_overlay(cfg: &EspPlayerSettings, ov: &mut PlayerOverlayCfg) {
    use yandere_config::settings::esp_bits;
    ov.enabled = cfg.enabled;
    ov.box_on = cfg.r#box;
    ov.box_style = if cfg.corner_length >= 0.5 { 0 } else { 1 };
    ov.corner_len = cfg.corner_length;
    ov.box_color = cfg.box_color;
    ov.skel_on = cfg.skeleton;
    ov.skel_vis = cfg.skeleton_color;
    ov.skel_occ = cfg.skeleton_color;
    ov.health.enabled = cfg.health_bar;
    ov.health.gradient = has_flag(cfg.health_type, esp_bits::GRADIENT);
    ov.health.show_value = has_flag(cfg.health_type, esp_bits::TEXT);
    ov.health.full_color = cfg.health_high_color;
    ov.health.low_color = cfg.health_low_color;
    ov.name_on = cfg.name;
    ov.name_color = cfg.name_color;
    ov.weapon_on = cfg.weapon;
    ov.weapon_display = if has_flag(cfg.weapon_type, esp_bits::WEAPON_ICON) {
        if has_flag(cfg.weapon_type, esp_bits::WEAPON_TEXT) {
            2
        } else {
            1
        }
    } else {
        0
    };
    ov.weapon_text = cfg.weapon_color;
    ov.ammo.enabled = cfg.ammo;
    ov.ammo.gradient = has_flag(cfg.ammo_type, esp_bits::GRADIENT);
    ov.ammo.show_value = has_flag(cfg.ammo_type, esp_bits::TEXT);
    ov.ammo.full_color = cfg.ammo_high_color;
    ov.ammo.low_color = cfg.ammo_low_color;
    ov.flags_on = cfg.flags;
    let flag_bits = [
        esp_bits::FLAG_DISTANCE,
        esp_bits::FLAG_CASH,
        esp_bits::FLAG_ARMOR,
        esp_bits::FLAG_SCOPED,
        esp_bits::FLAG_BOMB,
    ];
    for (slot, bit) in ov.flags.iter_mut().zip(flag_bits.iter().copied()) {
        *slot = has_flag(cfg.flags_type, bit);
    }
    ov.flags_color = cfg.flags_color;
}

/// Writes the Players-tab controls back into the typed standard config.
fn esp_target_from_overlay(ov: &PlayerOverlayCfg, cfg: &mut EspPlayerSettings) {
    use yandere_config::settings::esp_bits;
    cfg.enabled = ov.enabled;
    cfg.r#box = ov.box_on;
    cfg.corner_length = if ov.box_style == 0 {
        0.5
    } else {
        ov.corner_len.clamp(0.005, 0.5)
    };
    cfg.box_color = ov.box_color;
    cfg.skeleton = ov.skel_on;
    cfg.skeleton_color = ov.skel_vis;
    cfg.health_bar = ov.health.enabled;
    cfg.health_type = esp_bits::BAR
        | if ov.health.gradient {
            esp_bits::GRADIENT
        } else {
            0
        }
        | if ov.health.show_value {
            esp_bits::TEXT
        } else {
            0
        };
    cfg.health_high_color = ov.health.full_color;
    cfg.health_low_color = ov.health.low_color;
    cfg.name = ov.name_on;
    cfg.name_color = ov.name_color;
    cfg.weapon = ov.weapon_on;
    cfg.weapon_type = match ov.weapon_display {
        1 => esp_bits::WEAPON_ICON,
        2 => esp_bits::WEAPON_ICON | esp_bits::WEAPON_TEXT,
        _ => esp_bits::WEAPON_TEXT,
    };
    cfg.weapon_color = ov.weapon_text;
    cfg.ammo = ov.ammo.enabled;
    cfg.ammo_type = esp_bits::BAR
        | if ov.ammo.gradient {
            esp_bits::GRADIENT
        } else {
            0
        }
        | if ov.ammo.show_value {
            esp_bits::TEXT
        } else {
            0
        };
    cfg.ammo_high_color = ov.ammo.full_color;
    cfg.ammo_low_color = ov.ammo.low_color;
    cfg.flags = ov.flags_on;
    let flag_bits = [
        esp_bits::FLAG_DISTANCE,
        esp_bits::FLAG_CASH,
        esp_bits::FLAG_ARMOR,
        esp_bits::FLAG_SCOPED,
        esp_bits::FLAG_BOMB,
    ];
    cfg.flags_type = ov
        .flags
        .iter()
        .zip(flag_bits.iter().copied())
        .filter(|(on, _)| **on)
        .fold(0, |mask, (_, bit)| mask | bit);
    cfg.flags_color = ov.flags_color;
}

// Active menu, profile controls and movable HUD widgets.
#[allow(dead_code)]
impl Menu {
    pub fn new() -> Self {
        Self {
            // Меню открыто при старте, как в оригинальном C++ xdraw-меню.
            // INSERT по-прежнему переключает его в рантайме.
            open: true,
            top_nav: true,
            world_page: 0,
            camera_page: 0,
            tab: 4,
            subtab: 1,
            ui: Ui::new(),
            cursor: CursorController::new(),
            storage: Storage::new(yandere_config::storage::default_dir()),
            config_task: None,
            config_list: Vec::new(),
            selected: None,
            need_refresh: true,
            create_buf: String::new(),
            search_buf: String::new(),
            confirm_delete: false,
            confirm_reset: false,
            status: "Ready".to_string(),
            toggle_held: false,
            ext: ExtendedUiState::default(),
            chams_target: 0,
            preview: EspPreviewState::default(),
            menu_rect: (0.0, 0.0, 0.0, 0.0),
            hud_drag_owner: None,
            hud_drag_offset: Vec2::default(),
            skin_dragging: false,
            inventory_expand: 0.0,
            skin_scroll: 0,
            skin_sort: 0,
            inventory_enemy: false,
            inspect_moving: false,
            route_name: "route".into(),
            route_seek: 0,
            route_timeline: true,
            skin_draft: Default::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self) {
        self.open = !self.open;
        if !self.open {
            self.hud_drag_owner = None;
            self.ext.skins_browsing = None;
            self.skin_dragging = false;
            crate::item_preview::clear_request();
            self.ui.close_overlays();
        }
    }

    /// Copies the persisted UI mirror into the hot state used by features.
    fn load_ui_settings(&mut self, state: &GameState) {
        let settings = state.settings();
        let browse = self.ext.skins_browsing;
        self.ext = settings.ui.clone();
        // Inspect is transient navigation, never restored from a saved profile.
        self.ext.skins_browsing = browse;
        let misc = &settings.misc;
        self.ext.hit_logs = misc.hit_log;
        self.ext.miss_logs = misc.miss_log;
        self.ext.reveal_radar = settings.misc.reveal_radar;
        let tracers = &settings.visual.tracers;
        self.ext.hit_marker = tracers.hit_marker;
        self.ext.hit_marker_type = tracers.hit_marker_type;
        self.ext.hit_effect = tracers.hit_effect;
        self.ext.bullet_tracers = tracers.bullet_tracers;
        let audio = &misc.audio;
        self.ext.hit_sound = audio.hit_sound;
        self.ext.hit_sound_type = audio.hit_sound_type;
        self.ext.hit_sound_vol = audio.hit_sound_volume;
        self.ext.death_sound = audio.death_sound;
        self.ext.death_sound_type = audio.death_sound_type;
        self.ext.death_sound_vol = audio.death_sound_volume;
        let movement = &misc.movement;
        self.ext.jumpbug = movement.jumpbug;
        self.ext.mini_jump = movement.mini_jump;
        self.ext.fastladder = movement.fast_ladder;
        self.ext.edgejump = movement.edgejump;
        self.ext.edgestop = movement.edgestop;
        self.ext.edgebug = movement.edgebug;
        let viewmodel = &settings.visual.viewmodel;
        self.ext.thirdperson = viewmodel.thirdperson;
        self.ext.tp_dist = viewmodel.tp_dist;
        self.ext.tp_hull = viewmodel.tp_hull;
        self.ext.vm_xyzf = viewmodel.offset;
        self.ext.custom_fov = viewmodel.fov_override;
        self.ext.fov_val = viewmodel.fov_value;
        self.ext.scoped_fov_ov = viewmodel.scoped_fov_override;
        self.ext.scoped_fov = viewmodel.scoped_fov;
        self.ext.aspect_on = viewmodel.aspect_enabled;
        self.ext.aspect_val = viewmodel.aspect_value;
        self.ext.vm_adjust = viewmodel.adjust;
        let chams = &settings.visual.chams;
        self.ext.chams[0] = typed_preset_to_ui(&chams.enemy);
        self.ext.chams[1] = typed_preset_to_ui(&chams.team);
        self.ext.chams[2] = typed_preset_to_ui(&chams.local);
        self.ext.chams[3] = typed_preset_to_ui(&chams.weapon);
        self.ext.chams[4] = typed_preset_to_ui(&chams.arms);
        for (slot, preset) in self.ext.ragdoll_chams.iter_mut().zip(chams.ragdoll.iter()) {
            *slot = typed_preset_to_ui(preset);
        }
        // Legacy flat EspSettings still feeds the floating preview panel; the
        // Per-target per-target configs below are the source of truth for
        // the world overlay (enemies on subtab 0, teammates on subtab 1).
        let esp = &settings.esp;
        {
            let ov = &mut self.ext.overlays[0];
            ov.enabled = esp.enabled;
            ov.box_on = esp.r#box;
            ov.box_style = esp.box_style;
            ov.corner_len = esp.corner_size;
            ov.box_color = esp.box_color;
            ov.skel_on = esp.skeleton;
            ov.skel_thick = esp.skeleton_thickness;
            ov.skel_vis = esp.skeleton_visible_color;
            ov.skel_occ = esp.skeleton_occluded_color;
            ov.health.enabled = esp.health || esp.health_bar;
            ov.health.position = esp.health_pos;
            ov.health.full_color = esp.health_full_color;
            ov.health.low_color = esp.health_low_color;
            ov.name_on = esp.name;
            ov.name_color = esp.name_color;
            ov.weapon_on = esp.weapon;
            ov.ammo.enabled = esp.ammo;
            ov.ammo.full_color = esp.ammo_color;
            ov.flags[0] = esp.distance;
            ov.flags[2] = esp.armor;
        }
        esp_target_to_overlay(&settings.esp.enemies, &mut self.ext.overlays[0]);
        esp_target_to_overlay(&settings.esp.teammates, &mut self.ext.overlays[1]);
        let ambience = &settings.visual.ambience;
        self.ext.skybox_mat = ambience.skybox;
        self.ext.skybox_idx = ambience.skybox_idx;
        self.ext.skybox_col = ambience.skybox_color;
        self.ext.sky_color = ambience.sky_color;
        self.ext.cloud_color = ambience.cloud_color;
        self.ext.sun_color = ambience.sun_color;
        self.ext.world_mat = ambience.world_material;
        self.ext.world_mat_type = ambience
            .world_material_type
            .min(WORLD_MATERIAL_TYPES.len() - 1);
        self.ext.world_mat_col = ambience.world_material_color;
        self.ext.world_color = ambience.world_color;
        self.ext.world_col = ambience.world_color_tint;
        self.ext.remove_3d_skybox = ambience.remove_3d_skybox;
        self.ext.remove_skybox_fog = ambience.remove_skybox_fog;
        self.ext.lighting = ambience.lighting;
        self.ext.lighting_int = ambience.lighting_intensity;
        self.ext.lighting_col = ambience.lighting_color;
        self.ext.fog_on = ambience.fog;
        self.ext.fog_density = ambience.fog_density;
        self.ext.fog_col = ambience.fog_color;
        self.ext.weather_on = ambience.weather_on;
        self.ext.weather_type = ambience.weather;
        self.ext.weather_col = ambience.weather_color;
        self.ext.fire_area = settings.visual.fire_area;
        self.ext.fire_area_col = settings.visual.fire_area_color;
        self.ext.proj_traj = settings.visual.grenade.trajectory;
        if settings.visual.items.groups.len() == 6 {
            self.ext
                .item_esp
                .copy_from_slice(&settings.visual.items.groups);
        }
        self.ext.item_dist = settings.visual.items.max_distance;
        self.ext.item_display = settings.visual.items.display;
        let autobuy = &misc.autobuy;
        self.ext.autobuy = autobuy.enabled;
        self.ext.ab_nades = autobuy.grenades;
        self.ext.ab_armor = autobuy.armor;
        self.ext.ab_defuser = autobuy.defuser;
        self.ext.ab_taser = autobuy.taser;
    }

    /// Writes legacy controls back into the typed Settings blocks so feature
    /// code can read them without touching the UI mirror.
    fn commit_ui_settings(&self, state: &GameState) {
        let ext = &self.ext;
        let mut settings = state.settings_mut();
        settings.ui = ext.clone();
        // Only controls owned by the active page may update typed state.
        // Other pages edit typed Settings directly and must never be mirrored back.
        if self.tab == PREVIEW_TAB && self.subtab <= 1 {
            let esp = &mut settings.esp;
            let ov = &ext.overlays[0];
            esp.enabled = ov.enabled;
            esp.r#box = ov.box_on;
            esp.box_style = ov.box_style;
            esp.corner_size = ov.corner_len;
            esp.box_color = ov.box_color;
            esp.skeleton = ov.skel_on;
            esp.skeleton_thickness = ov.skel_thick;
            esp.skeleton_visible_color = ov.skel_vis;
            esp.skeleton_occluded_color = ov.skel_occ;
            esp.health = ov.health.enabled;
            esp.health_bar = ov.health.enabled;
            esp.health_pos = ov.health.position;
            esp.health_full_color = ov.health.full_color;
            esp.health_low_color = ov.health.low_color;
            esp.name = ov.name_on;
            esp.name_color = ov.name_color;
            esp.weapon = ov.weapon_on;
            esp.ammo = ov.ammo.enabled;
            esp.ammo_color = ov.ammo.full_color;
            esp.armor = ov.flags[2];
            esp.distance = ov.flags[0];
            let esp = &mut settings.esp;
            esp_target_from_overlay(&ext.overlays[0], &mut esp.enemies);
            esp_target_from_overlay(&ext.overlays[1], &mut esp.teammates);
            // Master toggle: the world overlay draws when at least one target
            // class is enabled and the global ESP switch is on.
            esp.enabled = esp.enemies.enabled || esp.teammates.enabled;
        }
    }

    pub fn frame(&mut self, dl: &mut DrawList, state: &GameState, screen_w: f32, screen_h: f32) {
        self.poll_config(state);
        self.ui
            .begin_frame_with_cursor(crate::hooks::menu_pointer(screen_w, screen_h));
        let toggle_key = state.settings().menu.toggle_key as u16;
        let key_now = yandere_core::input::key_down(toggle_key);
        if key_now && !self.toggle_held {
            self.toggle();
        }
        self.toggle_held = key_now;
        MENU_OPEN.store(self.open, Ordering::Relaxed);
        // Menu open: free the OS cursor (game clips it and consumes raw input).
        crate::hooks::update_menu_cursor(self.open);
        if self.open {
            crate::hooks::enforce_menu_cursor();
        }
        self.cursor.sync(self.open);
        if !self.open || self.tab != 3 {
            crate::item_preview::clear_request();
            self.skin_dragging = false;
        }
        self.load_ui_settings(state);
        let previous_hud_pos = self.ext.hud_pos;
        let previous_spotify_pos = self.ext.spotify_pos;
        self.draw_hud_widgets(dl, state, screen_w, screen_h);
        if self.ext.hud_pos != previous_hud_pos || self.ext.spotify_pos != previous_spotify_pos {
            let mut settings = state.settings_mut();
            settings.ui.hud_pos = self.ext.hud_pos;
            settings.ui.spotify_pos = self.ext.spotify_pos;
        }
        if !self.open || self.tab != PREVIEW_TAB || self.subtab > 1 {
            crate::native_preview::clear_request();
            crate::preview::clear_model_request();
        }
        if !self.open {
            dl.flush_top();
            return;
        }
        self.preview.sync_settings(state);
        self.draw_menu_internal(dl, state, screen_w, screen_h);
        dl.flush_top();
    }

    /// Offline preview helper: renders the menu directly at a chosen tab/subtab without OS cursor polling.
    pub fn render_preview_frame(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        screen_w: f32,
        screen_h: f32,
        tab: usize,
        subtab: usize,
    ) {
        self.open = true;
        self.tab = tab.min(NEW_TABS.len() - 1);
        self.subtab = subtab.min(SUBTABS[self.tab].len().saturating_sub(1));
        self.load_ui_settings(state);
        // Offline-only: let the harness pick an item through the persisted mirror.
        self.ext.skins_browsing = state.settings().ui.skins_browsing;
        self.ui.set_synthetic_mouse(0.0, 0.0);
        self.draw_menu_internal(dl, state, screen_w, screen_h);
        dl.flush_top();
    }

    fn draw_menu_internal(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        screen_w: f32,
        screen_h: f32,
    ) {
        let (mut mx, mut my, base_mw, base_mh, accent) = {
            let s = state.settings();
            let mw = DEFAULT_W.max(s.menu.w).min((screen_w - 24.0).max(320.0));
            let mh = DEFAULT_H.max(s.menu.h).min((screen_h - 24.0).max(240.0));
            let mx = if s.menu.x <= 0.0 && s.menu.y <= 0.0 {
                ((screen_w - mw) * 0.5).max(16.0)
            } else {
                s.menu.x
            };
            let my = if s.menu.x <= 0.0 && s.menu.y <= 0.0 {
                ((screen_h - mh) * 0.5).max(16.0)
            } else {
                s.menu.y
            };
            let accent = if s.menu.accent == [120, 180, 255, 255] {
                [224, 104, 154, 255]
            } else {
                s.menu.accent
            };
            (
                mx.clamp(0.0, (screen_w - mw).max(0.0)),
                my.clamp(0.0, (screen_h - mh).max(0.0)),
                mw,
                mh,
                accent,
            )
        };

        const INVENTORY_INSPECT_EXPAND: f32 = 340.0;
        const INVENTORY_EXPAND_SMOOTH: f32 = 0.18;
        let inspect_target = if self.tab == 3 && self.ext.skins_browsing.is_some() {
            INVENTORY_INSPECT_EXPAND.min((screen_w - base_mw - 24.0).max(0.0))
        } else {
            0.0
        };
        self.inventory_expand += (inspect_target - self.inventory_expand) * INVENTORY_EXPAND_SMOOTH;
        if (inspect_target - self.inventory_expand).abs() < 0.5 {
            self.inventory_expand = inspect_target;
        }
        let mw = (base_mw + self.inventory_expand).min((screen_w - 24.0).max(320.0));
        let mh = (base_mh + self.inventory_expand * 0.42).min((screen_h - 24.0).max(240.0));
        mx = mx.clamp(8.0, (screen_w - mw - 8.0).max(8.0));
        my = my.clamp(8.0, (screen_h - mh - 8.0).max(8.0));

        // The whole top strip is the drag handle while the shell is empty.
        self.ui.handle_window_drag(
            &mut mx,
            &mut my,
            (mw - 220.0).max(100.0),
            HEADER_H,
            screen_w,
            screen_h,
            mw,
            mh,
        );
        // Player preview remains detached; inventory inspect is integrated into
        // the widening shell so the browser and model read as one workspace.
        if self.tab == PREVIEW_TAB && self.subtab <= 1 {
            if screen_w >= mw + 356.0 {
                let fits_right = mx + mw + 332.0 <= screen_w - 8.0;
                let fits_left = mx >= 340.0;
                if !fits_right && !fits_left {
                    mx = ((screen_w - mw - 332.0) * 0.5).max(8.0);
                }
            }
        }
        {
            let mut s = state.settings_mut();
            s.menu.x = mx;
            s.menu.y = my;
            s.menu.w = base_mw;
            s.menu.h = base_mh;
        }
        self.menu_rect = (mx, my, mw, mh);

        if self.tab >= NEW_TABS.len() {
            self.tab = PREVIEW_TAB;
            self.subtab = 0;
        }
        let style = Style::new(accent);
        self.ui.panel(dl, mx, my, mw, mh, &style);

        self.top_nav = state.settings().menu.layout == MenuLayout::TopTabs;
        dl.draw_yandere_logo(mx + 30.0, my + 20.0, 36.0, 36.0);
        let mut word_x = mx + 78.0;
        for ch in "yandere".chars() {
            let mut buf = [0u8; 4];
            let letter = ch.encode_utf8(&mut buf);
            dl.text_brand(word_x, my + 28.0, letter, style.text, 19.0 / 13.0);
            word_x += dl.brand_text_width(letter, 19.0 / 13.0) + 1.4;
        }
        if self.top_nav {
            self.draw_top_navigation(dl, mx, my, mw, &style);
        } else {
            self.draw_sidebar_v2(dl, mx, my, mh, &style);
        }
        self.draw_content_v2(dl, state, mx, my, mw, mh, &style);
        if self.tab == PREVIEW_TAB && self.subtab <= 1 {
            self.preview.set_enemy(self.subtab == 0);
        }
        self.preview.sync_settings(state);

        // Панель ESP открывается на Players/Teammates вкладки Visuals.
        if self.tab == PREVIEW_TAB && self.subtab <= 1 {
            let pw = 320.0;
            let ph = mh;
            let mut px = mx + mw + 12.0;
            if px + pw > screen_w - 8.0 {
                px = mx - pw - 12.0;
            }
            if px < 8.0 {
                px = (screen_w - pw - 8.0).max(8.0);
            }
            let py = my.min((screen_h - ph - 8.0).max(8.0)).max(8.0);
            self.preview.draw_panel(
                state,
                &mut self.ext.overlays[self.subtab.min(1)],
                &mut self.ui,
                dl,
                px,
                py,
                pw,
                ph,
                &style,
            );
        }
        if self.tab != 3 || self.ext.skins_browsing.is_none() {
            crate::item_preview::clear_request();
        }
        self.commit_ui_settings(state);
    }

    fn draw_top_navigation(&mut self, dl: &mut DrawList, mx: f32, my: f32, mw: f32, s: &Style) {
        let tabs = 0..NEW_TABS.len();
        let width = ((mw - 32.0) / tabs.len() as f32).max(1.0);
        let mut x = mx + 16.0;
        let y = my + HEADER_H;
        for idx in tabs {
            let label = NEW_TABS[idx];
            let label_x = x + (width - dl.text_width(label, 1.0)) * 0.5;
            let selected = self.tab == idx;
            if selected {
                dl.rect_rounded(x + 4.0, y + 7.0, width - 8.0, 30.0, 4.0, s.active);
                dl.rect_rounded(x + 14.0, y + 41.0, width - 28.0, 2.0, 1.0, s.accent);
            }
            dl.text(
                label_x,
                y + 14.0,
                label,
                if selected { s.accent } else { s.text_dim },
                1.0,
            );
            if !self.ui.overlay_blocking()
                && self.ui.inside(x, y, width, 44.0)
                && self.ui.mouse_clicked()
            {
                if self.tab != idx {
                    self.ui.reset_scroll();
                }
                self.tab = idx;
                self.subtab = 0;
                self.ext.skins_browsing = None;
                crate::item_preview::clear_request();
                self.ui.close_overlays();
                self.skin_dragging = false;
            }
            x += width;
        }
        dl.line(mx + 1.0, y + 44.0, mx + mw - 1.0, y + 44.0, 1.0, s.border);
    }

    fn draw_sidebar_v2(&mut self, dl: &mut DrawList, mx: f32, my: f32, mh: f32, s: &Style) {
        let x = mx + 12.0;
        let width = NEW_SIDEBAR_W - 8.0;
        for (slot, idx) in (0..NEW_TABS.len()).enumerate() {
            let y = my + HEADER_H + 18.0 + slot as f32 * 34.0;
            if y + 30.0 > my + mh {
                break;
            }
            let selected = self.tab == idx;
            if selected {
                dl.rect_rounded(x, y, width, 30.0, 4.0, s.active);
                dl.rect_rounded(x + 1.0, y + 6.0, 2.0, 18.0, 1.0, s.accent);
            } else if !self.ui.overlay_blocking() && self.ui.inside(x, y, width, 30.0) {
                dl.rect_rounded(x, y, width, 30.0, 4.0, s.hovered);
            }
            dl.text(
                x + 14.0,
                y + 8.0,
                NEW_TABS[idx],
                if selected { s.accent } else { s.text_dim },
                1.0,
            );
            if self.ui.inside(x, y, width, 30.0) && self.ui.mouse_clicked() {
                if self.tab != idx {
                    self.ui.reset_scroll();
                }
                self.tab = idx;
                self.subtab = 0;
                self.ext.skins_browsing = None;
                crate::item_preview::clear_request();
                self.ui.close_overlays();
                self.skin_dragging = false;
            }
        }
    }

    /// Dispatch the selected page; ESP also has a separate preview panel.
    fn draw_content_v2(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        mx: f32,
        my: f32,
        mw: f32,
        mh: f32,
        s: &Style,
    ) {
        let x = mx
            + if self.top_nav {
                30.0
            } else {
                NEW_SIDEBAR_W + 30.0
            };
        let y = my + HEADER_H + if self.top_nav { 68.0 } else { 24.0 };
        let w = mx + mw - 30.0 - x;
        let h = (my + mh - 28.0 - y).max(40.0);
        if w < 120.0 || h < 120.0 {
            return;
        }

        self.draw_top_bar(dl, x, y, w, s);
        let content_y = y + SUBTAB_BAR_H;
        let content_h = (h - SUBTAB_BAR_H).max(80.0);
        match self.tab {
            0 => match self.subtab.min(2) {
                0 => self.draw_rage(dl, state, x, content_y, w, content_h, s),
                1 => self.draw_legit(dl, state, x, content_y, w, content_h, s),
                _ => self.draw_anti_aim(dl, state, x, content_y, w, content_h, s),
            },
            PREVIEW_TAB => self.draw_visuals(dl, state, x, content_y, w, content_h, s),
            2 => self.draw_misc(dl, state, x, content_y, w, content_h, s, self.subtab.min(1)),
            3 => self.draw_skins(dl, state, x, content_y, w, content_h, s),
            4 => self.draw_misc(
                dl,
                state,
                x,
                content_y,
                w,
                content_h,
                s,
                self.subtab.min(1) + 2,
            ),
            _ => {
                let empty = "No features available yet";
                let tw = dl.text_width(empty, 1.0);
                dl.text(
                    x + (w - tw) * 0.5,
                    content_y + content_h * 0.5 - 8.0,
                    empty,
                    s.text_dim,
                    1.0,
                );
            }
        }
    }

    fn menu_covers(&self, x: f32, y: f32) -> bool {
        let (mx, my, mw, mh) = self.menu_rect;
        x >= mx && x <= mx + mw && y >= my && y <= my + mh
    }

    fn menu_overlaps_rect(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let (mx, my, mw, mh) = self.menu_rect;
        self.ui.overlay_blocking() || (x < mx + mw && x + w > mx && y < my + mh && y + h > my)
    }

    /// Port of C++ `ui::position`: normalized placement plus header drag with 4px snapping.
    fn place_hud(
        &mut self,
        id: usize,
        w: f32,
        h: f32,
        screen_w: f32,
        screen_h: f32,
        header_h: f32,
    ) -> (f32, f32) {
        let margin = 14.0f32;
        let mx = margin.min(screen_w * 0.5);
        let my = margin.min(screen_h * 0.5);
        let w = w.clamp(0.0, (screen_w - mx * 2.0).max(0.0));
        let h = h.clamp(0.0, (screen_h - my * 2.0).max(0.0));
        let place = |nx: f32, ny: f32| {
            (
                (mx + nx.clamp(0.0, 1.0) * (screen_w - mx * 2.0 - w).max(0.0)).floor(),
                (my + ny.clamp(0.0, 1.0) * (screen_h - my * 2.0 - h).max(0.0)).floor(),
            )
        };
        let position = if id == 2 {
            self.ext.spotify_pos
        } else {
            self.ext.hud_pos[id]
        };
        let (nx, ny) = (position[0], position[1]);
        let (mut x, mut y) = place(nx, ny);
        let mouse = self.ui.mouse();
        let down = self.ui.mouse_down();
        if !down || !self.open {
            self.hud_drag_owner = None;
            return (x, y);
        }
        if self.hud_drag_owner.is_none()
            && self.ui.mouse_clicked()
            && !self.ui.overlay_blocking()
            && !self.menu_covers(mouse.x, mouse.y)
            && mouse.x >= x
            && mouse.x < x + w
            && mouse.y >= y
            && mouse.y < y + header_h.min(h)
        {
            self.hud_drag_owner = Some(id);
            self.hud_drag_offset = Vec2::new(mouse.x - x, mouse.y - y);
        }
        if self.hud_drag_owner == Some(id) {
            let free_w = (screen_w - mx * 2.0 - w).max(1.0);
            let free_h = (screen_h - my * 2.0 - h).max(1.0);
            let snap = |v: f32| (v / 4.0).round() * 4.0;
            let new_nx = ((snap(mouse.x - self.hud_drag_offset.x) - mx) / free_w).clamp(0.0, 1.0);
            let new_ny = ((snap(mouse.y - self.hud_drag_offset.y) - my) / free_h).clamp(0.0, 1.0);
            if id == 2 {
                self.ext.spotify_pos = [new_nx, new_ny];
            } else {
                self.ext.hud_pos[id] = [new_nx, new_ny];
            }
            (x, y) = place(new_nx, new_ny);
        }
        (x, y)
    }

    fn draw_hud_widgets(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        screen_w: f32,
        screen_h: f32,
    ) {
        let accent = if state.settings().menu.accent == [120, 180, 255, 255] {
            [213, 112, 157, 255]
        } else {
            state.settings().menu.accent
        };
        let s = Style::new(accent);
        let th = dl.text_height(1.0);

        crate::music::set_art_rect(None);
        if self.ext.spotify_hud {
            let track = crate::music::snapshot();
            let (x, y) = self.place_hud(
                2,
                crate::hud::MUSIC_WIDTH,
                crate::hud::MUSIC_HEIGHT,
                screen_w,
                screen_h,
                crate::hud::HEADER_HEIGHT,
            );
            let mouse = self.ui.mouse();
            let can_interact =
                self.open && !self.ui.overlay_blocking() && !self.menu_covers(mouse.x, mouse.y);
            let hovered = can_interact
                .then(|| {
                    crate::hud::music_controls(x, y)
                        .iter()
                        .position(|&rect| crate::hud::contains(rect, mouse.x, mouse.y))
                })
                .flatten();
            crate::hud::draw_music(dl, x, y, track.as_ref(), s.accent, hovered);
            if track.as_ref().is_some_and(|track| track.art.is_some()) {
                let rect = crate::hud::music_art_rect(x, y);
                let visible =
                    !self.open || !self.menu_overlaps_rect(rect.0, rect.1, rect.2, rect.3);
                if visible {
                    crate::music::set_art_rect(Some(rect));
                }
            }
            if track.is_some() && self.ui.mouse_clicked() {
                if let Some(index) = hovered {
                    crate::music::command(index as u8 + 1);
                }
            }
        }

        // 1) Watermark / Performance HUD: 28px tall, 14px parallel slants, 18px padding.
        if state.settings().visual.hud.performance || state.settings().misc.watermark {
            let snapshot = state.snapshot();
            let nickname = snapshot
                .local_name
                .as_deref()
                .unwrap_or("player")
                .to_owned();
            let ping = snapshot.local_ping;
            let velocity = snapshot.local_velocity;
            let speed = (velocity.x * velocity.x + velocity.y * velocity.y)
                .sqrt()
                .round() as i32;
            drop(snapshot);
            let fps = crate::hooks::frame_fps().round() as i32;
            static WM_CACHE: parking_lot::Mutex<Option<(std::time::Instant, String, String)>> =
                parking_lot::Mutex::new(None);
            let (map, clock) = {
                let mut cache = WM_CACHE.lock();
                let refresh = cache
                    .as_ref()
                    .is_none_or(|(t, _, _)| t.elapsed().as_millis() >= 500);
                if refresh {
                    let m = yandere_core::engine::map_name().unwrap_or_else(|| "menu".to_owned());
                    let c = local_clock();
                    *cache = Some((std::time::Instant::now(), m.clone(), c.clone()));
                    (m, c)
                } else {
                    let (_, m, c) = cache.as_ref().unwrap();
                    (m.clone(), c.clone())
                }
            };
            let segs = [
                nickname,
                map,
                format!("{ping} ms"),
                format!("{speed} u/s"),
                format!("{fps} fps"),
                clock,
            ];
            let brand = "yandere";
            let padding = 18.0;
            let logo_w = 22.0;
            let logo_h = 22.0;
            let logo_gap = 8.0;
            let field_gap = 20.0;
            let divider_h = 10.0;
            let wm_h = 34.0;
            let brand_w = dl.brand_text_width(brand, 1.0);
            let mut wm_w = padding * 2.0 + logo_w + logo_gap + brand_w;
            for seg in &segs {
                wm_w += field_gap + dl.text_width(seg, 1.0);
            }
            let (wm_x, wm_y) = self.place_hud(0, wm_w, wm_h, screen_w, screen_h, wm_h);
            dl.hud_panel(wm_x, wm_y, wm_w, wm_h, s.accent);
            dl.push_clip(
                wm_x + 1.0,
                wm_y + 1.0,
                (wm_w - 2.0).max(0.0),
                (wm_h - 2.0).max(0.0),
            );
            let mut px = wm_x + padding;
            dl.draw_yandere_logo(px, wm_y + (wm_h - logo_h) * 0.5, logo_w, logo_h);
            dl.rect(px + 9.0, wm_y + wm_h - 2.0, 12.0, 1.0, s.text);
            px += logo_w + logo_gap;
            let brand_h = dl.brand_text_height(1.0);
            dl.text_brand(
                px,
                (wm_y + (wm_h - brand_h) * 0.5).floor(),
                brand,
                s.text,
                1.0,
            );
            px += brand_w;
            for seg in &segs {
                dl.rect(
                    (px + field_gap * 0.5).floor(),
                    (wm_y + (wm_h - divider_h) * 0.5).floor(),
                    1.0,
                    divider_h,
                    s.border,
                );
                px += field_gap;
                let width = dl.text_width(seg, 1.0);
                dl.text(px, (wm_y + (wm_h - th) * 0.5).floor(), seg, s.text_dim, 1.0);
                px += width;
            }
            dl.pop_clip();
        }

        // 2) Keybinds HUD: only features that carry a bind, with their live
        //    key and mode (neverlose hotkey list style). Unbindable toggles
        //    (autostrafe, edgestop, fastladder, ...) are intentionally absent.
        let show_binds = state.settings().visual.hud.binds || self.ext.hotkeys_hud;
        if show_binds {
            let settings = state.settings();
            let movement = &settings.misc.movement;
            let armed = yandere_core::state::movement_bind_activity();
            let quick_peek_live = yandere_core::state::quickpeek_activity();
            let mut rows = Vec::with_capacity(10);
            for (name, enabled, live, bind) in [
                ("bhop", settings.misc.bhop, armed[0], movement.bhop_bind),
                (
                    "edgebug",
                    movement.edgebug,
                    armed[3],
                    movement.edge_guide_bind,
                ),
                (
                    "pixel surf",
                    movement.pixel_surf,
                    armed[4],
                    movement.surf_bind,
                ),
                (
                    "edgejump",
                    movement.edgejump,
                    armed[1],
                    movement.edgejump_bind,
                ),
                ("jumpbug", movement.jumpbug, armed[2], movement.jumpbug_bind),
                (
                    "slowwalk",
                    movement.slow_walk,
                    armed[5],
                    movement.slow_walk_bind,
                ),
                (
                    "quick peek",
                    settings.combat.quickpeek.enabled,
                    quick_peek_live,
                    settings.combat.quickpeek.bind,
                ),
                (
                    "nade aim",
                    settings.misc.nade_helper.enabled,
                    yandere_core::state::nade_aim_bind_activity(),
                    settings.misc.nade_helper.aim_bind,
                ),
            ] {
                if !enabled {
                    continue;
                }
                let held = bind.key != 0 && yandere_core::input::key_down(bind.key);
                let mode = if bind.key == 0 || bind.mode == 0 {
                    "always"
                } else if bind.mode == 2 {
                    "toggle"
                } else {
                    "hold"
                };
                let key = if bind.key == 0 {
                    "on".to_owned()
                } else {
                    key_label(bind.key)
                };
                rows.push(crate::hud::BindRow {
                    name,
                    key,
                    mode,
                    active: bind.key == 0
                        || bind.mode == 0
                        || if bind.mode == 2 { live } else { held || live },
                });
            }
            drop(settings);
            let (x, y) = self.place_hud(
                1,
                crate::hud::BINDS_WIDTH,
                crate::hud::binds_height(rows.len()),
                screen_w,
                screen_h,
                crate::hud::HEADER_HEIGHT,
            );
            crate::hud::draw_binds(dl, x, y, &rows, s.accent);
        }

        // 3) Spectators: draggable chamfered panel on the right.
        if state.settings().visual.hud.spectators || self.ext.spectator_list {
            let rows: Vec<String> = state
                .snapshot()
                .spectators
                .iter()
                .map(|name| name.to_string())
                .collect();
            if false {
                // Always show header when Spectators HUD is enabled so user can see/drag it.
            } else {
                let w = 220.0;
                let header_h = 28.0;
                let row_h = 24.0;
                let h = header_h + rows.len() as f32 * row_h + 4.0;
                let (x, y) = self.place_hud(3, w, h, screen_w, screen_h, header_h);
                dl.hud_panel(x, y, w, h, s.accent);
                dl.text(
                    x + 12.0,
                    (y + (header_h - th) * 0.5).floor(),
                    "spectators",
                    s.text,
                    1.0,
                );
                let count = rows.len().to_string();
                let cw = dl.text_width(&count, 1.0);
                dl.text(
                    x + w - cw - 12.0,
                    (y + (header_h - th) * 0.5).floor(),
                    &count,
                    s.text_dim,
                    1.0,
                );
                dl.line(
                    x + 1.0,
                    y + header_h,
                    x + w - 1.0,
                    y + header_h,
                    1.0,
                    s.border,
                );
                for (i, name) in rows.iter().enumerate() {
                    let ry = y + header_h + i as f32 * row_h;
                    dl.text(
                        x + 12.0,
                        (ry + (row_h - th) * 0.5).floor(),
                        name,
                        s.text,
                        1.0,
                    );
                    let val = "watching";
                    let vw = dl.text_width(val, 1.0);
                    dl.text(
                        x + w - 12.0 - vw,
                        (ry + (row_h - th) * 0.5).floor(),
                        val,
                        s.text_dim,
                        1.0,
                    );
                }
            }
        }

        // 5) Top-left Hit / Miss / Vote event logs (live ring buffer from yandere_core::event_log).
        let (hit_on, miss_on, vote_on) = {
            let m = &state.settings().misc;
            (m.hit_log, m.miss_log, m.vote_revealer)
        };
        if hit_on || miss_on || vote_on {
            let entries = yandere_core::event_log::snapshot(hit_on, miss_on, vote_on);
            let mut ly = 12.0f32;
            let lx = 12.0f32;
            let pill_h = 24.0f32;
            for (entry, alpha) in entries {
                let pw = dl.text_width(&entry.prefix, 1.0);
                let hw = dl.text_width(&entry.highlight, 1.0);
                let sw = dl.text_width(&entry.suffix, 1.0);
                let total_w = (22.0 + pw + hw + sw).max(120.0);
                let a_bg = (232.0 * alpha) as u8;
                let a_fg = (255.0 * alpha) as u8;
                dl.rect_rounded(lx, ly, total_w, pill_h, 3.0, [8, 8, 10, a_bg]);

                dl.rect(
                    lx + 4.0,
                    ly + 5.0,
                    2.0,
                    pill_h - 10.0,
                    [s.text[0], s.text[1], s.text[2], a_fg],
                );
                let ty = (ly + (pill_h - th) * 0.5).floor();
                let mut tx = lx + 12.0;
                if !entry.prefix.is_empty() {
                    dl.text(
                        tx,
                        ty,
                        &entry.prefix,
                        [s.text[0], s.text[1], s.text[2], a_fg],
                        1.0,
                    );
                    tx += pw;
                }
                if !entry.highlight.is_empty() {
                    dl.text(
                        tx,
                        ty,
                        &entry.highlight,
                        [s.text[0], s.text[1], s.text[2], a_fg],
                        1.0,
                    );
                    tx += hw;
                }
                if !entry.suffix.is_empty() {
                    dl.text(
                        tx,
                        ty,
                        &entry.suffix,
                        [s.text_dim[0], s.text_dim[1], s.text_dim[2], a_fg],
                        1.0,
                    );
                }
                ly += pill_h + 4.0;
            }
        }
    }

    fn draw_top_bar(&mut self, dl: &mut DrawList, x: f32, y: f32, w: f32, s: &Style) {
        // C++ uses the regular Inter font for page titles (menu.core.cpp:221-222).
        let title = PAGE_TITLES[self.tab];
        let title_w = dl.text_width(title, 1.0);
        let title_h = dl.text_height(1.0);
        dl.text(
            x,
            (y + (SUBTAB_BAR_H - title_h) * 0.5).floor(),
            title,
            s.text,
            1.0,
        );
        dl.line(x, y + SUBTAB_BAR_H, x + w, y + SUBTAB_BAR_H, 1.0, s.border);

        let defs = SUBTABS[self.tab];
        let mut bx = x + title_w + 22.0;
        let th = dl.text_height(1.0);
        let seg_h = 28.0;
        let seg_y = (y + (SUBTAB_BAR_H - seg_h) * 0.5).floor();
        let pad_x = 12.0;
        let gap_x = 4.0;

        for (i, &name) in defs.iter().enumerate() {
            let tw = dl.text_width(name, 1.0);
            let btn_w = (tw + pad_x * 2.0).max(62.0);
            if bx + btn_w > x + w - 8.0 {
                break;
            }
            let hover = !self.ui.overlay_blocking() && self.ui.inside(bx, seg_y, btn_w, seg_h);
            if hover && self.ui.mouse_clicked() {
                if self.subtab != i {
                    self.ui.reset_scroll();
                    self.ext.skins_browsing = None;
                    self.skin_scroll = 0;
                }
                self.subtab = i;
                self.ui.close_overlays();
            }
            let selected = self.subtab == i;
            if selected {
                dl.rect_rounded(bx, seg_y, btn_w, seg_h, 4.0, s.active);
                dl.rect_rounded(
                    bx + 10.0,
                    seg_y + seg_h - 2.0,
                    (btn_w - 20.0).max(1.0),
                    2.0,
                    1.0,
                    s.accent,
                );
            } else if hover {
                dl.rect_rounded(bx, seg_y, btn_w, seg_h, 4.0, s.hovered);
            }
            let col = if selected {
                s.accent
            } else if hover {
                s.text
            } else {
                s.text_dim
            };
            dl.text(
                (bx + (btn_w - tw) * 0.5).floor(),
                (seg_y + (seg_h - th) * 0.5).floor(),
                name,
                col,
                1.0,
            );
            bx += btn_w + gap_x;
        }
    }

    fn draw_rage(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let top = y + 14.0;
        let height = (h - 14.0).max(80.0);
        let column = ((w - GAP) * 0.5).max(100.0);
        let mut settings = state.settings_mut();
        settings.combat.normalize_groups();
        let rb = &mut settings.combat.ragebot;
        let mut disable_legit = false;
        self.ui
            .child(dl, x, top, column, height, true, s, |ui, dl| {
                ui.heading(dl, "Ragebot", s);
                if ui.checkbox(dl, "Enable ragebot", &mut rb.enabled, s) && rb.enabled {
                    disable_legit = true;
                }
                let mut helpers = [
                    rb.auto_fire,
                    rb.silent,
                    rb.auto_revolver,
                    rb.knifebot,
                    rb.duck_peek_assist,
                ];
                ui.multicombo(
                    dl,
                    "Helpers##rage",
                    &mut helpers,
                    &[
                        "Auto fire",
                        "Silent aim",
                        "Auto revolver",
                        "Knifebot",
                        "Duck peek",
                    ],
                    s,
                );
                rb.auto_fire = helpers[0];
                rb.silent = helpers[1];
                rb.auto_revolver = helpers[2];
                rb.knifebot = helpers[3];
                rb.duck_peek_assist = helpers[4];

                if rb.no_spread && rb.spread_mode == 0 {
                    rb.spread_mode = 2;
                }
                rb.spread_mode = rb.spread_mode.min(2);
                ui.combo(
                    dl,
                    "Spread correction##rage",
                    &mut rb.spread_mode,
                    &["None", "Seeded", "No spread"],
                    s,
                );
                rb.no_spread = rb.spread_mode == 2;
                if rb.spread_mode == 1 {
                    ui.text(
                        dl,
                        "Fires only when the current seed intersects",
                        s.text_dim,
                        0.8,
                    );
                } else if rb.spread_mode == 2 {
                    ui.text(
                        dl,
                        "Seed-corrected shots; unsupported seeds do not fire",
                        s.text_dim,
                        0.8,
                    );
                }
                ui.checkbox(dl, "Limiters##rage", &mut rb.limiters, s);
                if rb.limiters {
                    ui.slider_f32(
                        dl,
                        "Limiter FOV##rage",
                        &mut rb.aim_fov,
                        1.0,
                        180.0,
                        0,
                        " deg",
                        s,
                    );
                    ui.slider_f32(
                        dl,
                        "Aim speed##rage",
                        &mut rb.aim_speed,
                        10.0,
                        720.0,
                        0,
                        " deg/s",
                        s,
                    );
                    ui.slider_i32(
                        dl,
                        "Reaction time##rage",
                        &mut rb.reaction_time_ms,
                        0,
                        500,
                        " ms",
                        s,
                    );
                    ui.slider_i32(
                        dl,
                        "Kill delay##rage",
                        &mut rb.kill_delay_ms,
                        0,
                        1000,
                        " ms",
                        s,
                    );
                    ui.slider_i32(dl, "Max walls##rage", &mut rb.max_walls, 0, 6, "", s);
                }
                ui.separator(dl, s);
                ui.combo(
                    dl,
                    "Weapon group##rage",
                    &mut rb.weapon_group,
                    &WEAPON_GROUPS,
                    s,
                );
                let group = &mut rb.groups[rb.weapon_group];
                ui.slider_f32(
                    dl,
                    "Maximum FOV",
                    &mut group.max_fov,
                    1.0,
                    180.0,
                    0,
                    " deg",
                    s,
                );
                ui.slider_i32(
                    dl,
                    "Minimum damage",
                    &mut group.min_damage,
                    0,
                    130,
                    " HP",
                    s,
                );
                ui.multicombo(dl, "Hitboxes##rage", &mut group.hitboxes, &HITBOXES, s);
            });
        let spread_mode = rb.spread_mode;
        let weapon_group = rb.weapon_group;
        self.ui.child(
            dl,
            x + column + GAP,
            top,
            column,
            height,
            true,
            s,
            |ui, dl| {
                let group = &mut rb.groups[weapon_group];
                ui.heading(dl, "Accuracy & timing", s);
                if spread_mode != 2 {
                    ui.slider_i32(dl, "Hitchance", &mut group.hitchance, 0, 100, "%", s);
                }
                ui.slider_f32(
                    dl,
                    "Point scale",
                    &mut group.pointscale,
                    0.0,
                    100.0,
                    0,
                    "%",
                    s,
                );
                let mut stop_flags = [
                    group.autostop,
                    group.air_autostop,
                    group.stop_between_shots,
                    group.stop_on_land,
                ];
                ui.multicombo(
                    dl,
                    "Auto stop##rage",
                    &mut stop_flags,
                    &["Ground", "In air", "Between shots", "On land"],
                    s,
                );
                group.autostop = stop_flags[0];
                group.air_autostop = stop_flags[1];
                group.stop_between_shots = stop_flags[2];
                group.stop_on_land = stop_flags[3];

                let mut modifiers = [
                    group.auto_scope,
                    group.lethal_damage,
                    group.dynamic_pointscale,
                    group.double_precision,
                    group.force_shot,
                    group.delay_shot,
                    group.delay_shot_damage,
                ];
                ui.multicombo(
                    dl,
                    "Shot modifiers##rage",
                    &mut modifiers,
                    &[
                        "Auto scope",
                        "Lethal priority",
                        "Dynamic pointscale",
                        "Double precision",
                        "Force shot",
                        "Delay shot",
                        "Delay dmg",
                    ],
                    s,
                );
                group.auto_scope = modifiers[0];
                group.lethal_damage = modifiers[1];
                group.dynamic_pointscale = modifiers[2];
                group.double_precision = modifiers[3];
                group.force_shot = modifiers[4];
                group.delay_shot = modifiers[5];
                group.delay_shot_damage = modifiers[6];

                if group.force_shot && spread_mode != 2 {
                    ui.slider_i32(
                        dl,
                        "Force shot hitchance##rage",
                        &mut group.force_shot_hitchance,
                        0,
                        100,
                        "%",
                        s,
                    );
                }

                ui.separator(dl, s);
                let mut overrides = [
                    group.min_damage_override,
                    group.hitchance_override,
                    group.extrapolation,
                    group.backtrack,
                ];
                ui.multicombo(
                    dl,
                    "Overrides & lag##rage",
                    &mut overrides,
                    &[
                        "Damage override",
                        "Hitchance override",
                        "Extrapolation",
                        "Backtrack",
                    ],
                    s,
                );
                group.min_damage_override = overrides[0];
                group.hitchance_override = overrides[1];
                group.extrapolation = overrides[2];
                group.backtrack = overrides[3];

                if group.min_damage_override {
                    ui.slider_i32(
                        dl,
                        "Override damage",
                        &mut group.min_damage_override_value,
                        0,
                        130,
                        " HP",
                        s,
                    );
                }
                if group.hitchance_override && spread_mode != 2 {
                    ui.slider_i32(
                        dl,
                        "Override hitchance",
                        &mut group.hitchance_override_value,
                        0,
                        100,
                        "%",
                        s,
                    );
                }
                if group.extrapolation {
                    ui.slider_i32(
                        dl,
                        "Extrapolation ticks",
                        &mut group.extrapolation_ticks,
                        1,
                        16,
                        "",
                        s,
                    );
                }
                if group.backtrack {
                    ui.slider_i32(
                        dl,
                        "Backtrack ticks",
                        &mut group.backtrack_ticks,
                        1,
                        16,
                        "",
                        s,
                    );
                }
            },
        );
        let _ = rb;
        if disable_legit {
            settings.combat.legit.enabled = false;
        }
    }

    fn draw_anti_aim(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let top = y + 14.0;
        let card_h = (h - 14.0).max(160.0);
        let col_w = ((w - GAP) * 0.5).max(180.0);
        let mut settings = state.settings_mut();
        self.ui.child(dl, x, top, col_w, card_h, true, s, |ui, dl| {
            anti_aim_controls(ui, dl, &mut settings.combat.antiaim, s);
        });
        self.ui.child(
            dl,
            x + col_w + GAP,
            top,
            col_w,
            card_h,
            true,
            s,
            |ui, dl| {
                ui.heading(dl, "Direction", s);
                let aa = &mut settings.combat.antiaim;
                ui.checkbox(dl, "Automatic yaw adjust", &mut aa.auto_yaw_adjust, s);
                ui.checkbox(dl, "Avoid backstab", &mut aa.avoid_backstab, s);
                ui.checkbox(dl, "Direction indicator", &mut aa.direction_indicator, s);
                ui.separator(dl, s);
                ui.text(
                    dl,
                    "Manual direction uses the hold keys configured on the left.",
                    s.text_dim,
                    0.85,
                );
            },
        );
    }

    fn draw_legit(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let top = y + 14.0;
        let height = (h - 14.0).max(80.0);
        let column = ((w - GAP) * 0.5).max(100.0);
        let mut settings = state.settings_mut();
        settings.combat.normalize_groups();
        self.ui
            .child(dl, x, top, column, height, true, s, |ui, dl| {
                ui.heading(dl, "Aim assistance", s);
                if ui.checkbox(dl, "Enable legitbot", &mut settings.combat.legit.enabled, s)
                    && settings.combat.legit.enabled
                {
                    settings.combat.ragebot.enabled = false;
                }
                let legit = &mut settings.combat.legit;
                ui.combo(
                    dl,
                    "Weapon group##legit",
                    &mut legit.weapons,
                    &WEAPON_GROUPS,
                    s,
                );
                let group = &mut legit.groups[legit.weapons];
                ui.separator(dl, s);
                ui.checkbox(dl, "Aimbot", &mut group.aimbot, s);
                ui.combo(
                    dl,
                    "Aim type##legit",
                    &mut group.aim_type,
                    &["Crosshair FOV", "Hitbox zones"],
                    s,
                );
                if group.aim_type == 1 {
                    ui.checkbox(dl, "Body zone", &mut group.hitboxes[1], s);
                    if group.hitboxes[1] {
                        ui.slider_f32(
                            dl,
                            "Body radius",
                            &mut group.body_zone_radius,
                            1.0,
                            240.0,
                            0,
                            "px",
                            s,
                        );
                    }
                    ui.checkbox(dl, "Head zone", &mut group.hitboxes[0], s);
                    if group.hitboxes[0] {
                        ui.slider_f32(
                            dl,
                            "Head radius",
                            &mut group.head_zone_radius,
                            1.0,
                            240.0,
                            0,
                            "px",
                            s,
                        );
                    }
                } else {
                    ui.slider_f32(dl, "FOV##legit", &mut group.fov, 0.1, 30.0, 1, "deg", s);
                }
                ui.slider_i32(dl, "Smooth##legit", &mut group.smooth, 0, 100, "", s);
                if group.aim_type != 1 {
                    ui.multicombo(
                        dl,
                        "Hit groups##legit",
                        &mut group.hitboxes,
                        &LEGIT_HITBOXES,
                        s,
                    );
                }
                let mut opts = [
                    group.visualize_fov,
                    group.direct_aim,
                    group.humanize,
                    group.autostop,
                    group.autowall,
                ];
                ui.multicombo(
                    dl,
                    "Options##legit",
                    &mut opts,
                    &[
                        "Draw FOV",
                        "Direct aim",
                        "Humanize",
                        "Auto stop",
                        "Autowall",
                    ],
                    s,
                );
                group.visualize_fov = opts[0];
                group.direct_aim = opts[1];
                group.humanize = opts[2];
                group.autostop = opts[3];
                group.autowall = opts[4];
                if group.visualize_fov {
                    if group.aim_type == 1 {
                        ui.color_picker(dl, "Body circle color", &mut group.body_zone_color, s);
                        ui.color_picker(dl, "Head circle color", &mut group.head_zone_color, s);
                    } else {
                        ui.color_picker(dl, "FOV color", &mut group.fov_color, s);
                    }
                }
                if group.humanize {
                    ui.slider_i32(
                        dl,
                        "Humanize strength##legit",
                        &mut group.humanize_strength,
                        0,
                        100,
                        "%",
                        s,
                    );
                }
                if group.autowall {
                    ui.slider_i32(
                        dl,
                        "Minimum damage##legit",
                        &mut group.min_damage,
                        1,
                        100,
                        "HP",
                        s,
                    );
                }
            });
        self.ui.child(
            dl,
            x + column + GAP,
            top,
            column,
            height,
            true,
            s,
            |ui, dl| {
                let legit = &mut settings.combat.legit;
                let group = &mut legit.groups[legit.weapons];
                ui.heading(dl, "Recoil control", s);
                let mut rcs_modes = [group.rcs, group.standalone_rcs];
                ui.multicombo(
                    dl,
                    "RCS modes##legit",
                    &mut rcs_modes,
                    &["While aiming", "Standalone"],
                    s,
                );
                group.rcs = rcs_modes[0];
                group.standalone_rcs = rcs_modes[1];
                if group.rcs {
                    ui.slider_i32(
                        dl,
                        "Aim RCS strength",
                        &mut group.rcs_strength,
                        0,
                        100,
                        "%",
                        s,
                    );
                }
                if group.standalone_rcs {
                    ui.slider_i32(
                        dl,
                        "Standalone strength",
                        &mut group.standalone_rcs_strength,
                        0,
                        100,
                        "%",
                        s,
                    );
                }
                if group.rcs || group.standalone_rcs {
                    ui.slider_i32(
                        dl,
                        "Start at shot##rcs",
                        &mut group.rcs_start_shots,
                        1,
                        10,
                        "",
                        s,
                    );
                }
                ui.separator(dl, s);
                ui.heading(dl, "Triggerbot", s);
                let mut trig_modes = [group.triggerbot, group.give_me_your_seed];
                ui.multicombo(
                    dl,
                    "Trigger modes##legit",
                    &mut trig_modes,
                    &["Standard", "Seed trigger"],
                    s,
                );
                group.triggerbot = trig_modes[0];
                group.give_me_your_seed = trig_modes[1];
                if group.triggerbot || group.give_me_your_seed {
                    ui.slider_i32(
                        dl,
                        "Delay (ms)##trigger",
                        &mut group.trigger_delay,
                        0,
                        1000,
                        "ms",
                        s,
                    );
                    if !group.give_me_your_seed {
                        ui.slider_i32(
                            dl,
                            "Minimum hitchance##trigger",
                            &mut group.trigger_hitchance,
                            0,
                            100,
                            "%",
                            s,
                        );
                    }
                }
            },
        );
    }

    fn draw_players(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
        sub: usize,
    ) {
        let sub = sub.min(1);
        let top_y = y + 14.0;
        let card_h = (h - 14.0).max(160.0);
        let col_w = ((w - GAP) * 0.5).max(180.0);
        let right_x = x + col_w + GAP;
        let tag = if sub == 0 { "enemy" } else { "ally" };

        // Left card: ESP controls
        self.ui
            .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                let ov = &mut self.ext.overlays[sub];
                ui.checkbox(dl, &format!("Enable ESP##esp_{tag}"), &mut ov.enabled, s);
                ui.checkbox(dl, &format!("Box##esp_{tag}"), &mut ov.box_on, s);
                ui.popup(
                    dl,
                    &format!("##esp_box_{tag}"),
                    POPUP_W,
                    130.0,
                    s,
                    |ui, dl| {
                        ui.combo(
                            dl,
                            &format!("Style##esp_box_{tag}"),
                            &mut ov.box_style,
                            &BOX_STYLES,
                            s,
                        );
                        if ov.box_style == 1 {
                            ui.slider_f32(
                                dl,
                                &format!("Corner##esp_box_{tag}"),
                                &mut ov.corner_len,
                                0.1,
                                0.5,
                                2,
                                "",
                                s,
                            );
                        }
                        ui.color_picker(dl, &format!("Color##esp_box_{tag}"), &mut ov.box_color, s);
                    },
                );

                ui.checkbox(dl, &format!("Skeleton##esp_{tag}"), &mut ov.skel_on, s);
                ui.popup(
                    dl,
                    &format!("##esp_skel_{tag}"),
                    POPUP_W,
                    130.0,
                    s,
                    |ui, dl| {
                        ui.slider_f32(
                            dl,
                            &format!("Thickness##esp_skel_{tag}"),
                            &mut ov.skel_thick,
                            0.5,
                            4.0,
                            1,
                            "px",
                            s,
                        );
                        ui.color_picker(
                            dl,
                            &format!("Visible##esp_skel_{tag}"),
                            &mut ov.skel_vis,
                            s,
                        );
                        ui.color_picker(
                            dl,
                            &format!("Occluded##esp_skel_{tag}"),
                            &mut ov.skel_occ,
                            s,
                        );
                    },
                );

                ui.checkbox(
                    dl,
                    &format!("Health bar##esp_{tag}"),
                    &mut ov.health.enabled,
                    s,
                );
                ui.popup(
                    dl,
                    &format!("##esp_hp_{tag}"),
                    POPUP_W,
                    96.0,
                    s,
                    |ui, dl| {
                        ui.color_picker(
                            dl,
                            &format!("Full##esp_hp_{tag}"),
                            &mut ov.health.full_color,
                            s,
                        );
                        ui.color_picker(
                            dl,
                            &format!("Low##esp_hp_{tag}"),
                            &mut ov.health.low_color,
                            s,
                        );
                    },
                );

                ui.checkbox(dl, &format!("Name##esp_{tag}"), &mut ov.name_on, s);
                ui.popup(
                    dl,
                    &format!("##esp_name_{tag}"),
                    POPUP_W,
                    64.0,
                    s,
                    |ui, dl| {
                        ui.color_picker(
                            dl,
                            &format!("Color##esp_name_{tag}"),
                            &mut ov.name_color,
                            s,
                        );
                    },
                );

                ui.checkbox(dl, &format!("Weapon##esp_{tag}"), &mut ov.weapon_on, s);
                ui.checkbox(dl, &format!("Ammo##esp_{tag}"), &mut ov.ammo.enabled, s);
                ui.popup(
                    dl,
                    &format!("##esp_ammo_{tag}"),
                    POPUP_W,
                    64.0,
                    s,
                    |ui, dl| {
                        ui.color_picker(
                            dl,
                            &format!("Color##esp_ammo_{tag}"),
                            &mut ov.ammo.full_color,
                            s,
                        );
                    },
                );

                ui.multicombo(
                    dl,
                    &format!("Flags##esp_flags_{tag}"),
                    &mut ov.flags,
                    &FLAG_NAMES,
                    s,
                );
            });
        self.commit_ui_settings(state);

        // Right card: Native chams controls
        let mut settings = state.settings_mut();
        let preset = if sub == 0 {
            &mut settings.visual.chams.enemy
        } else {
            &mut settings.visual.chams.team
        };
        self.ui
            .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                super::camera::chams_controls(ui, dl, preset, &format!("chams_{tag}"), s);
            });
    }

    /// Skins browser: category list on the left, paint grid and per-item editor on
    /// the right. The 3D item preview is the game's native panel (see
    /// `draw_item_preview`); every icon is decoded from the CS2 VPK at runtime.
    fn draw_skins(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        // Subtabs map 1:1 to catalog categories (0 gun, 1 knife, 2 glove, 3 agent).
        let cat = self.subtab.min(3);
        let search = self.ext.skins_search.clone();
        let skins = { state.settings().skins.clone() };

        // Browsing a new item loads its equipped skin into the working draft.
        if let Some(def) = self.ext.skins_browsing {
            if self.skin_draft.def_index != def {
                self.skin_draft = applied_for(&skins, def).unwrap_or_else(|| AppliedSkin {
                    def_index: def,
                    ..AppliedSkin::default()
                });
            }
        }

        let left_w = (w * 0.24).clamp(220.0, 290.0);
        let right_x = x + left_w + GAP;
        let right_w = (w - left_w - GAP).max(160.0);
        let header_h = 76.0;
        let list_y = y + header_h + GAP;
        let list_h = (h - header_h - GAP).max(80.0);

        // Left: search + sort.
        self.ui
            .child(dl, x, y, left_w, header_h, true, s, |ui, dl| {
                ui.text_input(
                    dl,
                    "##skins_search",
                    &mut self.ext.skins_search,
                    32,
                    "Search items / skins",
                    s,
                );
                ui.combo(dl, "Sort##skins_sort", &mut self.skin_sort, &SORT_MODES, s);
            });

        let mut items: Vec<&'static SkinItem> = CATALOG_ITEMS
            .iter()
            .filter(|item| item.category == cat && item_matches_search(item, &search))
            .collect();
        match self.skin_sort {
            1 => items.sort_by(|a, b| a.name.cmp(b.name)),
            2 => items.sort_by(|a, b| b.rarity.cmp(&a.rarity).then_with(|| a.name.cmp(b.name))),
            _ => {}
        }

        // Left: scrollable item list with runtime VPK icons.
        let row_h = 34.0;
        let list_top = list_y + 1.0;
        let list_bottom = list_y + list_h - 1.0;
        let mut clicked: Option<i16> = None;
        self.ui
            .child(dl, x, list_y, left_w, list_h, true, s, |ui, dl| {
                if items.is_empty() {
                    ui.text(dl, "No items match the filter", s.text_dim, 0.9);
                    return;
                }
                let row_w = ui.avail_w();
                for item in &items {
                    let p = ui.cursor();
                    let selected = self.ext.skins_browsing == Some(item.def_index);
                    let hover = ui.inside(p.x, p.y, row_w, row_h);
                    if selected || hover {
                        dl.rect_rounded(
                            p.x,
                            p.y,
                            row_w,
                            row_h,
                            3.0,
                            if selected { s.active } else { s.hovered },
                        );
                    }
                    let rarity = s.rarity_color(item.rarity as u8);
                    dl.rect(p.x, p.y + 4.0, 2.0, row_h - 8.0, rarity);
                    let paint = applied_for(&skins, item.def_index)
                        .map(|entry| entry.paint_kit_id)
                        .unwrap_or(0);
                    let icon = 26.0;
                    let icon_y = p.y + (row_h - icon) * 0.5;
                    // Icons are blitted in a second pass that ignores the child
                    // clip, so only emit rows that sit fully inside the viewport.
                    if icon_y >= list_top && icon_y + icon <= list_bottom {
                        dl.inventory_icon(item.def_index, paint, (p.x + 10.0, icon_y, icon, icon));
                    }
                    dl.text(
                        p.x + 44.0,
                        p.y + (row_h - dl.text_height(1.0)) * 0.5,
                        item.name,
                        if selected { s.text } else { s.text_dim },
                        1.0,
                    );
                    if hover && ui.mouse_clicked() {
                        clicked = Some(item.def_index);
                    }
                    ui.advance(row_h + 2.0);
                }
            });
        if let Some(def) = clicked {
            self.ext.skins_browsing = Some(def);
        }

        // Right: a large native inspect viewport, then finish grid and compact editor.
        let selected = self.ext.skins_browsing;
        let sel_item = selected.and_then(|def| CATALOG_ITEMS.iter().find(|i| i.def_index == def));
        let inspect_h = if selected.is_some() {
            (h * 0.46).clamp(230.0, 360.0)
        } else {
            0.0
        };
        if selected.is_some() {
            self.draw_item_preview(dl, right_x, y, right_w, inspect_h, s);
        } else {
            crate::item_preview::clear_request();
        }
        let ctrl_h = 64.0;
        let paints_y = y + inspect_h + if inspect_h > 0.0 { GAP } else { 30.0 };
        let paints_h = (h - inspect_h - ctrl_h - GAP * 2.0).max(80.0);
        let ctrl_y = paints_y + paints_h + GAP;
        let paints_top = paints_y + 1.0;
        let paints_bottom = paints_y + paints_h - 1.0;

        if selected.is_none() {
            let name = sel_item.map(|i| i.name).unwrap_or(match cat {
                1 => "Select a knife",
                2 => "Select gloves",
                3 => "Select an agent",
                _ => "Select a weapon",
            });
            dl.text(right_x, y + 6.0, name, s.text, 1.15);
            if let Some(item) = sel_item {
                let tag = SUBTABS[3][item.category.min(3)];
                let tw = dl.text_width(name, 1.15);
                dl.text(right_x + tw + 10.0, y + 8.0, tag, s.text_dim, 0.85);
            }
        }

        // The finish grid shows every finish of the selected item; the search
        // only narrows the item list (otherwise picking a weapon by name would
        // hide all of its skins).
        let paints: Vec<u32> = selected
            .map(|def| paints_for(def).iter().map(|&(_, paint)| paint).collect())
            .unwrap_or_default();

        let agents = cat == 3;
        let mut pick: Option<u32> = None;
        let mut local_pick: Option<String> = None;
        let mut local_off = false;
        let (custom_enabled, custom_path) = {
            let settings = state.settings();
            (
                settings.skins.custom_model_enabled,
                settings.skins.custom_model_path.clone(),
            )
        };
        let draft_def = self.skin_draft.def_index;
        let draft_paint = self.skin_draft.paint_kit_id;
        self.ui.child(
            dl,
            right_x,
            paints_y,
            right_w,
            paints_h,
            true,
            s,
            |ui, dl| {
                let Some(def) = selected else {
                    ui.text(
                        dl,
                        if agents {
                            "Pick an agent on the left to equip it"
                        } else {
                            "Pick an item on the left to browse its skins"
                        },
                        s.text_dim,
                        0.9,
                    );
                    return;
                };
                if agents {
                    ui.text(
                        dl,
                        "Agents carry no paint kit — Apply equips the model.",
                        s.text_dim,
                        0.9,
                    );
                    ui.separator(dl, s);
                    let models = local_models();
                    if models.is_empty() {
                        ui.text(
                            dl,
                            "No local .vmdl_c in game/csgo/characters/models",
                            s.text_dim,
                            0.9,
                        );
                    } else {
                        let mut labels: Vec<&str> = Vec::with_capacity(models.len() + 1);
                        labels.push("Off");
                        labels.extend(models.iter().map(|(name, _)| name.as_str()));
                        let mut custom_on = custom_enabled;
                        ui.checkbox(dl, "Custom model", &mut custom_on, s);
                        if !custom_on {
                            if custom_enabled {
                                local_off = true;
                            }
                        } else {
                            let mut idx = models
                                .iter()
                                .position(|(_, path)| path == &custom_path)
                                .map(|i| i + 1)
                                .unwrap_or(0);
                            ui.combo(dl, "Local##lmodel", &mut idx, &labels, s);
                            if idx > 0 {
                                let path = models[idx - 1].1.clone();
                                if path != custom_path || !custom_enabled {
                                    local_pick = Some(path);
                                }
                            } else if custom_enabled {
                                local_off = true;
                            }
                        }
                    }
                    return;
                }
                if paints.is_empty() {
                    ui.text(dl, "No skins match the filter", s.text_dim, 0.9);
                    return;
                }
                let cell = 84.0;
                let step = cell + 6.0;
                let cols = ((ui.avail_w() + 6.0) / step).floor().max(1.0) as usize;
                let mut index = 0usize;
                while index < paints.len() {
                    let p = ui.cursor();
                    for col in 0..cols {
                        if index >= paints.len() {
                            break;
                        }
                        let paint = paints[index];
                        let cx = p.x + col as f32 * step;
                        let hover = ui.inside(cx, p.y, cell, cell);
                        let is_sel = draft_def == def && draft_paint == paint;
                        dl.rect_rounded(
                            cx,
                            p.y,
                            cell,
                            cell,
                            4.0,
                            if is_sel {
                                s.active
                            } else if hover {
                                s.hovered
                            } else {
                                s.elevated
                            },
                        );
                        if is_sel {
                            dl.outline_rounded(cx, p.y, cell, cell, 4.0, 1.0, s.accent);
                        }
                        let icon_y = p.y + 6.0;
                        let icon_h = cell - 30.0;
                        // Second-pass icons ignore the child clip: skip rows that
                        // are not fully inside the grid viewport.
                        if icon_y >= paints_top && icon_y + icon_h <= paints_bottom {
                            dl.inventory_icon(def, paint, (cx + 8.0, icon_y, cell - 16.0, icon_h));
                        }
                        let kit = skin_catalog::paint_kit(paint)
                            .map(|k| k.name)
                            .unwrap_or("?");
                        let label = dl.truncate(kit, cell - 8.0, 0.8);
                        dl.text(
                            cx + 4.0,
                            p.y + cell - 16.0,
                            &label,
                            if is_sel { s.text } else { s.text_dim },
                            0.8,
                        );
                        if hover && ui.mouse_clicked() {
                            pick = Some(paint);
                        }
                        index += 1;
                    }
                    ui.advance(step);
                }
            },
        );

        let mut apply = false;
        let mut remove = false;
        self.ui
            .child(dl, right_x, ctrl_y, right_w, ctrl_h, true, s, |ui, dl| {
                let Some(def) = selected else {
                    return;
                };
                let def = def as u32;
                let half = (ui.avail_w() - 8.0) * 0.5;
                if ui.button(dl, "Apply", half, 30.0, s) {
                    apply = true;
                }
                ui.same_line();
                if ui.button(dl, "Remove", half, 30.0, s) {
                    remove = true;
                }
            });

        if let Some(paint) = pick {
            if let Some(def) = selected {
                self.skin_draft.def_index = def;
                self.skin_draft.paint_kit_id = paint;
                self.skin_draft.paint_index = paints.iter().position(|&p| p == paint).unwrap_or(0);
            }
        }
        if apply || remove {
            let mut settings = state.settings_mut();
            let skins = &mut settings.skins;
            if let Some(def) = selected {
                if remove {
                    match cat {
                        1 => skins.knife = AppliedSkin::default(),
                        2 => skins.gloves = AppliedSkin::default(),
                        3 => {
                            skins.agent_enabled = false;
                            skins.agent_def_index = 0;
                        }
                        _ => skins.applied.retain(|entry| entry.def_index != def),
                    }
                } else {
                    match cat {
                        1 => skins.knife = self.skin_draft.clone(),
                        2 => skins.gloves = self.skin_draft.clone(),
                        3 => {
                            skins.agent_enabled = true;
                            skins.agent_def_index = def;
                        }
                        _ => {
                            if let Some(entry) =
                                skins.applied.iter_mut().find(|e| e.def_index == def)
                            {
                                *entry = self.skin_draft.clone();
                            } else {
                                skins.applied.push(self.skin_draft.clone());
                            }
                        }
                    }
                    skins.enabled = true;
                }
                skins.apply_revision = skins.apply_revision.wrapping_add(1);
            }
        }
        if local_off || local_pick.is_some() {
            let mut settings = state.settings_mut();
            let skins = &mut settings.skins;
            if local_off {
                skins.custom_model_enabled = false;
            }
            if let Some(path) = local_pick {
                skins.custom_model_enabled = true;
                skins.custom_model_path = path;
                skins.enabled = true;
            }
            skins.apply_revision = skins.apply_revision.wrapping_add(1);
        }
    }

    /// Integrated native 3D inspect. Only the chrome is drawn here; the interior
    /// is the game's own `MapItemPreviewPanel` using assets from the installed VPK.
    fn draw_item_preview(&mut self, dl: &mut DrawList, x: f32, y: f32, w: f32, h: f32, s: &Style) {
        let head_h = 46.0;
        let foot_h = 26.0;
        let selected = self.ext.skins_browsing;
        dl.rect_rounded(x, y, w, h, 6.0, [7, 8, 11, 255]);
        dl.outline_rounded(x, y, w, h, 6.0, 1.0, s.border);
        dl.line(x, y + head_h, x + w, y + head_h, 1.0, s.border);
        dl.rect_rounded(x + 12.0, y + head_h - 3.0, w - 24.0, 2.0, 1.0, s.accent);
        dl.line(x, y + h - foot_h, x + w, y + h - foot_h, 1.0, s.border);

        let title = selected
            .and_then(|def| CATALOG_ITEMS.iter().find(|i| i.def_index == def))
            .map(|item| item.name)
            .unwrap_or("Preview");
        let agents_item = selected
            .and_then(|def| CATALOG_ITEMS.iter().find(|i| i.def_index == def))
            .is_some_and(|item| item.category == 3);
        let mut label = title.to_string();
        if let Some(def) = selected {
            if self.skin_draft.def_index == def {
                let kit = skin_catalog::paint_kit(self.skin_draft.paint_kit_id)
                    .map(|k| k.name)
                    .unwrap_or("");
                if !kit.is_empty() && kit != "-" {
                    label = format!("{title} — {kit}");
                }
            }
        }
        dl.text(x + 12.0, y + 9.0, &label, s.text, 1.0);
        dl.text(x + 12.0, y + 27.0, "LIVE GAME ASSETS", s.text_dim, 0.72);
        let hint = "drag to rotate  •  wheel to zoom";
        dl.text(
            x + (w - dl.text_width(hint, 0.75)) * 0.5,
            y + h - foot_h + 7.0,
            hint,
            s.text_dim,
            0.75,
        );

        // Gear button in the bottom-right corner of the scene: wear, seed and
        // StatTrak live in its popup instead of eating editor rows.
        if let Some(def) = selected {
            if !agents_item {
                let gx = x + w - 32.0;
                let gy = y + h - foot_h - 26.0;
                let gear = self.ui.popup_button(
                    dl,
                    "",
                    "##inspect_gear",
                    (gx, gy, 22.0, 20.0),
                    POPUP_W,
                    148.0,
                    s,
                    |ui, dl| {
                        ui.wear_slider(
                            dl,
                            &format!("Wear##skins_gear_{def}"),
                            &mut self.skin_draft.wear,
                            s,
                        );
                        ui.slider_i32(
                            dl,
                            &format!("Seed##skins_gear_{def}"),
                            &mut self.skin_draft.seed,
                            0,
                            1000,
                            "",
                            s,
                        );
                        if ui.button(dl, "Random seed", (POPUP_W - 20.0) * 0.5, 22.0, s) {
                            self.skin_draft.seed = random_pattern_seed();
                        }
                        ui.same_line();
                        ui.checkbox(
                            dl,
                            &format!("StatTrak##skins_gear_st_{def}"),
                            &mut self.skin_draft.stattrak,
                            s,
                        );
                    },
                );
                let _ = gear;
                // Gear glyph on top of the plain button.
                let cx = gx + 11.0;
                let cy = gy + 10.0;
                dl.circle_filled(cx, cy, 4.0, s.text_dim);
                for i in 0..8 {
                    let a = i as f32 * std::f32::consts::TAU / 8.0 + 0.35;
                    let (sn, cs) = a.sin_cos();
                    dl.line(
                        cx + cs * 4.5,
                        cy + sn * 4.5,
                        cx + cs * 7.0,
                        cy + sn * 7.0,
                        2.0,
                        s.text_dim,
                    );
                }
                dl.circle_filled(cx, cy, 1.5, s.bg);
            }
        }

        let (screen_w, screen_h) = dl.size();
        match selected {
            Some(def) => {
                let (paint, seed, wear) = if self.skin_draft.def_index == def {
                    (
                        self.skin_draft.paint_kit_id,
                        self.skin_draft.seed,
                        self.skin_draft.wear,
                    )
                } else {
                    (0, 0, 0.01)
                };
                crate::item_preview::set_request(crate::item_preview::ItemRequest {
                    x: x + 1.0,
                    y: y + head_h + 1.0,
                    w: (w - 2.0).max(1.0),
                    h: (h - head_h - foot_h - 2.0).max(1.0),
                    screen_w,
                    screen_h,
                    def_index: def,
                    paint_kit: paint,
                    seed,
                    wear,
                });
                if !crate::item_preview::available() {
                    let msg = "Loading Panorama preview...";
                    dl.text(
                        x + (w - dl.text_width(msg, 0.85)) * 0.5,
                        y + head_h + (h - head_h - foot_h) * 0.5 - 8.0,
                        msg,
                        s.text_dim,
                        0.85,
                    );
                }
            }
            None => crate::item_preview::clear_request(),
        }
    }

    fn draw_visuals(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let mut top_y = y + 14.0;
        let sub = match self.subtab.min(4) {
            2 => {
                category_navigation(
                    &mut self.ui,
                    dl,
                    "World /",
                    &mut self.world_page,
                    &WORLD_PAGES,
                    (x, top_y, w),
                    s,
                );
                top_y += CATEGORY_BAR_HEIGHT;
                [2, 4, 7][self.world_page]
            }
            4 => {
                category_navigation(
                    &mut self.ui,
                    dl,
                    "Camera /",
                    &mut self.camera_page,
                    &CAMERA_PAGES,
                    (x, top_y, w),
                    s,
                );
                top_y += CATEGORY_BAR_HEIGHT;
                [6, 8, 5][self.camera_page]
            }
            sub => sub,
        };
        let card_h = (h - (top_y - y)).max(160.0);
        let col_w = ((w - GAP) * 0.5).max(180.0);
        let right_x = x + col_w + GAP;
        let mut settings = state.settings_mut();

        match sub {
            0 | 1 => {
                // Players / Teammates: ESP and chams (neverlose Visuals > Players).
                drop(settings);
                self.draw_players(dl, state, x, y, w, h, s, sub);
            }
            3 => {
                self.ui
                    .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Bullet trails & impacts", s);
                        let tr = &mut settings.visual.tracers;
                        ui.checkbox(dl, "Bullet tracers", &mut tr.bullet_tracers, s);
                        if tr.bullet_tracers {
                            ui.combo(
                                dl,
                                "Tracer style",
                                &mut tr.tracer_style,
                                &crate::tracers::STYLE_NAMES,
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Width##tr",
                                &mut tr.tracer_width,
                                0.5,
                                4.0,
                                1,
                                "px",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Lifetime##tr",
                                &mut tr.tracer_lifetime,
                                0.2,
                                3.0,
                                1,
                                "s",
                                s,
                            );
                            ui.color_picker(dl, "Tracer color", &mut tr.tracer_color, s);
                        }
                        ui.checkbox(dl, "Bullet impacts", &mut tr.bullet_impacts, s);
                        if tr.bullet_impacts {
                            ui.combo(
                                dl,
                                "Impact style",
                                &mut tr.bullet_impact_type,
                                &["Sparks", "3D Box", "3D Cross"],
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Impact time",
                                &mut tr.bullet_impact_lifetime,
                                0.5,
                                8.0,
                                1,
                                "s",
                                s,
                            );
                            ui.color_picker(dl, "Impact color", &mut tr.bullet_impact_color, s);
                        }
                    });
                self.ui
                    .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Hit feedback & audio", s);
                        let tr = &mut settings.visual.tracers;
                        ui.checkbox(dl, "Hit marker", &mut tr.hit_marker, s);
                        if tr.hit_marker {
                            ui.combo(
                                dl,
                                "Marker mode",
                                &mut tr.hit_marker_type,
                                &["Screen", "World 3D", "Both"],
                                s,
                            );
                            ui.color_picker(dl, "Hit color", &mut tr.hit_color, s);
                        }
                        ui.checkbox(dl, "Fortnite damage", &mut tr.fortnite_damage, s);
                        ui.checkbox(dl, "Hit effect", &mut tr.hit_effect, s);
                        if tr.hit_effect {
                            ui.combo(
                                dl,
                                "Hit effect style",
                                &mut tr.hit_effect_type,
                                &["Pulse", "Chromatic ring", "Shards"],
                                s,
                            );
                        }
                        ui.checkbox(dl, "Kill effect", &mut tr.kill_effect, s);
                        if tr.kill_effect {
                            ui.combo(
                                dl,
                                "Kill effect style",
                                &mut tr.kill_effect_type,
                                &["Crimson burst", "Soul ring", "Yandere hearts"],
                                s,
                            );
                        }
                        let audio = &mut settings.misc.audio;
                        ui.checkbox(dl, "Hit sound", &mut audio.hit_sound, s);
                        if audio.hit_sound {
                            ui.combo(
                                dl,
                                "Sound##hit",
                                &mut audio.hit_sound_type,
                                &[
                                    "Metallic", "Skeet", "Bell", "Bubble", "Custom", "Crystal",
                                    "Bass",
                                ],
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Volume##hit",
                                &mut audio.hit_sound_volume,
                                0.0,
                                100.0,
                                0,
                                "%",
                                s,
                            );
                            if audio.hit_sound_type == 4 {
                                ui.text_input(
                                    dl,
                                    "Custom hit WAV",
                                    &mut audio.custom_hit_sound,
                                    260,
                                    "hit.wav",
                                    s,
                                );
                            }
                        }
                        ui.checkbox(dl, "Death sound", &mut audio.death_sound, s);
                        if audio.death_sound {
                            ui.combo(
                                dl,
                                "Sound##death",
                                &mut audio.death_sound_type,
                                &[
                                    "Metallic", "Skeet", "Bell", "Bubble", "Custom", "Crystal",
                                    "Bass",
                                ],
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Volume##death",
                                &mut audio.death_sound_volume,
                                0.0,
                                100.0,
                                0,
                                "%",
                                s,
                            );
                            if audio.death_sound_type == 4 {
                                ui.text_input(
                                    dl,
                                    "Custom kill WAV",
                                    &mut audio.custom_death_sound,
                                    260,
                                    "kill.wav",
                                    s,
                                );
                            }
                        }
                        ui.separator(dl, s);
                        let pen = &mut settings.combat.penetration_crosshair;
                        ui.checkbox(dl, "Penetration crosshair", &mut pen.enabled, s);
                        if pen.enabled {
                            ui.slider_f32(dl, "Size##pen", &mut pen.half_size, 1.0, 16.0, 1, "", s);
                            ui.color_picker(dl, "Penetrable fill", &mut pen.can_penetrate_fill, s);
                            ui.color_picker(
                                dl,
                                "Penetrable outline",
                                &mut pen.can_penetrate_outline,
                                s,
                            );
                            ui.color_picker(dl, "Blocked fill", &mut pen.blocked_fill, s);
                            ui.color_picker(dl, "Blocked outline", &mut pen.blocked_outline, s);
                        }
                    });
            }
            2 => {
                // World: world color, world material, lighting, fog, skybox, color grading & motion blur
                self.ui
                    .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Surfaces & lighting", s);
                        let s_ref = &mut *settings;
                        let a = &mut s_ref.visual.ambience;
                        let pp = &mut s_ref.postprocess;
                        ui.checkbox(dl, "World color (static + props)", &mut a.world_color, s);
                        if a.world_color {
                            ui.color_picker(dl, "World tint", &mut a.world_color_tint, s);
                        }
                        ui.checkbox(dl, "World material", &mut a.world_material, s);
                        if a.world_material {
                            ui.combo(
                                dl,
                                "Material##world",
                                &mut a.world_material_type,
                                &WORLD_MATERIAL_TYPES,
                                s,
                            );
                            ui.color_picker(dl, "Material color", &mut a.world_material_color, s);
                        }
                        ui.checkbox(dl, "Lighting", &mut a.lighting, s);
                        if a.lighting {
                            ui.slider_f32(
                                dl,
                                "Intensity##light",
                                &mut a.lighting_intensity,
                                0.0,
                                4.0,
                                2,
                                "x",
                                s,
                            );
                            ui.color_picker(dl, "Light color", &mut a.lighting_color, s);
                        }
                        ui.checkbox(dl, "Physical night shader", &mut a.night_shader, s);
                        if a.night_shader {
                            ui.slider_f32(
                                dl,
                                "Night strength",
                                &mut a.night_shader_strength,
                                0.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                        }
                        let mut fullbright = a.lighting
                            && a.lighting_intensity >= 3.5
                            && pp.enabled
                            && pp.shadows >= 0.85;
                        if ui.checkbox(dl, "Fullbright", &mut fullbright, s) {
                            if fullbright {
                                a.night_shader = false;
                                a.lighting = true;
                                a.lighting_intensity = 4.0;
                                a.lighting_color = [255, 255, 255, 255];
                                pp.enabled = true;
                                pp.shadows = 0.9;
                                pp.exposure = 0.35;
                                pp.nightmode = 0.0;
                            } else {
                                a.lighting = false;
                                a.lighting_intensity = 1.0;
                                pp.shadows = 0.0;
                                pp.exposure = 0.0;
                            }
                        }
                    });
                self.ui
                    .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Sky & atmosphere", s);
                        let a = &mut settings.visual.ambience;
                        ui.checkbox(dl, "Fog", &mut a.fog, s);
                        if a.fog {
                            ui.slider_f32(
                                dl,
                                "Density##fog",
                                &mut a.fog_density,
                                0.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(dl, "End##fog", &mut a.fog_end, 100.0, 6000.0, 0, "", s);
                            ui.color_picker(dl, "Fog color", &mut a.fog_color, s);
                        }
                        ui.separator(dl, s);
                        ui.checkbox(dl, "Skybox color", &mut a.skybox_color, s);
                        if a.skybox_color {
                            ui.color_picker(dl, "Sky color", &mut a.sky_color, s);
                            ui.color_picker(dl, "Cloud color", &mut a.cloud_color, s);
                            ui.color_picker(dl, "Sun color", &mut a.sun_color, s);
                        }
                        ui.checkbox(dl, "Custom skybox", &mut a.skybox, s);
                        if a.skybox {
                            let list = available_skyboxes();
                            let labels: Vec<&str> = list.iter().map(String::as_str).collect();
                            if a.skybox_idx >= labels.len() {
                                a.skybox_idx = 0;
                            }
                            ui.combo(dl, "Skybox##sky", &mut a.skybox_idx, &labels, s);
                            if a.skybox_idx + 1 == labels.len() {
                                ui.text_input(
                                    dl,
                                    "Compiled cubemap",
                                    &mut a.custom_skybox_file,
                                    260,
                                    "C:\\...\\night.vtex_c",
                                    s,
                                );
                            }
                        }
                        ui.separator(dl, s);
                        let a = &mut settings.visual.ambience;
                        ui.checkbox(dl, "Remove 3D skybox", &mut a.remove_3d_skybox, s);
                        ui.checkbox(dl, "Remove skybox fog", &mut a.remove_skybox_fog, s);
                    });
            }
            8 => {
                self.ui
                    .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Color grading", s);
                        let pp = &mut settings.postprocess;
                        ui.checkbox(dl, "Color grading", &mut pp.enabled, s);
                        if pp.enabled {
                            ui.combo(
                                dl,
                                "Preset##pp",
                                &mut pp.preset,
                                &[
                                    "Custom",
                                    "Competitive",
                                    "Vibrant",
                                    "Cinematic",
                                    "High Contrast",
                                    "Cold",
                                    "Warm",
                                    "Night Vision",
                                    "Desaturated",
                                ],
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Nightmode##pp",
                                &mut pp.nightmode,
                                0.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Exposure##pp",
                                &mut pp.exposure,
                                -2.0,
                                2.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(dl, "Contrast##pp", &mut pp.contrast, 0.5, 2.0, 2, "", s);
                            ui.slider_f32(
                                dl,
                                "Saturation##pp",
                                &mut pp.saturation,
                                0.0,
                                2.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Vibrance##pp",
                                &mut pp.vibrance,
                                -1.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Highlights##pp",
                                &mut pp.highlights,
                                -1.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(dl, "Shadows##pp", &mut pp.shadows, -1.0, 1.0, 2, "", s);
                            ui.slider_f32(
                                dl,
                                "Temperature##pp",
                                &mut pp.temperature,
                                -1.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(dl, "Gamma##pp", &mut pp.gamma, 0.5, 2.0, 2, "", s);
                            ui.slider_f32(dl, "Sharpen##pp", &mut pp.sharpen, 0.0, 1.0, 2, "", s);
                            ui.slider_f32(dl, "Bloom##pp", &mut pp.bloom, 0.0, 1.0, 2, "", s);
                            ui.slider_f32(dl, "Vignette##pp", &mut pp.vignette, 0.0, 1.0, 2, "", s);
                        }
                    });
                self.ui
                    .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Cinematic motion", s);
                        let controls = &mut *settings;
                        let vm = &mut controls.visual.viewmodel;
                        let pp = &mut controls.postprocess;
                        if ui.button(dl, "Cinematic preset", 0.0, 26.0, s) {
                            vm.camera_smoothing = true;
                            vm.camera_smoothing_seconds = CINEMATIC_CAMERA_SECONDS;
                            pp.motion_blur = true;
                            pp.motion_blur_strength = CINEMATIC_BLUR_STRENGTH;
                            pp.motion_blur_shutter = CINEMATIC_SHUTTER_DEGREES;
                            pp.motion_blur_max_pixels = CINEMATIC_BLUR_PIXELS;
                        }
                        ui.checkbox(dl, "Smooth motion", &mut vm.camera_smoothing, s);
                        if vm.camera_smoothing {
                            let mut exposure_ms =
                                (vm.camera_smoothing_seconds * 100.0).clamp(1.0, 16.0);
                            if ui.slider_f32(
                                dl,
                                "Soft shutter",
                                &mut exposure_ms,
                                1.0,
                                16.0,
                                1,
                                "ms",
                                s,
                            ) {
                                vm.camera_smoothing_seconds = exposure_ms * 0.01;
                            }
                            ui.text(dl, "Screen filter only. No camera delay.", s.text_dim, 0.8);
                        }
                        ui.separator(dl, s);
                        ui.checkbox(dl, "Motion blur", &mut pp.motion_blur, s);
                        if pp.motion_blur {
                            ui.slider_f32(
                                dl,
                                "Strength##mb",
                                &mut pp.motion_blur_strength,
                                0.0,
                                1.0,
                                2,
                                "",
                                s,
                            );
                            ui.checkbox(dl, "Forward blur##mb", &mut pp.motion_blur_forward, s);
                        }
                        if pp.motion_blur {
                            ui.slider_f32(
                                dl,
                                "Shutter angle",
                                &mut pp.motion_blur_shutter,
                                45.0,
                                360.0,
                                0,
                                "deg",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Blur limit",
                                &mut pp.motion_blur_max_pixels,
                                4.0,
                                96.0,
                                0,
                                "px",
                                s,
                            );
                        }
                    });
            }
            4 => {
                super::weather::draw(
                    &mut self.ui,
                    dl,
                    &mut settings.visual.ambience,
                    x,
                    top_y,
                    w,
                    card_h,
                    s,
                );
            }
            5 => {
                // Removals & Custom Scope
                self.ui
                    .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Removals", s);
                        ui.checkbox(
                            dl,
                            "Disable scope overlay",
                            &mut settings.visual.viewmodel.remove_scope,
                            s,
                        );
                        ui.checkbox(
                            dl,
                            "Remove flash",
                            &mut settings.visual.viewmodel.remove_flash,
                            s,
                        );
                        if settings.visual.viewmodel.remove_flash {
                            ui.slider_f32(
                                dl,
                                "Max flash alpha##rem",
                                &mut settings.visual.viewmodel.flash_alpha,
                                0.0,
                                255.0,
                                0,
                                "",
                                s,
                            );
                        }
                    });
                self.ui
                    .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Custom Scope", s);
                        let vm = &mut settings.visual.viewmodel;
                        ui.checkbox(dl, "Enable custom scope", &mut vm.custom_scope, s);
                        if vm.custom_scope {
                            ui.combo(
                                dl,
                                "Style##scope",
                                &mut vm.custom_scope_mode,
                                &["Gradient", "Crosshair lines"],
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Gap##scope",
                                &mut vm.custom_scope_gap,
                                0.0,
                                80.0,
                                0,
                                "px",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Length##scope",
                                &mut vm.custom_scope_length,
                                20.0,
                                600.0,
                                0,
                                "px",
                                s,
                            );
                            ui.color_picker(dl, "Scope color", &mut vm.custom_scope_color, s);
                        }
                    });
            }
            7 => {
                self.ui
                    .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Fire areas & grenade prediction", s);
                        ui.checkbox(dl, "Fire area", &mut settings.visual.fire_area, s);
                        if settings.visual.fire_area {
                            ui.color_picker(
                                dl,
                                "Fire area color",
                                &mut settings.visual.fire_area_color,
                                s,
                            );
                        }
                        let gr = &mut settings.visual.grenade;
                        ui.checkbox(dl, "Grenade trajectory", &mut gr.trajectory, s);
                        if gr.trajectory {
                            ui.color_picker(dl, "Trajectory color", &mut gr.trajectory_color, s);
                            ui.checkbox(dl, "Trajectory glow", &mut gr.trajectory_glow, s);
                            ui.slider_f32(
                                dl,
                                "Trajectory width",
                                &mut gr.trajectory_width,
                                0.5,
                                4.0,
                                1,
                                "px",
                                s,
                            );
                        }
                        ui.checkbox(dl, "Grenade warnings", &mut gr.warnings, s);
                        if gr.warnings {
                            ui.slider_f32(
                                dl,
                                "Warning radius",
                                &mut gr.warning_radius,
                                2.0,
                                15.0,
                                1,
                                "m",
                                s,
                            );
                        }
                    });
                self.ui
                    .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Grenade lineups", s);
                        let nh = &mut settings.misc.nade_helper;
                        ui.checkbox(dl, "Nade helper", &mut nh.enabled, s);
                        if nh.enabled {
                            ui.text(
                                dl,
                                &format!("Lineups: {}", crate::movement_ui::nade_status()),
                                s.text_dim,
                                1.0,
                            );
                            if ui.button(dl, "Reload nades", 130.0, 24.0, s) {
                                crate::movement_ui::nade_reload();
                            }
                            ui.checkbox(dl, "Paths", &mut nh.paths, s);
                            ui.checkbox(dl, "Stand markers", &mut nh.stand, s);
                            ui.checkbox(dl, "Aim guides", &mut nh.aim, s);
                            ui.checkbox(dl, "Labels", &mut nh.labels, s);
                            ui.slider_f32(
                                dl,
                                "Max distance",
                                &mut nh.max_distance,
                                5.0,
                                150.0,
                                0,
                                "m",
                                s,
                            );
                            for (i, name) in ["HE", "Flash", "Smoke", "Molotov", "Decoy"]
                                .iter()
                                .enumerate()
                            {
                                ui.checkbox(dl, name, &mut nh.filters[i], s);
                            }
                            ui.popup(dl, "##nh_aim", POPUP_W, 90.0, s, |ui, dl| {
                                movement_binding(ui, dl, "nh_aim", &mut nh.aim_bind, s);
                            });
                        }
                    });
            }
            _ => {
                super::camera::draw(
                    &mut self.ui,
                    dl,
                    &mut settings.visual,
                    x,
                    top_y,
                    w,
                    card_h,
                    s,
                );
            }
        }
    }

    fn draw_misc(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
        sub: usize,
    ) {
        let sub = sub.min(3);
        let top_y = y + 14.0;
        let card_h = (h - 14.0).max(160.0);
        let col_w = ((w - GAP) * 0.5).max(180.0);
        let right_x = x + col_w + GAP;
        let mut settings = state.settings_mut();

        match sub {
            0 => {
                // General movement (neverlose Miscellaneous > General).
                let yandere_config::Settings { misc, combat, .. } = &mut *settings;
                let quick_peek = &mut combat.quickpeek;
                let col3 = ((w - GAP * 2.0) / 3.0).max(170.0);
                let mid_x = x + col3 + GAP;
                let third_x = mid_x + col3 + GAP;
                self.ui
                    .child(dl, x, top_y, col3, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Core Movement", s);
                        ui.checkbox(dl, "Bunnyhop", &mut misc.bhop, s);
                        ui.popup(dl, "##bind_bhop", POPUP_W, 120.0, s, |ui, dl| {
                            movement_binding(ui, dl, "bhop", &mut misc.movement.bhop_bind, s);
                            ui.text(dl, "Prediction: built into bhop", s.text_dim, 0.8);
                        });
                        ui.separator(dl, s);
                        ui.checkbox(dl, "Auto strafe", &mut misc.autostrafe, s);
                        ui.checkbox(dl, "Strafe assist", &mut misc.movement.strafe_assist, s);
                        if misc.autostrafe || misc.movement.strafe_assist {
                            let mut strafe_opts = [
                                misc.movement.last_input_priority,
                                misc.movement.obstacle_avoidance,
                            ];
                            ui.multicombo(
                                dl,
                                "Strafe options##mv",
                                &mut strafe_opts,
                                &["Last input", "Obstacle avoid"],
                                s,
                            );
                            misc.movement.last_input_priority = strafe_opts[0];
                            misc.movement.obstacle_avoidance = strafe_opts[1];
                            ui.slider_f32(
                                dl,
                                "Acceleration##mv",
                                &mut misc.movement.acceleration,
                                0.1,
                                3.0,
                                2,
                                "x",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "Turn boost##mv",
                                &mut misc.movement.turn_boost,
                                0.0,
                                2.0,
                                2,
                                "x",
                                s,
                            );
                        }
                        ui.separator(dl, s);
                        ui.checkbox(dl, "Fast ladder", &mut misc.movement.fast_ladder, s);
                        ui.text(dl, "Movement correction: always on", s.text_dim, 0.85);
                    });
                self.ui
                    .child(dl, mid_x, top_y, col3, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Tech & Binds", s);
                        ui.checkbox(dl, "Jumpbug", &mut misc.movement.jumpbug, s);
                        ui.popup(dl, "##bind_jumpbug", POPUP_W, 90.0, s, |ui, dl| {
                            movement_binding(ui, dl, "jumpbug", &mut misc.movement.jumpbug_bind, s);
                        });
                        ui.checkbox(dl, "Edgejump", &mut misc.movement.edgejump, s);
                        ui.popup(dl, "##bind_edgejump", POPUP_W, 90.0, s, |ui, dl| {
                            movement_binding(
                                ui,
                                dl,
                                "edgejump",
                                &mut misc.movement.edgejump_bind,
                                s,
                            );
                        });
                        ui.checkbox(dl, "Edgestop", &mut misc.movement.edgestop, s);
                        ui.checkbox(dl, "Edgebug", &mut misc.movement.edgebug, s);
                        ui.popup(dl, "##bind_edgebug", POPUP_W, 90.0, s, |ui, dl| {
                            movement_binding(
                                ui,
                                dl,
                                "edgebug",
                                &mut misc.movement.edge_guide_bind,
                                s,
                            );
                        });
                        if misc.movement.edgebug {
                            ui.slider_f32(
                                dl,
                                "Search FOV##eb",
                                &mut misc.movement.edge_fov,
                                30.0,
                                360.0,
                                0,
                                "",
                                s,
                            );
                        }
                        ui.checkbox(dl, "Mini jump", &mut misc.movement.mini_jump, s);
                        ui.separator(dl, s);
                        ui.checkbox(dl, "Pixel surf", &mut misc.movement.pixel_surf, s);
                        ui.text(dl, "Camera view is preserved", s.text_dim, 0.8);
                        ui.popup(dl, "##bind_pixelsurf", POPUP_W, 90.0, s, |ui, dl| {
                            movement_binding(ui, dl, "pixel_surf", &mut misc.movement.surf_bind, s);
                        });
                        ui.checkbox(dl, "Slow walk", &mut misc.movement.slow_walk, s);
                        if misc.movement.slow_walk {
                            ui.slider_f32(
                                dl,
                                "Speed##sw",
                                &mut misc.movement.slow_walk_speed,
                                0.1,
                                0.8,
                                2,
                                "",
                                s,
                            );
                        }
                        ui.popup(dl, "##bind_slowwalk", POPUP_W, 90.0, s, |ui, dl| {
                            movement_binding(
                                ui,
                                dl,
                                "slow_walk",
                                &mut misc.movement.slow_walk_bind,
                                s,
                            );
                        });
                    });
                self.ui
                    .child(dl, third_x, top_y, col3, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Quick Peek", s);
                        ui.checkbox(dl, "Enabled##qp", &mut quick_peek.enabled, s);
                        ui.popup(dl, "##bind_quickpeek", POPUP_W, 96.0, s, |ui, dl| {
                            movement_binding(ui, dl, "quick_peek", &mut quick_peek.bind, s);
                            ui.text(dl, "No bind: always armed", s.text_dim, 0.8);
                        });
                        ui.checkbox(dl, "Retreat on shot", &mut quick_peek.retreat_on_shot, s);
                        ui.checkbox(dl, "Auto stop", &mut quick_peek.auto_stop, s);
                        ui.checkbox(dl, "Duck peek assist", &mut quick_peek.duck_peek, s);
                        ui.color_picker(dl, "Peek color", &mut quick_peek.color, s);
                        ui.color_picker(dl, "Retreat color", &mut quick_peek.retrack_color, s);
                        ui.separator(dl, s);
                        ui.text(dl, "Anchor follows while standing still,", s.text_dim, 0.8);
                        ui.text(dl, "freezes on peek, retreats on shot", s.text_dim, 0.8);
                        ui.text(dl, "or bind release.", s.text_dim, 0.8);
                    });
            }
            1 => {
                // Movement recorder
                self.ui.child(dl, x, top_y, w, card_h, true, s, |ui, dl| {
                    ui.heading(dl, "Movement Recorder", s);
                    let info = crate::movement_ui::info();
                    ui.text(dl, &format!("State: {}", info.status), s.text_dim, 1.0);
                    let btn_w = 110.0;
                    if ui.button(dl, "Record##rec", btn_w, 28.0, s) {
                        crate::movement_ui::action(crate::movement_ui::Action::Record, "", 0);
                    }
                    ui.same_line();
                    if ui.button(dl, "Stop##rec", btn_w, 28.0, s) {
                        crate::movement_ui::action(crate::movement_ui::Action::Stop, "", 0);
                    }
                    ui.same_line();
                    if ui.button(dl, "Play##rec", btn_w, 28.0, s) {
                        crate::movement_ui::action(crate::movement_ui::Action::Play, "", 0);
                    }
                });
            }
            2 => {
                // Interface & HUD
                let s_ref = &mut *settings;
                self.ui
                    .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "Menu", s);
                        let mut layout_idx = match s_ref.menu.layout {
                            MenuLayout::Sidebar => 0,
                            MenuLayout::TopTabs => 1,
                        };
                        if ui.combo(
                            dl,
                            "Layout##menu",
                            &mut layout_idx,
                            &["Sidebar", "Top tabs"],
                            s,
                        ) {
                            s_ref.menu.layout = if layout_idx == 1 {
                                MenuLayout::TopTabs
                            } else {
                                MenuLayout::Sidebar
                            };
                        }
                        ui.color_picker(dl, "Accent color", &mut s_ref.menu.accent, s);
                    });
                self.ui
                    .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                        ui.heading(dl, "HUD", s);
                        let mut hud_opts = [
                            s_ref.visual.hud.binds,
                            s_ref.visual.hud.spectators,
                            s_ref.visual.hud.performance,
                            s_ref.misc.reveal_radar,
                        ];
                        ui.multicombo(
                            dl,
                            "Overlays##hud",
                            &mut hud_opts,
                            &["Keybinds", "Spectators", "Performance", "Reveal radar"],
                            s,
                        );
                        s_ref.visual.hud.binds = hud_opts[0];
                        s_ref.visual.hud.spectators = hud_opts[1];
                        s_ref.visual.hud.performance = hud_opts[2];
                        s_ref.misc.reveal_radar = hud_opts[3];
                    });
            }
            3 => {
                // Config profiles
                drop(settings);
                self.draw_config(dl, state, x, y, w, h, s);
            }
            _ => {}
        }
    }

    fn poll_config(&mut self, state: &GameState) {
        let Some(result) = self.config_task.as_mut().and_then(ConfigTask::poll) else {
            return;
        };
        self.config_task = None;
        match result {
            Ok(ConfigCompletion::Listed(list)) => {
                let prev = self.selected.and_then(|i| self.config_list.get(i)).cloned();
                self.config_list = list;
                self.selected = prev
                    .and_then(|name| self.config_list.iter().position(|n| n == &name))
                    .or_else(|| {
                        let active = state.settings().active_profile.clone();
                        self.config_list.iter().position(|n| n == &active)
                    })
                    .or_else(|| (!self.config_list.is_empty()).then_some(0));
            }
            Ok(ConfigCompletion::Loaded(settings)) => {
                let name = settings.active_profile.clone();
                *state.settings_mut() = *settings;
                self.load_ui_settings(state);
                self.status = format!("Loaded {name}.yd");
            }
            Ok(ConfigCompletion::Saved(name)) => {
                state.settings_mut().active_profile = name.clone();
                self.status = format!("Saved {name}.yd");
                self.need_refresh = true;
            }
            Ok(ConfigCompletion::Deleted(name)) => {
                self.status = format!("Deleted {name}.yd");
                self.selected = None;
                self.need_refresh = true;
            }
            Err(error) => {
                self.status = error;
            }
        }
    }

    fn draw_config(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        if self.need_refresh && self.config_task.is_none() {
            self.need_refresh = false;
            start_config_task(
                &mut self.config_task,
                &mut self.status,
                self.storage.clone(),
                ConfigRequest::List,
            );
        }

        let top_y = y + 14.0;
        let card_h = (h - 14.0).max(160.0);
        let col_w = ((w - GAP) * 0.5).max(180.0);
        let right_x = x + col_w + GAP;
        let active_name = state.settings().active_profile.clone();

        // Left card: profile list & search
        let mut clicked_idx: Option<usize> = None;
        let mut want_refresh = false;
        self.ui
            .child(dl, x, top_y, col_w, card_h, true, s, |ui, dl| {
                ui.text_input(
                    dl,
                    "search##cfg_search",
                    &mut self.search_buf,
                    48,
                    "filter profiles...",
                    s,
                );
                let query = self.search_buf.trim().to_ascii_lowercase();
                let list_x = x + 14.0;
                let list_w = (col_w - 28.0).max(80.0);
                let row_h = 26.0;
                let mut row_y = top_y + 54.0;
                let max_y = top_y + card_h - 46.0;

                for (idx, name) in self.config_list.iter().enumerate() {
                    if !query.is_empty() && !name.to_ascii_lowercase().contains(&query) {
                        continue;
                    }
                    if row_y + row_h > max_y {
                        break;
                    }
                    let selected = self.selected == Some(idx);
                    let hover = !ui.overlay_blocking() && ui.inside(list_x, row_y, list_w, row_h);
                    if selected {
                        dl.rect_rounded(
                            list_x,
                            row_y,
                            list_w,
                            row_h,
                            4.0,
                            [s.accent[0], s.accent[1], s.accent[2], 36],
                        );
                    } else if hover {
                        dl.rect_rounded(list_x, row_y, list_w, row_h, 4.0, s.elevated);
                    }
                    let label = if *name == active_name {
                        format!("{name}  (active)")
                    } else {
                        name.clone()
                    };
                    let col = if selected { s.accent } else { s.text };
                    dl.text(list_x + 10.0, row_y + 6.0, &label, col, 1.0);
                    if hover && ui.mouse_clicked() {
                        clicked_idx = Some(idx);
                    }
                    row_y += row_h + 2.0;
                }

                if ui.button_at(
                    dl,
                    "refresh##cfg_refresh",
                    list_x,
                    top_y + card_h - 36.0,
                    list_w,
                    26.0,
                    s,
                ) {
                    want_refresh = true;
                }
            });
        if let Some(idx) = clicked_idx {
            self.selected = Some(idx);
            self.confirm_delete = false;
            self.confirm_reset = false;
        }
        if want_refresh && self.config_task.is_none() {
            self.need_refresh = true;
        }

        // Right card: create / load / save / reset / delete
        let mut action: Option<u8> = None;
        self.ui
            .child(dl, right_x, top_y, col_w, card_h, true, s, |ui, dl| {
                let inner_w = (col_w - 28.0).max(120.0);
                ui.text(dl, &format!("Active: {active_name}.yd"), s.text, 1.0);
                if !self.status.is_empty() {
                    ui.text(dl, &self.status, s.text_dim, 1.0);
                }
                ui.text_input(
                    dl,
                    "new profile##cfg_create",
                    &mut self.create_buf,
                    48,
                    "profile name...",
                    s,
                );
                if ui.button(dl, "create##cfg_create_btn", inner_w, 28.0, s) {
                    action = Some(1);
                }
                let btn_w = ((inner_w - 8.0) * 0.5).max(56.0);
                let btn_h = 28.0;
                if ui.button(dl, "load##cfg_load", btn_w, btn_h, s) {
                    action = Some(2);
                }
                ui.same_line();
                if ui.button(dl, "save##cfg_save", btn_w, btn_h, s) {
                    action = Some(3);
                }
                let reset_label = if self.confirm_reset {
                    "confirm reset##cfg_reset"
                } else {
                    "reset##cfg_reset"
                };
                if ui.button(dl, reset_label, btn_w, btn_h, s) {
                    action = Some(4);
                }
                ui.same_line();
                let del_label = if self.confirm_delete {
                    "confirm delete##cfg_del"
                } else {
                    "delete##cfg_del"
                };
                if ui.button(dl, del_label, btn_w, btn_h, s) {
                    action = Some(5);
                }
            });

        if self.config_task.is_some() {
            return;
        }
        match action {
            Some(1) => {
                let name = self.create_buf.trim().to_owned();
                if !Storage::validate_name(&name) {
                    self.status = "Invalid profile name".into();
                } else {
                    let mut snapshot = state.settings().clone();
                    snapshot.active_profile = name.clone();
                    self.create_buf.clear();
                    self.confirm_delete = false;
                    self.confirm_reset = false;
                    start_config_task(
                        &mut self.config_task,
                        &mut self.status,
                        self.storage.clone(),
                        ConfigRequest::Save(name, Box::new(snapshot)),
                    );
                }
            }
            Some(2) => {
                if let Some(name) = self.selected.and_then(|i| self.config_list.get(i)).cloned() {
                    self.confirm_delete = false;
                    self.confirm_reset = false;
                    start_config_task(
                        &mut self.config_task,
                        &mut self.status,
                        self.storage.clone(),
                        ConfigRequest::Load(name),
                    );
                } else {
                    self.status = "Select a profile first".into();
                }
            }
            Some(3) => {
                let name = self
                    .selected
                    .and_then(|i| self.config_list.get(i))
                    .cloned()
                    .unwrap_or_else(|| active_name.clone());
                if !Storage::validate_name(&name) {
                    self.status = "Invalid profile name".into();
                } else {
                    let mut snapshot = state.settings().clone();
                    snapshot.active_profile = name.clone();
                    self.confirm_delete = false;
                    self.confirm_reset = false;
                    start_config_task(
                        &mut self.config_task,
                        &mut self.status,
                        self.storage.clone(),
                        ConfigRequest::Save(name, Box::new(snapshot)),
                    );
                }
            }
            Some(4) => {
                if self.confirm_reset {
                    let mut defaults = yandere_config::Settings::default();
                    defaults.active_profile = DEFAULT_PROFILE.to_owned();
                    *state.settings_mut() = defaults;
                    self.load_ui_settings(state);
                    self.status = format!("Defaults restored ({DEFAULT_PROFILE}.yd)");
                    self.confirm_reset = false;
                } else {
                    self.confirm_reset = true;
                    self.confirm_delete = false;
                }
            }
            Some(5) => {
                if let Some(name) = self.selected.and_then(|i| self.config_list.get(i)).cloned() {
                    if self.confirm_delete {
                        self.confirm_delete = false;
                        start_config_task(
                            &mut self.config_task,
                            &mut self.status,
                            self.storage.clone(),
                            ConfigRequest::Delete(name),
                        );
                    } else {
                        self.confirm_delete = true;
                        self.confirm_reset = false;
                    }
                } else {
                    self.status = "Select a profile first".into();
                }
            }
            _ => {}
        }
    }
}

/// Advances a row-based skin list scroll offset by normalized wheel notches
/// (`+1.0` = one detent up, `-1.0` = one detent down) and clamps to valid bounds.
fn step_skin_scroll(
    current: usize,
    wheel_notches: f32,
    total_rows: usize,
    visible_rows: usize,
) -> usize {
    let max_scroll = total_rows.saturating_sub(visible_rows);
    let clamped = current.min(max_scroll);
    if !wheel_notches.is_finite() || wheel_notches == 0.0 {
        return clamped;
    }
    let delta = wheel_notches.round() as isize;
    (clamped as isize - delta).clamp(0, max_scroll as isize) as usize
}

#[cfg(test)]
mod scroll_tests {
    use super::*;

    #[test]
    fn skin_scroll_steps_one_row_per_notch_and_clamps() {
        // 10 total rows, 2 visible => max_scroll = 8.
        let s1 = step_skin_scroll(0, -1.0, 10, 2);
        assert_eq!(s1, 1);
        let s2 = step_skin_scroll(s1, -1.0, 10, 2);
        assert_eq!(s2, 2);
        let s3 = step_skin_scroll(s2, 1.0, 10, 2);
        assert_eq!(s3, 1);
        // Clamps at top and bottom without wrapping.
        assert_eq!(step_skin_scroll(0, 5.0, 10, 2), 0);
        assert_eq!(step_skin_scroll(7, -5.0, 10, 2), 8);
        // Filter/search shrinking the list clamps scroll safely.
        assert_eq!(step_skin_scroll(8, 0.0, 3, 2), 1);
        assert_eq!(step_skin_scroll(8, 0.0, 1, 2), 0);
    }
}

#[cfg(test)]
mod local_model_tests {
    use super::*;

    #[test]
    fn compiled_model_stem_accepts_only_the_vmdl_c_suffix() {
        assert_eq!(compiled_model_stem("cj.vmdl_c"), Some("cj"));
        // Case-insensitive suffix; the stem keeps its original case.
        assert_eq!(compiled_model_stem("CJ.VMDL_C"), Some("CJ"));
        assert_eq!(
            compiled_model_stem("cj_nohitbox.vmdl_c"),
            Some("cj_nohitbox")
        );
        // Not compiled models: different tag, no `_c`, or the bare extension.
        assert_eq!(compiled_model_stem("cj.vtex_c"), None);
        assert_eq!(compiled_model_stem("cj.vmdl"), None);
        assert_eq!(compiled_model_stem("vmdl_c"), None);
        assert_eq!(compiled_model_stem(""), None);
    }
}

fn available_skyboxes() -> Vec<String> {
    let mut items: Vec<String> = yandere_config::settings::SKYBOX_NAMES
        .iter()
        .map(|&name| name.to_owned())
        .collect();
    let local = yandere_config::settings::local_skyboxes();
    static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        crate::trace(&format!("skybox scan: {} local .vtex_c", local.len()));
    }
    items.extend(local.iter().map(|(label, _)| label.clone()));
    items.push("Local .vtex_c".to_owned());
    items
}

/// Stem fragments that mark non-equipable compiled variants (celerity scan).
const FRAGMENT_MARKERS: [&str; 8] = [
    "nohitbox",
    "no_hitbox",
    "nohbox",
    "hitbox",
    "cloth",
    "swim",
    "prefab",
    "arm",
];

/// File name of a compiled model (`x.vmdl_c`) -> its equipable stem (`x`).
/// Matches the full name because `Path::extension` would split `x.vmdl_c` at
/// the final dot (yielding `c`) and never report a `vmdl_c` extension.
fn compiled_model_stem(file_name: &str) -> Option<&str> {
    let split = file_name.len().checked_sub(".vmdl_c".len())?;
    let stem = file_name.get(..split)?;
    file_name
        .get(split..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(".vmdl_c"))
        .then_some(stem)
}

/// Cached local agent model list, rescanned at most every 2 seconds.
type LocalModelCache = parking_lot::Mutex<(Option<std::time::Instant>, Vec<(String, String)>)>;

fn local_models() -> Vec<(String, String)> {
    static MODELS: std::sync::OnceLock<LocalModelCache> = std::sync::OnceLock::new();
    let cell = MODELS.get_or_init(|| parking_lot::Mutex::new((None, Vec::new())));
    let mut guard = cell.lock();
    if guard
        .0
        .is_none_or(|since| since.elapsed() >= std::time::Duration::from_secs(2))
    {
        guard.1 = scan_local_models();
        guard.0 = Some(std::time::Instant::now());
        static LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            crate::trace(&format!("model scan: {} local .vmdl_c", guard.1.len()));
        }
    }
    guard.1.clone()
}

/// The game's `csgo/characters/models` folder, resolved inside the running
/// game's install directory.
fn game_characters_root() -> Option<std::path::PathBuf> {
    let root = yandere_config::settings::game_csgo_root()?.join("characters\\models");
    root.is_dir().then_some(root)
}

fn scan_local_models() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(root) = game_characters_root() else {
        return out;
    };
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            let Some(stem) = compiled_model_stem(name) else {
                continue;
            };
            let lowered = stem.to_ascii_lowercase();
            if lowered.is_empty()
                || lowered.as_bytes()[0].is_ascii_digit()
                || FRAGMENT_MARKERS
                    .iter()
                    .any(|marker| lowered.contains(marker))
            {
                continue;
            }
            let full = path.to_string_lossy().replace('\\', "/");
            let Some(start) = full.find("characters/") else {
                continue;
            };
            // Resource name: compiled `_c` suffix dropped, `.../x.vmdl_c` -> `.../x.vmdl`.
            let rel = &full[start..full.len() - 2];
            out.push((stem.to_owned(), rel.to_owned()));
        }
    }
    walk(&root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn start_config_task(
    task: &mut Option<ConfigTask>,
    status: &mut String,
    storage: Storage,
    request: ConfigRequest,
) {
    if task.is_some() {
        return;
    }
    match ConfigTask::start(storage, request) {
        Ok(started) => {
            *task = Some(started);
            *status = "Working...".into();
        }
        Err(error) => *status = error,
    }
}
