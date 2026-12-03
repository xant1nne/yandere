// Config block: 1:1 визуальный порт C++ меню (core, ragebot, legitbot, player+ESP preview, world, skins, misc, config).
use crate::draw::{Color, DrawList};
use crate::preview::EspPreviewState;
use crate::ui::{Style, Ui, ITEM_SPACING_X, POPUP_W, WIDGET_ROUNDING};
use std::sync::atomic::{AtomicBool, Ordering};
use yandere_config::constants::DEFAULT_PROFILE;
use yandere_config::settings::{has_flag, EspPlayerSettings, MenuLayout};
use yandere_config::storage::Storage;
use yandere_config::ui_state::{
    ChamsCfg, ChamsLayer, ExtendedUiState, PlayerOverlayCfg, SkinItem, CATALOG_ITEMS,
};
use yandere_core::input::CursorController;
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
const MOVEMENT_BIND_KEYS: &[u16] = &[0, 0x20, 0x10, 0x11, 0x12, 0x05, 0x06, 0x56, 0x43, 0x46];
const MOVEMENT_BIND_NAMES: &[&str] = &[
    "None", "Space", "Shift", "Ctrl", "Alt", "Mouse4", "Mouse5", "V", "C", "F",
];

fn movement_binding(
    ui: &mut Ui,
    dl: &mut DrawList,
    bind: &mut yandere_config::settings::MovementBind,
    s: &Style,
) {
    let mut selected = MOVEMENT_BIND_KEYS
        .iter()
        .position(|&key| key == bind.key)
        .unwrap_or(0);
    if ui.combo(
        dl,
        "key##movement_bind",
        &mut selected,
        MOVEMENT_BIND_NAMES,
        s,
    ) {
        bind.key = MOVEMENT_BIND_KEYS[selected.min(MOVEMENT_BIND_KEYS.len() - 1)];
    }
    ui.combo(
        dl,
        "mode##movement_bind",
        &mut bind.mode,
        &["Always", "Hold", "Toggle"],
        s,
    );
}
const DEFAULT_W: f32 = 1000.0;
const DEFAULT_H: f32 = 620.0;

/// Новый сайдбар: только навигация, без выдуманных функций.
const NEW_SIDEBAR_W: f32 = 184.0;
const PREVIEW_TAB: usize = 2;
const CONFIG_TAB: usize = 6;
const NEW_TABS: [&str; 7] = [
    "Ragebot", "Legitbot", "Players", "Visuals", "Skins", "Misc", "Config",
];

static MENU_OPEN: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
mod panel_tests {
    use super::*;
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
    fn both_navigation_layouts_reach_legit_and_dispatch_its_panel() {
        let state = GameState::new();
        let mut menu = Menu::new();
        let mut list = DrawList::new();
        let style = Style::new(state.settings().menu.accent);
        list.begin(1280.0, 720.0);
        menu.ui.test_pointer(200.0, HEADER_H + 14.0, true, 0.0);
        menu.draw_top_navigation(&mut list, 0.0, 0.0, 1000.0, &style);
        assert_eq!(menu.tab, 1);
        menu.tab = 5;
        menu.ui
            .test_pointer(50.0, HEADER_H + 18.0 + 34.0 + 8.0, true, 0.0);
        menu.draw_sidebar_v2(&mut list, 0.0, 0.0, 620.0, &style);
        assert_eq!(menu.tab, 1);
        state.settings_mut().combat.legit.groups.clear();
        menu.ui.test_pointer(-100.0, -100.0, false, 0.0);
        menu.draw_content_v2(&mut list, &state, 0.0, 0.0, 1000.0, 620.0, &style);
        assert_eq!(state.settings().combat.legit.groups.len(), 6);
    }

    #[test]
    fn combat_panels_repair_script_supplied_empty_group_vectors() {
        let state = GameState::new();
        let mut menu = Menu::new();
        let mut list = DrawList::new();
        let style = Style::new(state.settings().menu.accent);
        {
            let mut settings = state.settings_mut();
            settings.combat.ragebot.groups.clear();
            settings.combat.ragebot.weapon_group = usize::MAX;
        }
        list.begin(1280.0, 720.0);
        menu.draw_ragebot(&mut list, &state, 100.0, 100.0, 640.0, 460.0, &style);
        {
            let mut settings = state.settings_mut();
            settings.combat.legit.groups.clear();
            settings.combat.legit.weapons = usize::MAX;
        }
        list.begin(1280.0, 720.0);
        menu.draw_legitbot(&mut list, &state, 100.0, 100.0, 640.0, 460.0, &style);
        assert_eq!(
            state.settings().combat.legit.groups.len(),
            yandere_config::settings::WEAPON_GROUP_COUNT
        );
    }

    #[test]
    fn inventory_browse_apply_and_back_are_separate_actions() {
        let state = GameState::new();
        let mut menu = Menu::new();
        menu.tab = 4;
        menu.subtab = 0;
        let mut list = DrawList::new();
        let style = Style::new([120, 180, 255, 255]);
        let original = state.settings().skins.applied.len();
        list.begin(1280.0, 720.0);
        menu.ui.test_pointer(-100.0, -100.0, false, 0.0);
        menu.draw_skins_real(&mut list, &state, 100.0, 100.0, 640.0, 480.0, &style);
        assert!(menu.ext.skins_browsing.is_none());
        assert!(crate::skin_inspect::request().is_none());
        list.begin(1280.0, 720.0);
        menu.ui.test_pointer(300.0, 150.0, true, 0.0);
        menu.draw_skins_real(&mut list, &state, 100.0, 100.0, 640.0, 480.0, &style);
        assert!(menu.ext.skins_browsing.is_some());
        assert_eq!(state.settings().skins.applied.len(), original);
        list.begin(1280.0, 720.0);
        menu.ui.test_pointer(680.0, 555.0, true, 0.0);
        menu.draw_skins_real(&mut list, &state, 100.0, 100.0, 640.0, 480.0, &style);
        assert!(state.settings().skins.enabled);
        assert!(state
            .settings()
            .skins
            .applied
            .iter()
            .any(|c| c.def_index == menu.skin_draft.def_index));
        assert!(state.settings().misc.allow_writes);
        list.begin(1280.0, 720.0);
        menu.ui.test_pointer(122.0, 118.0, true, 0.0);
        menu.draw_skins_real(&mut list, &state, 100.0, 100.0, 640.0, 480.0, &style);
        assert!(menu.ext.skins_browsing.is_none());
    }

    #[test]
    fn inactive_ui_mirror_cannot_revert_direct_controls() {
        let state = GameState::new();
        let mut menu = Menu::new();
        menu.tab = 5;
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

    #[test]
    fn visual_subtabs_and_misc_render_controls() {
        let state = GameState::new();
        let mut menu = Menu::new();
        let style = Style::new([120, 180, 255, 255]);
        let mut list = DrawList::new();
        let mut counts = Vec::new();
        for subtab in 0..3 {
            menu.subtab = subtab;
            list.begin(1280.0, 720.0);
            menu.draw_visuals_real(&mut list, &state, 100.0, 100.0, 640.0, 460.0, &style);
            counts.push(list.vertices().len());
        }
        assert_ne!(counts[0], counts[1]);
        assert_ne!(counts[1], counts[2]);
        assert_ne!(counts[0], counts[2]);
        assert_eq!(SUBTABS[5], &["movement"]);
        menu.subtab = 0;
        list.begin(1280.0, 720.0);
        menu.draw_misc_real(&mut list, &state, 100.0, 100.0, 640.0, 460.0, &style);
        assert!(!list.vertices().is_empty());
    }
}

pub fn is_menu_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed)
}
const PAGE_TITLES: [&str; 7] = [
    "Ragebot",
    "Legitbot",
    "Players",
    "World",
    "Skins",
    "Miscellaneous",
    "Configuration",
];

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
    ui.checkbox(dl, "Hide on-shot (experimental)", &mut cfg.hide_shots, s);
    if cfg.hide_shots {
        ui.text(dl, "Silent Rage; indexed shots only", s.text_dim, 0.8);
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
}
const BOX_STYLES: [&str; 2] = ["full", "cornered"];
const DISPLAY_TYPES: [&str; 3] = ["text", "icon", "text + icon"];
const FLAG_NAMES: [&str; 5] = ["distance", "money", "armor", "scoped", "bomb"];
const ITEM_GROUPS: [&str; 6] = ["pistols", "smgs", "rifles", "snipers", "heavy", "grenades"];
const WEATHER_TYPES: [&str; 3] = ["snow", "rain", "stars"];
const WORLD_MATERIAL_TYPES: [&str; 3] = ["Flat", "Plastic", "Metallic"];

const RARITY_COLORS: [Color; 8] = [[138, 138, 138, 255]; 8];

const SUBTABS: [&[&str]; 7] = [
    &["aimbot"],
    &["aimbot"],
    &["enemies", "allies"],
    &["esp", "scene", "weather"],
    &["guns", "knives", "gloves", "agents"],
    &["movement"],
    &["general"],
];

pub struct Menu {
    open: bool,
    top_nav: bool,
    tab: usize,
    subtab: usize,
    ui: Ui,
    cursor: CursorController,
    storage: Storage,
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

/// Copies the Celerity-style target config into the Players-tab control mirror.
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

/// Writes the Players-tab controls back into the typed Celerity config.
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
impl Menu {
    pub fn new() -> Self {
        Self {
            // Меню открыто при старте, как в оригинальном C++ xdraw-меню.
            // INSERT по-прежнему переключает его в рантайме.
            open: true,
            top_nav: true,
            tab: 5,
            subtab: 0,
            ui: Ui::new(),
            cursor: CursorController::new(),
            storage: Storage::new(yandere_config::storage::default_dir()),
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
            crate::skin_inspect::park();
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
        // Celerity-style per-target configs below are the source of truth for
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
        if self.tab == PREVIEW_TAB {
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
        if self.tab == 3 {
            settings.visual.fire_area = ext.fire_area;
            settings.visual.fire_area_color = ext.fire_area_col;
            settings.visual.items.groups = ext.item_esp.to_vec();
            let settings_ref = &mut *settings;
            let ambience = &mut settings_ref.visual.ambience;
            ambience.world_material = ext.world_mat;
            ambience.world_material_type = ext.world_mat_type.min(WORLD_MATERIAL_TYPES.len() - 1);
            ambience.world_material_color = ext.world_mat_col;
            ambience.world_color = ext.world_color;
            ambience.world_color_tint = ext.world_col;
            ambience.remove_3d_skybox = ext.remove_3d_skybox;
            ambience.remove_skybox_fog = ext.remove_skybox_fog;
            ambience.weather_on = ext.weather_on;
            ambience.weather = ext.weather_type;
            ambience.weather_color = ext.weather_col;
        }
    }

    pub fn frame(&mut self, dl: &mut DrawList, state: &GameState, screen_w: f32, screen_h: f32) {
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
        if !self.open || self.tab != 4 {
            crate::skin_inspect::park();
            crate::item_preview::clear_request();
            self.skin_dragging = false;
        }
        self.load_ui_settings(state);
        let previous_hud_pos = self.ext.hud_pos;
        self.draw_hud_widgets(dl, state, screen_w, screen_h);
        if self.ext.hud_pos != previous_hud_pos {
            state.settings_mut().ui.hud_pos = self.ext.hud_pos;
        }
        if !self.open || self.tab != PREVIEW_TAB {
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
        let (mut mx, mut my, mw, mh, accent) = {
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
                [213, 112, 157, 255]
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
        if self.tab == PREVIEW_TAB && screen_w >= mw + 356.0 {
            let fits_right = mx + mw + 332.0 <= screen_w - 8.0;
            let fits_left = mx >= 340.0;
            if !fits_right && !fits_left {
                mx = ((screen_w - mw - 332.0) * 0.5).max(8.0);
            }
        }
        {
            let mut s = state.settings_mut();
            s.menu.x = mx;
            s.menu.y = my;
            s.menu.w = mw;
            s.menu.h = mh;
        }
        self.menu_rect = (mx, my, mw, mh);

        if self.tab >= NEW_TABS.len() {
            self.tab = 2;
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
        self.preview.set_enemy(self.subtab == 0);
        self.preview.sync_settings(state);

        // Панель ESP открывается только на вкладке Players.
        if self.tab == PREVIEW_TAB {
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
        self.commit_ui_settings(state);
    }

    fn draw_top_navigation(&mut self, dl: &mut DrawList, mx: f32, my: f32, mw: f32, s: &Style) {
        let tabs = [0, 1, 2, 3, 4, 5, 6];
        let width = ((mw - 32.0) / tabs.len() as f32).max(1.0);
        let mut x = mx + 16.0;
        let y = my + HEADER_H;
        for idx in tabs {
            let label = NEW_TABS[idx];
            let label_x = x + (width - dl.text_width(label, 1.0)) * 0.5;
            let selected = self.tab == idx;
            if selected {
                dl.rect(x, y + 42.0, width, 2.0, s.accent);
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
                self.tab = idx;
                self.subtab = 0;
                self.ext.skins_browsing = None;
                crate::skin_inspect::park();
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
        for (slot, idx) in [0, 1, 2, 3, 4, 5, 6].into_iter().enumerate() {
            let y = my + HEADER_H + 18.0 + slot as f32 * 34.0;
            if y + 30.0 > my + mh {
                break;
            }
            let selected = self.tab == idx;
            if selected {
                dl.rect(x, y + 5.0, 2.0, 20.0, s.accent);
            }
            dl.text(
                x + 14.0,
                y + 8.0,
                NEW_TABS[idx],
                if selected { s.accent } else { s.text_dim },
                1.0,
            );
            if self.ui.inside(x, y, width, 30.0) && self.ui.mouse_clicked() {
                self.tab = idx;
                self.subtab = 0;
                self.ext.skins_browsing = None;
                crate::skin_inspect::park();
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

        if self.tab == CONFIG_TAB {
            self.draw_config(dl, state, x, y, w, h, s);
            return;
        }
        if self.tab == 5 {
            self.draw_misc_real(dl, state, x, y, w, h, s);
            return;
        }
        if self.tab <= 5 {
            self.draw_top_bar(dl, x, y, w, s);
            let content_y = y + SUBTAB_BAR_H;
            let content_h = (h - SUBTAB_BAR_H).max(80.0);
            match self.tab {
                0 => self.draw_ragebot(dl, state, x, content_y, w, content_h, s),
                1 => self.draw_legitbot(dl, state, x, content_y, w, content_h, s),
                PREVIEW_TAB => {
                    self.draw_esp_real(dl, state, x, content_y, w, content_h, s);
                }
                3 => self.draw_visuals_real(dl, state, x, content_y, w, content_h, s),
                4 => self.draw_skins_real(dl, state, x, content_y, w, content_h, s),
                5 => self.draw_misc_real(dl, state, x, content_y, w, content_h, s),
                _ => {}
            }
            return;
        }
        let title = NEW_TABS[self.tab.min(NEW_TABS.len() - 1)];
        dl.text(x + 18.0, y + 16.0, title, s.text, 1.0);
        dl.line(x + 18.0, y + 38.0, x + w - 18.0, y + 38.0, 1.0, s.border);
        let empty = if self.tab == PREVIEW_TAB {
            "ESP preview opens on the right"
        } else {
            "No features available yet"
        };
        let tw = dl.text_width(empty, 1.0);
        dl.text(
            x + (w - tw) * 0.5,
            y + h * 0.5 - 8.0,
            empty,
            s.text_dim,
            1.0,
        );
    }

    /// Active ESP controls and native chams settings (written directly).
    fn draw_esp_real(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let mut settings = state.settings_mut();
        let chams = &mut settings.visual.chams;
        chams.ragdoll.resize_with(3, Default::default);
        let selected = &mut self.chams_target;
        let subtab = self.subtab.min(1);
        let ov = &mut self.ext.overlays[subtab];
        let col_w = ((w - GAP) * 0.5).max(160.0);
        let right_x = x + col_w + GAP;
        self.ui.child(dl, x, y, col_w, h, true, s, |ui, dl| {
            ui.text(
                dl,
                if subtab == 0 { "Enemies" } else { "Allies" },
                s.text_dim,
                1.0,
            );
            ui.separator(dl, s);
            ui.checkbox(dl, "enable", &mut ov.enabled, s);
            ui.checkbox(dl, "box", &mut ov.box_on, s);
            ui.popup(dl, "##box_popup_real", POPUP_W, 124.0, s, |ui, dl| {
                ui.combo(dl, "style##box_real", &mut ov.box_style, &BOX_STYLES, s);
                ui.slider_f32(
                    dl,
                    "corner length##real",
                    &mut ov.corner_len,
                    0.05,
                    0.5,
                    2,
                    "",
                    s,
                );
                ui.color_picker(dl, "color##box_real", &mut ov.box_color, s);
            });
            ui.checkbox(dl, "skeleton", &mut ov.skel_on, s);
            ui.popup(dl, "##skel_popup_real", POPUP_W, 56.0, s, |ui, dl| {
                ui.color_picker(dl, "visible color##skel_real", &mut ov.skel_vis, s);
            });
            ui.checkbox(dl, "health bar", &mut ov.health.enabled, s);
            ui.popup(dl, "##hp_popup_real", POPUP_W, 124.0, s, |ui, dl| {
                ui.checkbox(dl, "gradient##hp_real", &mut ov.health.gradient, s);
                ui.checkbox(dl, "show value##hp_real", &mut ov.health.show_value, s);
                ui.color_picker(dl, "full color##hp_real", &mut ov.health.full_color, s);
                ui.color_picker(dl, "low color##hp_real", &mut ov.health.low_color, s);
            });
            ui.checkbox(dl, "name", &mut ov.name_on, s);
            ui.popup(dl, "##name_popup_real", POPUP_W, 56.0, s, |ui, dl| {
                ui.color_picker(dl, "color##name_real", &mut ov.name_color, s);
            });
        });
        self.ui.child(dl, right_x, y, col_w, h, true, s, |ui, dl| {
            ui.heading(dl, "Weapon & Extras", s);
            ui.separator(dl, s);
            ui.checkbox(dl, "weapon", &mut ov.weapon_on, s);
            ui.popup(dl, "##wep_popup_real", POPUP_W, 56.0, s, |ui, dl| {
                ui.combo(
                    dl,
                    "display##player_weapon",
                    &mut ov.weapon_display,
                    &DISPLAY_TYPES,
                    s,
                );
                ui.color_picker(dl, "text color##wep_real", &mut ov.weapon_text, s);
            });
            ui.checkbox(dl, "ammo bar", &mut ov.ammo.enabled, s);
            ui.popup(
                dl,
                "##ammo_popup_right_real",
                POPUP_W,
                124.0,
                s,
                |ui, dl| {
                    ui.checkbox(dl, "gradient##ammo_right_real", &mut ov.ammo.gradient, s);
                    ui.checkbox(
                        dl,
                        "show value##ammo_right_real",
                        &mut ov.ammo.show_value,
                        s,
                    );
                    ui.color_picker(
                        dl,
                        "full color##ammo_right_real",
                        &mut ov.ammo.full_color,
                        s,
                    );
                    ui.color_picker(dl, "low color##ammo_right_real", &mut ov.ammo.low_color, s);
                },
            );
            ui.checkbox(dl, "flags", &mut ov.flags_on, s);
            ui.popup(dl, "##flags_popup_real", POPUP_W, 110.0, s, |ui, dl| {
                ui.multicombo(dl, "flags##mc_real", &mut ov.flags, &FLAG_NAMES, s);
                ui.color_picker(dl, "color##flags_real", &mut ov.flags_color, s);
            });
            ui.separator(dl, s);
            ui.heading(dl, "Chams", s);
            ui.combo(
                dl,
                "target##chams",
                selected,
                &[
                    "Enemy",
                    "Team",
                    "Local",
                    "Viewmodel weapon",
                    "Arms",
                    "Enemy ragdoll",
                    "Team ragdoll",
                    "Local ragdoll",
                ],
                s,
            );
            let preset = match (*selected).min(7) {
                0 => &mut chams.enemy,
                1 => &mut chams.team,
                2 => &mut chams.local,
                3 => &mut chams.weapon,
                4 => &mut chams.arms,
                i => &mut chams.ragdoll[i - 5],
            };
            ui.checkbox(dl, "enabled##chams", &mut preset.enabled, s);
            for (name, layer) in [
                ("secondary", &mut preset.secondary),
                ("primary", &mut preset.primary),
                ("overlay", &mut preset.overlay),
            ] {
                ui.checkbox(dl, &format!("{name}##chams"), &mut layer.enabled, s);
                ui.popup(
                    dl,
                    &format!("##chams_{name}"),
                    POPUP_W,
                    100.0,
                    s,
                    |ui, dl| {
                        ui.combo(
                            dl,
                            &format!("material##chams_{name}"),
                            &mut layer.material,
                            &yandere_resources::CHAM_MATERIALS,
                            s,
                        );
                        ui.color_picker(dl, &format!("color##chams_{name}"), &mut layer.color, s);
                    },
                );
            }
            ui.text(
                dl,
                "Through-wall materials are marked (iz).",
                s.text_dim,
                0.85,
            );
        });
    }

    /// Only controls with a real backend: read-only fire hull, guarded world
    /// tint, branch-safe removal hooks, and confirmed engine cvars.
    fn draw_visuals_real(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let subtab = self.subtab.min(2);
        let mut settings = state.settings_mut();
        let settings_ref = &mut *settings;
        let surface = &mut settings_ref.combat.penetration_crosshair;
        let visual = &mut settings_ref.visual;
        let ambience = &mut visual.ambience;
        let items = &mut visual.items;
        let pp = &mut settings_ref.postprocess;
        if subtab == 0 {
            let col_w = ((w - GAP) * 0.5).max(160.0);
            let right_x = x + col_w + GAP;
            self.ui
                .child(dl, x, y, col_w, h.min(460.0), true, s, |ui, dl| {
                    ui.heading(dl, "World ESP", s);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "Penetration surface marker", &mut surface.enabled, s);
                    ui.checkbox(dl, "Custom scope", &mut visual.viewmodel.custom_scope, s);
                    if visual.viewmodel.custom_scope {
                        ui.slider_f32(
                            dl,
                            "scope gap",
                            &mut visual.viewmodel.custom_scope_gap,
                            0.0,
                            60.0,
                            0,
                            " px",
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "scope length",
                            &mut visual.viewmodel.custom_scope_length,
                            40.0,
                            400.0,
                            0,
                            " px",
                            s,
                        );
                        ui.color_picker(
                            dl,
                            "scope color##scope",
                            &mut visual.viewmodel.custom_scope_color,
                            s,
                        );
                    }
                    ui.checkbox(dl, "dropped weapons", &mut items.enabled, s);
                    if items.enabled {
                        ui.multicombo(
                            dl,
                            "groups##world_items",
                            &mut self.ext.item_esp,
                            &ITEM_GROUPS,
                            s,
                        );
                        ui.combo(
                            dl,
                            "display##world_items",
                            &mut items.display,
                            &DISPLAY_TYPES,
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "distance##world_items",
                            &mut items.max_distance,
                            1.0,
                            100.0,
                            0,
                            " m",
                            s,
                        );
                        ui.color_picker(dl, "color##world_items", &mut items.color, s);
                    }
                    ui.checkbox(dl, "fire area", &mut self.ext.fire_area, s);
                    ui.popup(dl, "##fire_area_real", POPUP_W, 56.0, s, |ui, dl| {
                        ui.color_picker(dl, "color##fire_real", &mut self.ext.fire_area_col, s);
                    });
                });
            self.ui
                .child(dl, right_x, y, col_w, h.min(460.0), true, s, |ui, dl| {
                    ui.heading(dl, "Removals & Local", s);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "reduce smoke effects", &mut ambience.smoke_removal, s);
                    ui.checkbox(dl, "remove 3d skybox", &mut self.ext.remove_3d_skybox, s);
                    ui.checkbox(dl, "remove skybox fog", &mut self.ext.remove_skybox_fog, s);
                    ui.separator(dl, s);
                    ui.text(
                        dl,
                        "Flash and recoil removals stay hidden until a backend is wired.",
                        s.text_dim,
                        0.85,
                    );
                });
        } else if subtab == 1 {
            let col_gap = 10.0;
            let col_w = ((w - col_gap) * 0.5).max(160.0);
            let card_h = h.min(480.0);
            const PP_PRESETS: [&str; 9] = [
                "Custom",
                "Competitive",
                "Vibrant",
                "Cinematic",
                "High Contrast",
                "Cold",
                "Warm",
                "Night Vision",
                "Desaturated",
            ];
            // Left card: Ambience (NVIDIA App Filters + Internal Motion Blur)
            self.ui.child(dl, x, y, col_w, card_h, true, s, |ui, dl| {
                ui.heading(dl, "Ambience", s);
                ui.separator(dl, s);
                ui.checkbox(dl, "enable ambience##pp", &mut pp.enabled, s);
                ui.checkbox(dl, "motion blur##pp", &mut pp.motion_blur, s);
                if pp.motion_blur {
                    ui.slider_f32(
                        dl,
                        "blur strength##pp",
                        &mut pp.motion_blur_strength,
                        0.0,
                        2.0,
                        2,
                        "",
                        s,
                    );
                    ui.checkbox(dl, "forward blur##pp", &mut pp.motion_blur_forward, s);
                }
                if pp.enabled {
                    let mut preset_idx = pp.preset.min(PP_PRESETS.len() - 1);
                    if ui.combo(dl, "look preset##pp", &mut preset_idx, &PP_PRESETS, s) {
                        pp.apply_preset(preset_idx);
                    }
                    ui.separator(dl, s);
                    ui.heading(dl, "Color", s);
                    ui.color_picker(dl, "tint color##pp", &mut pp.world_tint, s);
                    ui.slider_f32(
                        dl,
                        "tint intensity##pp",
                        &mut pp.world_tint_strength,
                        0.0,
                        1.0,
                        2,
                        "",
                        s,
                    );
                    ui.slider_f32(
                        dl,
                        "temperature##pp",
                        &mut pp.temperature,
                        -1.0,
                        1.0,
                        2,
                        "",
                        s,
                    );
                    ui.slider_f32(dl, "tint##pp", &mut pp.tint, -1.0, 1.0, 2, "", s);
                    ui.slider_f32(dl, "vibrance##pp", &mut pp.vibrance, -1.0, 1.0, 2, "", s);
                    ui.slider_f32(dl, "saturation##pp", &mut pp.saturation, 0.0, 2.0, 2, "", s);
                    ui.separator(dl, s);
                    ui.heading(dl, "Brightness / Contrast", s);
                    ui.slider_f32(dl, "exposure##pp", &mut pp.exposure, -1.5, 1.5, 2, "", s);
                    ui.slider_f32(dl, "contrast##pp", &mut pp.contrast, 0.5, 2.0, 2, "", s);
                    ui.slider_f32(
                        dl,
                        "highlights##pp",
                        &mut pp.highlights,
                        -1.0,
                        1.0,
                        2,
                        "",
                        s,
                    );
                    ui.slider_f32(dl, "shadows##pp", &mut pp.shadows, -1.0, 1.0, 2, "", s);
                    ui.slider_f32(dl, "gamma##pp", &mut pp.gamma, 0.5, 2.0, 2, "", s);
                    ui.separator(dl, s);
                    ui.heading(dl, "Details", s);
                    ui.slider_f32(dl, "sharpen##pp", &mut pp.sharpen, 0.0, 1.5, 2, "", s);
                    ui.slider_f32(dl, "clarity##pp", &mut pp.clarity, -1.0, 1.0, 2, "", s);
                    ui.slider_f32(
                        dl,
                        "hdr toning##pp",
                        &mut pp.hdr_toning,
                        -1.0,
                        1.0,
                        2,
                        "",
                        s,
                    );
                    ui.slider_f32(dl, "bloom##pp", &mut pp.bloom, 0.0, 1.0, 2, "", s);
                    ui.separator(dl, s);
                    ui.slider_f32(dl, "nightmode##pp", &mut pp.nightmode, 0.0, 1.0, 2, "", s);
                    ui.slider_f32(dl, "vignette##pp", &mut pp.vignette, 0.0, 1.0, 2, "", s);
                }
            });
            // Right card: scene materials, lighting and fog.
            self.ui.child(
                dl,
                x + col_w + col_gap,
                y,
                col_w,
                card_h,
                true,
                s,
                |ui, dl| {
                    ui.heading(dl, "Scene & World", s);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "world material", &mut self.ext.world_mat, s);
                    ui.popup(dl, "##world_material_real", POPUP_W, 88.0, s, |ui, dl| {
                        ui.combo(
                            dl,
                            "material",
                            &mut self.ext.world_mat_type,
                            &WORLD_MATERIAL_TYPES,
                            s,
                        );
                        ui.color_picker(
                            dl,
                            "color##world_material_real",
                            &mut self.ext.world_mat_col,
                            s,
                        );
                    });
                    ui.checkbox(dl, "world color", &mut self.ext.world_color, s);
                    ui.popup(dl, "##world_color_real", POPUP_W, 56.0, s, |ui, dl| {
                        ui.color_picker(dl, "color##world_real", &mut self.ext.world_col, s);
                    });
                    ui.checkbox(dl, "remove 3d skybox", &mut self.ext.remove_3d_skybox, s);
                    ui.checkbox(dl, "remove skybox fog", &mut self.ext.remove_skybox_fog, s);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "skybox tint", &mut ambience.skybox_color, s);
                    if ambience.skybox_color {
                        ui.color_picker(dl, "sky color##scene", &mut ambience.sky_color, s);
                    }
                    ui.heading(dl, "Lighting & Fog", s);
                    ui.checkbox(dl, "lighting", &mut ambience.lighting, s);
                    if ambience.lighting {
                        ui.slider_f32(
                            dl,
                            "intensity##light",
                            &mut ambience.lighting_intensity,
                            0.0,
                            4.0,
                            2,
                            "",
                            s,
                        );
                        ui.color_picker(dl, "light color##scene", &mut ambience.lighting_color, s);
                    }
                    ui.checkbox(dl, "fog override", &mut ambience.fog, s);
                    if ambience.fog {
                        ui.slider_f32(
                            dl,
                            "density##fog",
                            &mut ambience.fog_density,
                            0.0,
                            1.0,
                            2,
                            "",
                            s,
                        );
                        ui.color_picker(dl, "fog color##scene", &mut ambience.fog_color, s);
                        ui.slider_f32(
                            dl,
                            "end##fog",
                            &mut ambience.fog_end,
                            0.0,
                            20_000.0,
                            0,
                            "",
                            s,
                        );
                    }
                    ui.separator(dl, s);
                },
            );
        } else {
            self.ui.child(dl, x, y, w, h.min(460.0), true, s, |ui, dl| {
                if subtab == 1 {
                    ui.heading(dl, "Atmosphere presets", s);
                    if ui.button(dl, "Moonlit", 90.0, 24.0, s) {
                        self.ext.world_color = true;
                        self.ext.world_col = [130, 158, 204, 255];
                        ambience.lighting = true;
                        ambience.lighting_intensity = 0.75;
                        ambience.fog = true;
                        ambience.fog_density = 0.08;
                        ambience.fog_end = 6500.0;
                        self.ext.weather_on = true;
                        self.ext.weather_type = 0;
                        self.ext.weather_col = [195, 221, 255, 210];
                        ambience.weather_density = 2200.0;
                        ambience.weather_wind = 0.35;
                        ambience.ambient_particles = false;
                    }
                    ui.same_line();
                    if ui.button(dl, "Ember", 90.0, 24.0, s) {
                        self.ext.world_color = true;
                        self.ext.world_col = [230, 173, 132, 255];
                        ambience.lighting = true;
                        ambience.lighting_intensity = 0.85;
                        ambience.fog = false;
                        self.ext.weather_on = false;
                        ambience.ambient_particles = true;
                        ambience.particle_style = 1;
                        ambience.particle_color = [255, 174, 77, 210];
                        ambience.particle_density = 130.0;
                    }
                    ui.same_line();
                    if ui.button(dl, "Aurora", 90.0, 24.0, s) {
                        self.ext.world_color = true;
                        self.ext.world_col = [137, 207, 194, 255];
                        ambience.lighting = true;
                        ambience.lighting_intensity = 0.8;
                        ambience.fog = false;
                        self.ext.weather_on = true;
                        self.ext.weather_type = 2;
                        self.ext.weather_col = [159, 238, 222, 220];
                        ambience.weather_density = 1800.0;
                        ambience.ambient_particles = true;
                        ambience.particle_style = 0;
                        ambience.particle_color = [184, 255, 205, 180];
                        ambience.particle_density = 60.0;
                    }
                    ui.separator(dl, s);
                }
                if subtab == 0 {
                    ui.heading(dl, "World overlay", s);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "fire area", &mut self.ext.fire_area, s);
                    ui.popup(dl, "##fire_area_real", POPUP_W, 56.0, s, |ui, dl| {
                        ui.color_picker(dl, "color##fire_real", &mut self.ext.fire_area_col, s);
                    });
                }
                if subtab == 1 {
                    const PP_PRESETS: [&str; 9] = [
                        "Custom",
                        "Competitive",
                        "Vibrant",
                        "Cinematic",
                        "High Contrast",
                        "Cold",
                        "Warm",
                        "Night Vision",
                        "Desaturated",
                    ];
                    ui.heading(dl, "Ambience", s);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "enable ambience##pp", &mut pp.enabled, s);
                    ui.checkbox(dl, "motion blur##pp", &mut pp.motion_blur, s);
                    if pp.motion_blur {
                        ui.slider_f32(
                            dl,
                            "blur strength##pp",
                            &mut pp.motion_blur_strength,
                            0.0,
                            2.0,
                            2,
                            "",
                            s,
                        );
                        ui.checkbox(dl, "forward blur##pp", &mut pp.motion_blur_forward, s);
                    }
                    if pp.enabled {
                        let mut preset_idx = pp.preset.min(PP_PRESETS.len() - 1);
                        if ui.combo(dl, "look preset##pp", &mut preset_idx, &PP_PRESETS, s) {
                            pp.apply_preset(preset_idx);
                        }
                        ui.color_picker(dl, "tint color##pp", &mut pp.world_tint, s);
                        ui.slider_f32(
                            dl,
                            "tint intensity##pp",
                            &mut pp.world_tint_strength,
                            0.0,
                            1.0,
                            2,
                            "",
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "temperature##pp",
                            &mut pp.temperature,
                            -1.0,
                            1.0,
                            2,
                            "",
                            s,
                        );
                        ui.slider_f32(dl, "tint##pp", &mut pp.tint, -1.0, 1.0, 2, "", s);
                        ui.slider_f32(dl, "vibrance##pp", &mut pp.vibrance, -1.0, 1.0, 2, "", s);
                        ui.slider_f32(dl, "saturation##pp", &mut pp.saturation, 0.0, 2.0, 2, "", s);
                        ui.slider_f32(dl, "exposure##pp", &mut pp.exposure, -1.5, 1.5, 2, "", s);
                        ui.slider_f32(dl, "contrast##pp", &mut pp.contrast, 0.5, 2.0, 2, "", s);
                        ui.slider_f32(
                            dl,
                            "highlights##pp",
                            &mut pp.highlights,
                            -1.0,
                            1.0,
                            2,
                            "",
                            s,
                        );
                        ui.slider_f32(dl, "shadows##pp", &mut pp.shadows, -1.0, 1.0, 2, "", s);
                        ui.slider_f32(dl, "gamma##pp", &mut pp.gamma, 0.5, 2.0, 2, "", s);
                        ui.slider_f32(dl, "sharpen##pp", &mut pp.sharpen, 0.0, 1.5, 2, "", s);
                        ui.slider_f32(dl, "clarity##pp", &mut pp.clarity, -1.0, 1.0, 2, "", s);
                        ui.slider_f32(
                            dl,
                            "hdr toning##pp",
                            &mut pp.hdr_toning,
                            -1.0,
                            1.0,
                            2,
                            "",
                            s,
                        );
                        ui.slider_f32(dl, "bloom##pp", &mut pp.bloom, 0.0, 1.0, 2, "", s);
                        ui.slider_f32(dl, "nightmode##pp", &mut pp.nightmode, 0.0, 1.0, 2, "", s);
                        ui.slider_f32(dl, "vignette##pp", &mut pp.vignette, 0.0, 1.0, 2, "", s);
                    }
                    ui.separator(dl, s);
                    ui.checkbox(dl, "world material", &mut self.ext.world_mat, s);
                    ui.popup(dl, "##world_material_real", POPUP_W, 88.0, s, |ui, dl| {
                        ui.combo(
                            dl,
                            "material",
                            &mut self.ext.world_mat_type,
                            &WORLD_MATERIAL_TYPES,
                            s,
                        );
                        ui.color_picker(
                            dl,
                            "color##world_material_real",
                            &mut self.ext.world_mat_col,
                            s,
                        );
                    });
                    ui.checkbox(dl, "world color", &mut self.ext.world_color, s);
                    ui.popup(dl, "##world_color_real", POPUP_W, 56.0, s, |ui, dl| {
                        ui.color_picker(dl, "color##world_real", &mut self.ext.world_col, s);
                    });
                    ui.separator(dl, s);
                    ui.heading(dl, "Scene", s);
                    ui.checkbox(dl, "remove 3d skybox", &mut self.ext.remove_3d_skybox, s);
                    ui.checkbox(dl, "remove skybox fog", &mut self.ext.remove_skybox_fog, s);
                    ui.separator(dl, s);
                    ui.heading(dl, "Lighting", s);
                    ui.checkbox(dl, "lighting", &mut ambience.lighting, s);
                    if ambience.lighting {
                        ui.slider_f32(
                            dl,
                            "intensity##light",
                            &mut ambience.lighting_intensity,
                            0.0,
                            4.0,
                            2,
                            "",
                            s,
                        );
                    }
                    ui.separator(dl, s);
                    ui.heading(dl, "Fog", s);
                    ui.checkbox(dl, "fog override", &mut ambience.fog, s);
                    if ambience.fog {
                        ui.slider_f32(
                            dl,
                            "density##fog",
                            &mut ambience.fog_density,
                            0.0,
                            1.0,
                            2,
                            "",
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "end##fog",
                            &mut ambience.fog_end,
                            0.0,
                            20_000.0,
                            0,
                            "",
                            s,
                        );
                    }
                    ui.separator(dl, s);
                    ui.heading(dl, "Post", s);
                    ui.checkbox(dl, "bloom", &mut ambience.bloom, s);
                    if ambience.bloom {
                        ui.slider_f32(
                            dl,
                            "strength##bloom",
                            &mut ambience.bloom_strength,
                            0.0,
                            4.0,
                            2,
                            "",
                            s,
                        );
                    }
                    ui.checkbox(dl, "gamma", &mut ambience.gamma, s);
                    if ambience.gamma {
                        ui.slider_f32(
                            dl,
                            "value##gamma",
                            &mut ambience.gamma_value,
                            0.5,
                            4.0,
                            2,
                            "",
                            s,
                        );
                    }
                    ui.checkbox(dl, "depth of field", &mut ambience.dof, s);
                    if ambience.dof {
                        ui.slider_f32(
                            dl,
                            "near blur##dof",
                            &mut ambience.dof_near_blurry,
                            0.0,
                            2_000.0,
                            0,
                            "",
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "far blur##dof",
                            &mut ambience.dof_far_blurry,
                            0.0,
                            2_000.0,
                            0,
                            "",
                            s,
                        );
                    }
                    ui.separator(dl, s);
                }
                if subtab == 2 {
                    ui.heading(dl, "Weather", s);
                    ui.checkbox(dl, "weather", &mut self.ext.weather_on, s);
                    if self.ext.weather_on {
                        ui.combo(
                            dl,
                            "type##weather_real",
                            &mut self.ext.weather_type,
                            &WEATHER_TYPES,
                            s,
                        );
                        ui.color_picker(dl, "color##weather_real", &mut self.ext.weather_col, s);
                        ui.slider_f32(
                            dl,
                            "density##rain",
                            &mut ambience.weather_density,
                            0.0,
                            10_000.0,
                            0,
                            "",
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "speed##weather",
                            &mut ambience.weather_speed,
                            0.1,
                            4.0,
                            2,
                            "",
                            s,
                        );
                        ui.slider_f32(
                            dl,
                            "wind##weather",
                            &mut ambience.weather_wind,
                            -2.0,
                            2.0,
                            2,
                            "",
                            s,
                        );
                    }
                    if self.ext.weather_on && self.ext.weather_type == 1 {
                        ui.checkbox(dl, "wet world", &mut ambience.wet_world, s);
                        if ambience.wet_world {
                            ui.slider_f32(
                                dl,
                                "wetness##rain_world",
                                &mut ambience.wet_world_density,
                                0.0,
                                4.0,
                                2,
                                "",
                                s,
                            );
                            ui.slider_f32(
                                dl,
                                "ripple speed##rain_world",
                                &mut ambience.wet_world_speed,
                                0.0,
                                4.0,
                                2,
                                "",
                                s,
                            );
                        }
                    }
                    if self.ext.weather_on && self.ext.weather_type == 1 {
                        ui.checkbox(dl, "lightning", &mut ambience.rain_lightning, s);
                        ui.popup(
                            dl,
                            "##rain_lightning_options",
                            POPUP_W,
                            132.0,
                            s,
                            |ui, dl| {
                                ui.color_picker(
                                    dl,
                                    "bolt color##storm",
                                    &mut ambience.rain_lightning_color,
                                    s,
                                );
                                ui.slider_f32(
                                    dl,
                                    "interval##storm",
                                    &mut ambience.rain_lightning_interval,
                                    2.0,
                                    60.0,
                                    1,
                                    "s",
                                    s,
                                );
                                ui.slider_f32(
                                    dl,
                                    "duration##storm",
                                    &mut ambience.rain_lightning_duration,
                                    0.15,
                                    0.8,
                                    2,
                                    "s",
                                    s,
                                );
                            },
                        );
                    }
                    ui.checkbox(dl, "ambient particles", &mut ambience.ambient_particles, s);
                    if ambience.ambient_particles {
                        ui.combo(
                            dl,
                            "style##particles",
                            &mut ambience.particle_style,
                            &["Fireflies", "Embers"],
                            s,
                        );
                        ui.color_picker(dl, "color##particles", &mut ambience.particle_color, s);
                        ui.slider_f32(
                            dl,
                            "density##particles",
                            &mut ambience.particle_density,
                            0.0,
                            192.0,
                            0,
                            "",
                            s,
                        );
                    }
                    ui.separator(dl, s);
                }
                if subtab == 1 {
                    ui.heading(dl, "Smoke", s);
                    ui.checkbox(dl, "reduce smoke effects", &mut ambience.smoke_removal, s);
                }
            });
        }
        self.ext.lighting = ambience.lighting;
        self.ext.lighting_int = ambience.lighting_intensity;
        self.ext.fog_on = ambience.fog;
        self.ext.fog_density = ambience.fog_density;
    }

    fn draw_skins_real(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        use crate::skin_inspect::Request;
        use yandere_config::settings::AppliedSkin;
        use yandere_config::skin_catalog::{paint_kit, PAINT_CATALOG};
        let mut settings = state.settings_mut();
        let allow_writes = settings.misc.allow_writes;
        let skins = &mut settings.skins;
        if self.subtab == 3 {
            crate::skin_inspect::park();
            crate::item_preview::clear_request();
            let left_w = (w * 0.46).max(220.0);
            let gap = 10.0;
            let right_x = x + left_w + gap;
            let right_w = (w - left_w - gap).max(160.0);

            // Left: Loadout Preview (T / CT Loadout + centered 3D agent + 4 slot tiles)
            dl.rect_rounded(x, y, left_w, h, 5.0, s.surface);

            let hdr_y = y + 10.0;
            let team_w = 96.0;
            let team_h = 24.0;
            let team_x0 = x + (left_w - team_w * 2.0 - 6.0) * 0.5;
            for (idx, label) in [(true, "T preview"), (false, "CT preview")] {
                let bx = team_x0 + if idx { 0.0 } else { team_w + 6.0 };
                let active = self.inventory_enemy == idx;
                let hover =
                    !self.ui.overlay_blocking() && self.ui.inside(bx, hdr_y, team_w, team_h);
                if hover && self.ui.mouse_clicked() {
                    self.inventory_enemy = idx;
                }
                let bg = if active {
                    [s.text[0], s.text[1], s.text[2], 38]
                } else if hover {
                    s.hovered
                } else {
                    s.elevated
                };
                dl.rect_rounded(bx, hdr_y, team_w, team_h, 3.0, bg);

                let tw = dl.text_width(label, 0.9);
                dl.text(
                    (bx + (team_w - tw) * 0.5).floor(),
                    (hdr_y + (team_h - dl.text_height(0.9)) * 0.5).floor(),
                    label,
                    if active || hover { s.text } else { s.text_dim },
                    0.9,
                );
            }

            let tiles_h = 56.0;
            let vp_x = x + 12.0;
            let vp_y = hdr_y + team_h + 10.0;
            let vp_w = (left_w - 24.0).max(80.0);
            let vp_h = (h - (vp_y - y) - tiles_h - 22.0).max(120.0);
            dl.studio_stage((vp_x, vp_y, vp_w, vp_h), s.text);
            // Soft ground shadow under centered agent
            let sh_w = (vp_w * 0.42).min(110.0);
            dl.rect_rounded(
                vp_x + (vp_w - sh_w) * 0.5,
                vp_y + vp_h - 18.0,
                sh_w,
                8.0,
                4.0,
                [0, 0, 0, 76],
            );

            crate::preview::inventory_model((vp_x, vp_y, vp_w, vp_h), self.inventory_enemy);

            // 4 slot tiles below agent: Weapon, Gloves, Knife, Agent
            let tile_y = vp_y + vp_h + 10.0;
            let tile_gap = 6.0;
            let tile_w = (vp_w - tile_gap * 3.0) / 4.0;
            let slot_defs: [(&str, &str, usize); 4] = [
                (
                    "Weapon",
                    if skins.applied.is_empty() {
                        "Default"
                    } else {
                        "Configured"
                    },
                    0,
                ),
                (
                    "Gloves",
                    if skins.gloves.def_index != 0 {
                        "Configured"
                    } else {
                        "Default"
                    },
                    2,
                ),
                (
                    "Knife",
                    if skins.knife.def_index != 0 {
                        "Configured"
                    } else {
                        "Default"
                    },
                    1,
                ),
                (
                    "Agent",
                    if skins.agent_enabled {
                        "Custom"
                    } else {
                        "Default"
                    },
                    3,
                ),
            ];
            for (i, (title, sub, target_subtab)) in slot_defs.iter().enumerate() {
                let tx = vp_x + (tile_w + tile_gap) * i as f32;
                let active = *target_subtab == self.subtab;
                let hover =
                    !self.ui.overlay_blocking() && self.ui.inside(tx, tile_y, tile_w, tiles_h);
                if hover && self.ui.mouse_clicked() {
                    self.subtab = *target_subtab;
                }
                let bg = if active {
                    [s.text[0], s.text[1], s.text[2], 32]
                } else if hover {
                    s.hovered
                } else {
                    s.elevated
                };
                dl.rect_rounded(tx, tile_y, tile_w, tiles_h, 4.0, bg);

                let tw = dl.text_width(title, 0.88);
                dl.text(
                    (tx + (tile_w - tw) * 0.5).floor(),
                    tile_y + 12.0,
                    title,
                    s.text,
                    0.88,
                );
                let sw = dl.text_width(sub, 0.78);
                dl.text(
                    (tx + (tile_w - sw) * 0.5).floor(),
                    tile_y + 32.0,
                    sub,
                    s.text_dim,
                    0.78,
                );
            }

            // Right: Agent equipment settings
            self.ui
                .child(dl, right_x, y, right_w, h, true, s, |ui, dl| {
                    ui.heading(dl, "Agent equipment", s);
                    ui.text(dl, "Preview uses the default team model", s.text_dim, 0.72);
                    ui.separator(dl, s);
                    ui.checkbox(dl, "enable skin changer", &mut skins.enabled, s);
                    ui.checkbox(dl, "agent model", &mut skins.agent_enabled, s);
                    let agents: Vec<_> = yandere_config::skin_catalog::ITEM_MODELS
                        .iter()
                        .filter(|(_, model)| {
                            model.starts_with("agents/") && !model.contains("/shared/")
                        })
                        .collect();
                    if !agents.is_empty() {
                        let labels: Vec<_> = agents
                            .iter()
                            .map(|(_, model)| {
                                model
                                    .rsplit('/')
                                    .next()
                                    .unwrap_or(model)
                                    .trim_end_matches(".vmdl")
                            })
                            .collect();
                        if skins.agent_enabled && skins.agent_def_index == 0 {
                            skins.agent_def_index = agents[0].0;
                        }
                        let mut index = agents
                            .iter()
                            .position(|(definition, _)| *definition == skins.agent_def_index)
                            .unwrap_or(0);
                        if ui.combo(dl, "agent##econ", &mut index, &labels, s) {
                            skins.agent_def_index = agents[index.min(agents.len() - 1)].0;
                        }
                    }
                    let _ = allow_writes;
                });
            return;
        }

        let category = self.subtab.min(2);
        let items: Vec<_> = CATALOG_ITEMS
            .iter()
            .filter(|i| i.category == category)
            .collect();
        if items.is_empty() {
            crate::skin_inspect::park();
            crate::item_preview::clear_request();
            return;
        }
        let browse = self
            .ext
            .skins_browsing
            .and_then(|id| items.iter().copied().find(|i| i.def_index == id));
        let footer_y = y + h - 38.0;
        let enabled_label = if skins.enabled {
            "Changer: on"
        } else {
            "Changer: off"
        };
        if self
            .ui
            .button_at(dl, enabled_label, x + 12.0, footer_y + 4.0, 112.0, 26.0, s)
        {
            skins.enabled = !skins.enabled;
        }
        let backend_status = yandere_core::skin_status::message();
        dl.text(x + 134.0, footer_y + 11.0, &backend_status, s.text_dim, 0.7);
        if let Some(item) = browse {
            if self.skin_draft.def_index != item.def_index {
                self.skin_draft = match item.category {
                    1 => (skins.knife.def_index == item.def_index).then_some(&skins.knife),
                    2 => (skins.gloves.def_index == item.def_index).then_some(&skins.gloves),
                    _ => skins.applied.iter().find(|c| c.def_index == item.def_index),
                }
                .cloned()
                .unwrap_or(AppliedSkin {
                    def_index: item.def_index,
                    ..Default::default()
                });
            }
            if self
                .ui
                .button_at(dl, "< Back", x + 12.0, y + 8.0, 68.0, 26.0, s)
            {
                self.ext.skins_browsing = None;
                self.skin_scroll = 0;
                self.skin_dragging = false;
                crate::skin_inspect::park();
            crate::item_preview::clear_request();
                return;
            }
            let label = paint_kit(self.skin_draft.paint_kit_id)
                .map(|p| p.name)
                .unwrap_or("Default");
            let rarity_col = s.rarity_color(item.rarity as u8);
            // Collection badge icon + Weapon | Finish title + collection subtitle
            let badge_x = x + 90.0;
            let badge_y = y + 6.0;
            dl.rect_rounded(badge_x, badge_y, 26.0, 26.0, 4.0, s.elevated);

            dl.circle_filled(badge_x + 13.0, badge_y + 13.0, 5.5, rarity_col);
            dl.text(
                badge_x + 34.0,
                y + 5.0,
                &format!("{} | {}", item.name, label),
                s.text,
                0.96,
            );
            dl.text(badge_x + 34.0, y + 20.0, "CS2 Collection", s.text_dim, 0.78);
            dl.rect_rounded(x + 12.0, y + 36.0, w - 24.0, 2.5, 1.0, rarity_col);

            let rect = (
                x + 12.0,
                y + 44.0,
                w - 24.0,
                (footer_y - y - 52.0).max(160.0),
            );
            let model_h = (rect.3 - 136.0).max(rect.3 * 0.55);
            let model_rect = (rect.0, rect.1, rect.2, model_h);
            let bar_y = rect.1 + model_h + 6.0;

            // Search + Options + Sort + Apply bar
            let btn_w = 72.0;
            let search_w = (w - 24.0 - btn_w * 3.0 - 18.0).max(110.0);
            self.ui
                .child(dl, x + 12.0, bar_y, search_w, 36.0, false, s, |ui, dl| {
                    ui.text_input(
                        dl,
                        "##skin_catalog_search",
                        &mut self.ext.skins_search,
                        64,
                        "Search finishes...",
                        s,
                    );
                });
            let opt_x = x + 12.0 + search_w + 6.0;
            let sort_x = opt_x + btn_w + 6.0;
            let apply_x = sort_x + btn_w + 6.0;
            const STATTRAK_MODES: [&str; 2] = ["None", "On"];
            self.ui.popup_button(
                dl,
                "Options",
                "skin_finish_options",
                (opt_x, bar_y + 2.0, btn_w, 26.0),
                268.0,
                320.0,
                s,
                |ui, dl| {
                    ui.text(dl, "Options", s.text, 0.96);
                    ui.separator(dl, s);
                    ui.text_input(
                        dl,
                        "Name##skin_opt_name",
                        &mut self.skin_draft.custom_name,
                        160,
                        "Custom name...",
                        s,
                    );
                    ui.slider_i32(
                        dl,
                        "Seed##skin_opt_seed",
                        &mut self.skin_draft.seed,
                        0,
                        1000,
                        "",
                        s,
                    );
                    ui.wear_slider(dl, "Wear##skin_opt_wear", &mut self.skin_draft.wear, s);
                    let mut st_idx = usize::from(self.skin_draft.stattrak);
                    if ui.combo(dl, "StatTrak##skin_opt_st", &mut st_idx, &STATTRAK_MODES, s) {
                        self.skin_draft.stattrak = st_idx == 1;
                    }
                    if ui.button(dl, "Retry preview assets", 176.0, 24.0, s) {
                        crate::skin_inspect::retry();
                    }
                    ui.text(
                        dl,
                        "Wear / seed / name / StatTrak apply in-game",
                        s.text_dim,
                        0.72,
                    );
                    ui.text(
                        dl,
                        "Preview shows the imported base finish",
                        s.text_dim,
                        0.72,
                    );
                },
            );
            let sort_lbl = if self.skin_sort == 0 {
                "Sort: A-Z"
            } else {
                "Sort: ID"
            };
            if self
                .ui
                .button_at(dl, sort_lbl, sort_x, bar_y + 2.0, btn_w, 26.0, s)
            {
                self.skin_sort = 1 - self.skin_sort;
            }
            if self
                .ui
                .button_at(dl, "Apply", apply_x, bar_y + 2.0, btn_w, 26.0, s)
            {
                let draft = self.skin_draft.clone();
                match item.category {
                    1 => skins.knife = draft,
                    2 => skins.gloves = draft,
                    _ => {
                        if let Some(slot) = skins
                            .applied
                            .iter_mut()
                            .find(|c| c.def_index == draft.def_index)
                        {
                            *slot = draft;
                        } else {
                            skins.applied.push(draft);
                        }
                    }
                }
            }

            // Right-side Stickers (5 slots) + Moving rotation toggle inside model viewport
            let st_slot = 26.0;
            let st_gap = 5.0;
            let st_total_w = st_slot * 5.0 + st_gap * 4.0;
            let st_x = model_rect.0 + model_rect.2 - st_total_w - 8.0;
            let st_y = model_rect.1 + model_rect.3 - st_slot - 8.0;
            // Moving toggle above stickers
            let mov_w = 74.0;
            let mov_h = 20.0;
            let mov_x = model_rect.0 + model_rect.2 - mov_w - 8.0;
            let mov_y = st_y - mov_h - 6.0;
            let mov_hover =
                !self.ui.overlay_blocking() && self.ui.inside(mov_x, mov_y, mov_w, mov_h);
            if mov_hover && self.ui.mouse_clicked() {
                self.inspect_moving = !self.inspect_moving;
            }
            dl.rect_rounded(
                mov_x,
                mov_y,
                mov_w,
                mov_h,
                3.0,
                if self.inspect_moving {
                    [s.text[0], s.text[1], s.text[2], 44]
                } else if mov_hover {
                    s.hovered
                } else {
                    s.elevated
                },
            );

            let mov_tw = dl.text_width("Moving", 0.8);
            dl.text(
                (mov_x + (mov_w - mov_tw) * 0.5).floor(),
                (mov_y + (mov_h - dl.text_height(0.8)) * 0.5).floor(),
                "Moving",
                if self.inspect_moving || mov_hover {
                    s.text
                } else {
                    s.text_dim
                },
                0.8,
            );
            dl.text(st_x, st_y, "Stickers: not implemented", s.text_dim, 0.68);

            if self.inspect_moving && !self.skin_dragging {
                skins.inspect_yaw = (skins.inspect_yaw + 0.35).rem_euclid(360.0);
            }
            if self.ui.mouse_clicked()
                && self
                    .ui
                    .inside(model_rect.0, model_rect.1, model_rect.2, model_rect.3)
                && !mov_hover
                && !self.ui.overlay_blocking()
            {
                self.skin_dragging = true;
            }
            if !self.ui.mouse_down() {
                self.skin_dragging = false;
            }
            if self.skin_dragging {
                let delta = self.ui.mouse_delta();
                skins.inspect_yaw = (skins.inspect_yaw + delta.x * 0.6).rem_euclid(360.0);
                skins.inspect_pitch = (skins.inspect_pitch - delta.y * 0.35).clamp(-60.0, 60.0);
            }
            skins.inspect_zoom =
                (skins.inspect_zoom + self.ui.take_wheel_at(model_rect) * 0.08).clamp(0.65, 1.8);
            let query = self.ext.skins_search.to_ascii_lowercase();
            let mut kits: Vec<_> = PAINT_CATALOG
                .iter()
                .filter(|kit| {
                    yandere_config::skin_catalog::compatible(item.def_index, kit.id)
                        && (query.is_empty()
                            || kit.name.to_ascii_lowercase().contains(&query)
                            || kit.id.to_string() == query)
                })
                .collect();
            if self.skin_sort == 0 {
                kits.sort_by_key(|kit| kit.name);
            } else {
                kits.sort_by_key(|kit| kit.id);
            }
            let grid_rect = (
                rect.0,
                bar_y + 38.0,
                rect.2,
                (rect.3 - model_h - 44.0).max(48.0),
            );
            let columns = 5usize;
            let rows = 1usize;
            let total_rows = kits.len().div_ceil(columns);
            let wheel = self.ui.take_wheel_at(grid_rect);
            self.skin_scroll = step_skin_scroll(self.skin_scroll, wheel, total_rows, rows);
            let cw = (rect.2 - 8.0 * (columns - 1) as f32) / columns as f32;
            let ch = grid_rect.3 / rows as f32;
            for (slot, kit) in kits
                .iter()
                .skip(self.skin_scroll * columns)
                .take(columns * rows)
                .enumerate()
            {
                let card_rect = (
                    grid_rect.0 + (cw + 8.0) * (slot % columns) as f32,
                    grid_rect.1 + (ch + 8.0) * (slot / columns) as f32,
                    cw,
                    ch,
                );
                let selected = kit.id == self.skin_draft.paint_kit_id;
                dl.rect_rounded(
                    card_rect.0,
                    card_rect.1,
                    cw,
                    ch,
                    4.0,
                    if selected { s.active } else { s.elevated },
                );
                dl.text(
                    card_rect.0 + 5.0,
                    card_rect.1 + ch - 17.0,
                    kit.name,
                    s.text_dim,
                    0.65,
                );
                if self.ui.mouse_clicked()
                    && !self.ui.overlay_blocking()
                    && self.ui.inside(card_rect.0, card_rect.1, cw, ch)
                {
                    self.skin_draft.paint_kit_id = kit.id;
                }
                dl.inventory_icon(
                    item.def_index,
                    kit.id,
                    (
                        card_rect.0 + 4.0,
                        card_rect.1 + 2.0,
                        cw - 8.0,
                        (ch - 21.0).max(1.0),
                    ),
                );
                dl.rect(
                    card_rect.0,
                    card_rect.1 + ch - 3.0,
                    cw,
                    3.0,
                    RARITY_COLORS[item.rarity.min(7)],
                );
            }
            if total_rows > rows {
                let thumb_h = grid_rect.3 * rows as f32 / total_rows as f32;
                dl.rect(
                    grid_rect.0 + grid_rect.2 - 3.0,
                    grid_rect.1
                        + (grid_rect.3 - thumb_h) * self.skin_scroll as f32
                            / (total_rows - rows) as f32,
                    3.0,
                    thumb_h,
                    s.text,
                );
            }
            crate::skin_inspect::set_request(Some(Request {
                rect: [rect.0, rect.1, rect.2, model_h],
                definition: item.def_index,
                paint: self.skin_draft.paint_kit_id,
                yaw: skins.inspect_yaw,
                pitch: skins.inspect_pitch,
                zoom: skins.inspect_zoom,
                show_model: true,
            }));
            crate::item_preview::set_request(crate::item_preview::ItemRequest {
                x: rect.0,
                y: rect.1,
                w: rect.2,
                h: model_h,
                def_index: item.def_index,
                paint_kit: self.skin_draft.paint_kit_id,
                seed: self.skin_draft.seed,
                wear: self.skin_draft.wear,
            });
            if !crate::skin_inspect::capture_ready() {
                let message = crate::skin_inspect::error()
                    .unwrap_or_else(|| "Preparing weapon mesh...".into());
                dl.text(rect.0 + 12.0, rect.1 + 14.0, &message, s.text_dim, 0.8);
            } else if self.skin_draft.paint_kit_id != 0
                && !yandere_resources::weapon_finishes::has_texture(self.skin_draft.paint_kit_id)
            {
                dl.text(
                    rect.0 + 12.0,
                    rect.1 + 14.0,
                    "Preview: base finish",
                    s.text_dim,
                    0.8,
                );
            }
            if self
                .ui
                .button_at(dl, "Apply", x + w - 76.0, footer_y + 4.0, 64.0, 26.0, s)
            {
                self.skin_draft.def_index = item.def_index;
                match item.category {
                    1 => skins.knife = self.skin_draft.clone(),
                    2 => skins.gloves = self.skin_draft.clone(),
                    _ => {
                        if let Some(config) = skins
                            .applied
                            .iter_mut()
                            .find(|c| c.def_index == item.def_index)
                        {
                            *config = self.skin_draft.clone();
                        } else {
                            skins.applied.push(self.skin_draft.clone());
                        }
                    }
                }
                skins.enabled = true;
                skins.apply_revision = skins.apply_revision.wrapping_add(1);
            }
            if self
                .ui
                .button_at(dl, "Sort", x + w - 132.0, footer_y + 4.0, 48.0, 26.0, s)
            {
                self.skin_sort = 1 - self.skin_sort.min(1);
                self.skin_scroll = 0;
            }
            return;
        }
        self.ext.skins_browsing = None;
        // Landing page contains weapon cards; a model request is created only
        // after an explicit weapon-card click, never merely by opening Skins.
        crate::skin_inspect::park();
        let rect = (
            x + 12.0,
            y + 43.0,
            (w - 24.0).max(120.0),
            (footer_y - y - 51.0).max(100.0),
        );
        let rows = ((rect.3 + 8.0) / 83.0).floor().max(1.0) as usize;
        let columns = 3usize;
        let column = |def: i16| -> usize {
            if [1, 2, 3, 4, 30, 32, 36, 61, 63, 64].contains(&def) {
                0
            } else if [7, 8, 9, 10, 11, 13, 16, 38, 39, 40, 60].contains(&def) {
                2
            } else {
                1
            }
        };
        let mut groups: [Vec<&SkinItem>; 3] = Default::default();
        for item in &items {
            let col = if category == 0 {
                column(item.def_index)
            } else {
                groups
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, v)| v.len())
                    .map(|(i, _)| i)
                    .unwrap_or(0)
            };
            groups[col].push(*item);
        }
        let max_rows = groups.iter().map(|v| v.len()).max().unwrap_or(0);
        self.skin_scroll = step_skin_scroll(
            self.skin_scroll,
            self.ui.take_wheel_at(rect),
            max_rows,
            rows,
        );
        let cw = (rect.2 - 16.0) / columns as f32;
        for (col, group) in groups.iter().enumerate() {
            dl.text(
                rect.0 + (cw + 8.0) * col as f32,
                y + 16.0,
                if category == 0 {
                    ["Pistols", "Mid-tier", "Rifles"][col]
                } else {
                    ["Collection", "Models", "Equipment"][col]
                },
                s.text_dim,
                0.8,
            );
            for (row, item) in group.iter().skip(self.skin_scroll).take(rows).enumerate() {
                let card_rect = (
                    rect.0 + (cw + 8.0) * col as f32,
                    rect.1 + 83.0 * row as f32,
                    cw,
                    75.0,
                );
                let config = match item.category {
                    1 => (skins.knife.def_index == item.def_index).then_some(&skins.knife),
                    2 => (skins.gloves.def_index == item.def_index).then_some(&skins.gloves),
                    _ => skins.applied.iter().find(|c| c.def_index == item.def_index),
                };
                let paint = config.map(|c| c.paint_kit_id).unwrap_or(0);
                let selected = config.is_some();
                dl.rect_rounded(
                    card_rect.0,
                    card_rect.1,
                    cw,
                    75.0,
                    4.0,
                    if selected { s.active } else { s.elevated },
                );
                dl.text(
                    card_rect.0 + 6.0,
                    card_rect.1 + 56.0,
                    item.name,
                    s.text_dim,
                    0.75,
                );
                dl.rect(
                    card_rect.0,
                    card_rect.1 + 72.0,
                    cw,
                    3.0,
                    RARITY_COLORS[item.rarity.min(7)],
                );
                if self.ui.mouse_clicked()
                    && !self.ui.overlay_blocking()
                    && self.ui.inside(card_rect.0, card_rect.1, cw, 75.0)
                {
                    self.ext.skins_browsing = Some(item.def_index);
                    self.skin_draft = config.cloned().unwrap_or(AppliedSkin {
                        def_index: item.def_index,
                        ..Default::default()
                    });
                    self.skin_scroll = 0;
                    self.ext.skins_search.clear();
                }
                dl.inventory_icon(
                    item.def_index,
                    paint,
                    (card_rect.0 + 5.0, card_rect.1 + 3.0, cw - 10.0, 49.0),
                );
            }
        }
        crate::skin_inspect::park();
    }

    /// Three-column layout from His yandere-minimal.html; existing actions stay connected.
    fn draw_misc_real(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let mut settings = state.settings_mut();
        let first = w * 1.12 / 3.12;
        let other = w / 3.12;
        let inset = 22.0;
        dl.line(x + first, y, x + first, y + h, 1.0, s.border);
        dl.line(
            x + first + other,
            y,
            x + first + other,
            y + h,
            1.0,
            s.border,
        );
        self.ui.child(
            dl,
            x,
            y,
            (first - inset).max(100.0),
            h,
            false,
            s,
            |ui, dl| {
                let misc = &mut settings.misc;

                ui.separator(dl, s);
                ui.bound_checkbox(
                    dl,
                    "Bunny hop",
                    &mut misc.bhop,
                    &mut misc.movement.bhop_bind,
                    s,
                    movement_binding,
                );
                ui.checkbox(dl, "Predict landing", &mut misc.movement.prediction_bhop, s);
                ui.checkbox(dl, "Auto strafe", &mut misc.autostrafe, s);
                ui.bound_checkbox(
                    dl,
                    "Jumpbug",
                    &mut misc.movement.jumpbug,
                    &mut misc.movement.jumpbug_bind,
                    s,
                    movement_binding,
                );
                ui.checkbox(dl, "Mini jump", &mut misc.movement.mini_jump, s);
                ui.bound_checkbox(
                    dl,
                    "Edge jump",
                    &mut misc.movement.edgejump,
                    &mut misc.movement.edgejump_bind,
                    s,
                    movement_binding,
                );
                ui.checkbox(dl, "Edge stop", &mut misc.movement.edgestop, s);
                ui.separator(dl, s);
                ui.bound_checkbox(
                    dl,
                    "Edge guide",
                    &mut misc.movement.edgebug,
                    &mut misc.movement.edge_guide_bind,
                    s,
                    movement_binding,
                );
                ui.bound_checkbox(
                    dl,
                    "Pixel surf",
                    &mut misc.movement.pixel_surf,
                    &mut misc.movement.surf_bind,
                    s,
                    movement_binding,
                );
                if misc.movement.pixel_surf {
                    ui.checkbox(
                        dl,
                        "Pixel surf silent",
                        &mut misc.movement.pixel_surf_silent,
                        s,
                    );
                }
                ui.text(
                    dl,
                    "Forecast and guide modes are experimental.",
                    s.text_dim,
                    0.8,
                );
            },
        );
        self.ui.child(
            dl,
            x + first + inset,
            y,
            (other - inset * 2.0).max(100.0),
            h,
            false,
            s,
            |ui, dl| {
                use crate::movement_ui::{self, Action};
                ui.text_input(
                    dl,
                    "##route_name",
                    &mut self.route_name,
                    64,
                    "practice_route",
                    s,
                );
                let info = movement_ui::info();
                if ui.command_row(dl, "Record / stop", "", true, s) {
                    movement_ui::action(
                        if info.record_active {
                            Action::Stop
                        } else {
                            Action::Record
                        },
                        &self.route_name,
                        0,
                    );
                }
                if ui.command_row(dl, "Play / pause", "", info.total > 0, s) {
                    movement_ui::action(
                        if info.play_active {
                            Action::Pause
                        } else {
                            Action::Play
                        },
                        &self.route_name,
                        0,
                    );
                }
                ui.command_row(dl, "Step back", "", false, s);
                if ui.command_row(dl, "Step forward", "", info.total > 0, s) {
                    movement_ui::action(Action::Step, &self.route_name, 0);
                }
                ui.command_row(dl, "Scrub (hold)", "", false, s);
                if ui.command_row(dl, "Abort playback", "Esc", true, s) {
                    movement_ui::action(Action::Stop, &self.route_name, 0);
                }
                ui.separator(dl, s);
                ui.checkbox(dl, "Show timeline", &mut self.route_timeline, s);
                ui.disabled_check(dl, "Autosave after recording", s);
                let cursor = ui.cursor();
                let button_w = (ui.avail_w() - 8.0) * 0.5;
                if ui.button(dl, "Save", button_w, 38.0, s) {
                    movement_ui::action(Action::Save, &self.route_name, 0);
                }
                ui.same_line();
                if ui.button(dl, "Load", button_w, 38.0, s) {
                    movement_ui::action(Action::Load, &self.route_name, 0);
                }
                // Outline only these two reference buttons; other controls keep their own surfaces.
                for bx in [cursor.x, cursor.x + button_w + 8.0] {
                    dl.outline_rounded(bx, cursor.y, button_w, 38.0, 4.0, 1.0, [44, 44, 44, 255]);
                }
                if info.total > 0 || info.record_active || info.play_active || info.status != "Idle"
                {
                    ui.mono(
                        dl,
                        &format!("{} / {}  {}", info.cursor, info.total, info.status),
                        s,
                    );
                }
                if self.route_timeline && info.total > 0 {
                    if !ui.mouse_down() {
                        self.route_seek = info.cursor.min(info.total - 1) as i32;
                    }
                    if ui.timeline(dl, &mut self.route_seek, info.total, s) {
                        movement_ui::action(
                            Action::Seek,
                            &self.route_name,
                            self.route_seek as usize,
                        );
                    }
                }
            },
        );
        self.ui.child(
            dl,
            x + first + other + inset,
            y,
            (other - inset).max(100.0),
            h,
            false,
            s,
            |ui, dl| {
                let misc = &mut settings.misc;
                ui.checkbox(dl, "Watermark", &mut misc.watermark, s);
                ui.checkbox(dl, "Hotkeys", &mut self.ext.hotkeys_hud, s);
                ui.checkbox(dl, "Spectators", &mut self.ext.spectator_list, s);
                ui.checkbox(dl, "Indicators", &mut self.ext.indicators_hud, s);
                ui.checkbox(dl, "Spotify player", &mut self.ext.spotify_hud, s);
                ui.separator(dl, s);
                ui.checkbox(dl, "Hit log", &mut misc.hit_log, s);
                ui.checkbox(dl, "Miss log", &mut misc.miss_log, s);
                ui.checkbox(dl, "Reveal radar", &mut misc.reveal_radar, s);
                ui.separator(dl, s);
                let vm = &mut settings.visual.viewmodel;
                ui.checkbox(dl, "Third person", &mut vm.thirdperson, s);
                ui.popup(dl, "##camera_third_person", POPUP_W, 90.0, s, |ui, dl| {
                    ui.slider_f32(dl, "distance", &mut vm.tp_dist, 35.0, 200.0, 0, "", s);
                    ui.slider_f32(dl, "collision radius", &mut vm.tp_hull, 0.0, 20.0, 1, "", s);
                });
                ui.checkbox(dl, "Viewmodel", &mut vm.adjust, s);
                ui.popup(dl, "##camera_viewmodel", POPUP_W, 150.0, s, |ui, dl| {
                    for (index, label) in
                        ["offset x", "offset y", "offset z"].into_iter().enumerate()
                    {
                        ui.slider_f32(dl, label, &mut vm.offset[index], -10.0, 10.0, 1, "", s);
                    }
                    ui.slider_f32(dl, "fov", &mut vm.offset[3], 54.0, 90.0, 0, "", s);
                });
                ui.checkbox(dl, "Camera FOV", &mut vm.fov_override, s);
                ui.popup(dl, "##camera_fov_live", POPUP_W, 120.0, s, |ui, dl| {
                    ui.slider_f32(dl, "fov", &mut vm.fov_value, 60.0, 150.0, 0, "", s);
                    ui.checkbox(dl, "scoped override", &mut vm.scoped_fov_override, s);
                    ui.slider_f32(dl, "scoped fov", &mut vm.scoped_fov, 10.0, 90.0, 0, "", s);
                });
                ui.layout_segment(dl, &mut self.top_nav, s);
                settings.menu.layout = if self.top_nav {
                    MenuLayout::TopTabs
                } else {
                    MenuLayout::Sidebar
                };
            },
        );
        self.ext.jumpbug = settings.misc.movement.jumpbug;
        self.ext.mini_jump = settings.misc.movement.mini_jump;
        self.ext.edgejump = settings.misc.movement.edgejump;
        self.ext.reveal_radar = settings.misc.reveal_radar;
    }

    #[inline]
    fn menu_covers(&self, x: f32, y: f32) -> bool {
        let (mx, my, mw, mh) = self.menu_rect;
        x >= mx && x <= mx + mw && y >= my && y <= my + mh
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
        let (nx, ny) = (self.ext.hud_pos[id][0], self.ext.hud_pos[id][1]);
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
            self.ext.hud_pos[id] = [new_nx, new_ny];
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
            if let Some(track) = crate::music::snapshot() {
                let w = 380.0;
                let h = 126.0;
                static SPOTIFY_POS: parking_lot::Mutex<Option<(f32, f32)>> =
                    parking_lot::Mutex::new(None);
                static SPOTIFY_DRAG: parking_lot::Mutex<Option<(f32, f32)>> =
                    parking_lot::Mutex::new(None);
                let (mut x, mut y) = {
                    let mut pos = SPOTIFY_POS.lock();
                    *pos.get_or_insert_with(|| {
                        (((screen_w - w) * 0.5).max(8.0), (screen_h - 146.0).max(8.0))
                    })
                };
                if self.open {
                    let mouse = self.ui.mouse();
                    let down = self.ui.mouse_down();
                    let mut drag = SPOTIFY_DRAG.lock();
                    if !down {
                        *drag = None;
                    } else if drag.is_none()
                        && self.ui.mouse_clicked()
                        && !self.ui.overlay_blocking()
                        && !self.menu_covers(mouse.x, mouse.y)
                        && mouse.x >= x
                        && mouse.x < x + w
                        && mouse.y >= y
                        && mouse.y < y + 66.0
                    {
                        *drag = Some((mouse.x - x, mouse.y - y));
                    }
                    if let Some((ox, oy)) = *drag {
                        x = (mouse.x - ox).clamp(8.0, (screen_w - w - 8.0).max(8.0));
                        y = (mouse.y - oy).clamp(8.0, (screen_h - h - 8.0).max(8.0));
                        *SPOTIFY_POS.lock() = Some((x, y));
                    }
                } else {
                    *SPOTIFY_DRAG.lock() = None;
                }
                x = x.clamp(8.0, (screen_w - w - 8.0).max(8.0));
                y = y.clamp(8.0, (screen_h - h - 8.0).max(8.0));
                dl.chamfered_panel(x, y, w, h, 5.0, [8, 8, 10, 240], [36, 36, 40, 255]);
                dl.rect(x + 14.0, y, 42.0, 2.0, s.text);
                dl.rect_rounded(x + 12.0, y + 14.0, 76.0, 76.0, 3.0, s.elevated);
                if !self.open || !self.menu_covers(x + 50.0, y + 52.0) {
                    crate::music::set_art_rect(Some((x + 14.0, y + 16.0, 72.0, 72.0)));
                }
                dl.text(x + 100.0, y + 12.0, "SPOTIFY", s.text, 0.75);
                let status = if track.playing { "PLAYING" } else { "PAUSED" };
                dl.text(
                    x + w - 14.0 - dl.text_width(status, 0.65),
                    y + 13.0,
                    status,
                    s.text_dim,
                    0.65,
                );
                let title = if track.title.trim().is_empty() {
                    "Unknown title"
                } else {
                    track.title.as_str()
                };
                let title = dl.truncate(title, w - 114.0, 1.0);
                let artist = dl.truncate(&track.artist, w - 114.0, 0.85);
                dl.text(x + 100.0, y + 30.0, &title, s.text, 1.0);
                dl.text(x + 100.0, y + 49.0, &artist, s.text_dim, 0.85);
                for (i, id) in ["##music_previous", "##music_play", "##music_next"]
                    .iter()
                    .enumerate()
                {
                    let bx = x + 100.0 + i as f32 * 38.0;
                    if self.open && self.ui.button_at(dl, id, bx, y + 69.0, 30.0, 22.0, &s) {
                        crate::music::command(i as u8 + 1);
                    }
                    let cx = bx + 15.0;
                    let cy = y + 80.0;
                    let color = if i == 1 { s.text } else { s.text_dim };
                    match i {
                        0 => {
                            dl.rect(cx - 5.0, cy - 4.0, 1.5, 8.0, color);
                            dl.convex_poly(
                                &[(cx + 4.0, cy - 4.0), (cx - 3.0, cy), (cx + 4.0, cy + 4.0)],
                                color,
                            );
                        }
                        1 if track.playing => {
                            dl.rect(cx - 4.0, cy - 4.0, 2.5, 8.0, color);
                            dl.rect(cx + 1.5, cy - 4.0, 2.5, 8.0, color);
                        }
                        1 => dl.convex_poly(
                            &[(cx - 3.0, cy - 5.0), (cx + 5.0, cy), (cx - 3.0, cy + 5.0)],
                            color,
                        ),
                        _ => {
                            dl.rect(cx + 4.0, cy - 4.0, 1.5, 8.0, color);
                            dl.convex_poly(
                                &[(cx - 4.0, cy - 4.0), (cx + 3.0, cy), (cx - 4.0, cy + 4.0)],
                                color,
                            );
                        }
                    }
                }
                let elapsed = if track.playing {
                    track.sampled.elapsed().as_secs_f64()
                } else {
                    0.0
                };
                let position = (track.position + elapsed).clamp(0.0, track.duration.max(0.0));
                let fraction = if track.duration > 0.0 {
                    (position / track.duration) as f32
                } else {
                    0.0
                };
                dl.rect_rounded(x + 12.0, y + 99.0, w - 24.0, 3.0, 1.5, s.border);
                dl.rect_rounded(x + 12.0, y + 99.0, (w - 24.0) * fraction, 3.0, 1.5, s.text);
                let timestamp = |seconds: f64| {
                    let t = seconds.max(0.0) as u64;
                    format!("{}:{:02}", t / 60, t % 60)
                };
                dl.text(x + 12.0, y + 108.0, &timestamp(position), s.text_dim, 0.7);
                let end = timestamp(track.duration);
                dl.text(
                    x + w - 12.0 - dl.text_width(&end, 0.7),
                    y + 108.0,
                    &end,
                    s.text_dim,
                    0.7,
                );
            }
        }

        // 1) Watermark: 28px tall, 14px parallel slants, 18px padding (C++ ui.hpp).
        if state.settings().misc.watermark {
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

        // Show actual configured movement binds and their published runtime state.
        if self.ext.hotkeys_hud {
            let settings = state.settings();
            let movement = &settings.misc.movement;
            let (bhop, edgejump, jumpbug) = yandere_core::state::movement_activity();
            let mut rows: Vec<(&str, String)> = Vec::new();
            for (name, enabled, active, bind) in [
                ("bhop", settings.misc.bhop, bhop, movement.bhop_bind),
                (
                    "edgejump",
                    movement.edgejump,
                    edgejump,
                    movement.edgejump_bind,
                ),
                ("jumpbug", movement.jumpbug, jumpbug, movement.jumpbug_bind),
            ] {
                if !enabled || (!active && !self.open) {
                    continue;
                }
                let mode = if bind.key == 0 || bind.mode == 0 {
                    "always"
                } else if bind.mode == 2 {
                    "toggle"
                } else {
                    "hold"
                };
                let key = MOVEMENT_BIND_KEYS
                    .iter()
                    .position(|&key| key == bind.key)
                    .map(|i| MOVEMENT_BIND_NAMES[i].to_owned())
                    .unwrap_or_else(|| format!("VK {:02X}", bind.key));
                let status = if active { "active" } else { "idle" };
                let label = if bind.key == 0 {
                    format!("{mode} / {status}")
                } else {
                    format!("{key} / {mode} / {status}")
                };
                rows.push((name, label));
            }
            drop(settings);
            if rows.is_empty() && !self.open {
                // An empty runtime widget is intentionally hidden outside menu edit mode.
            } else {
                let w = 248.0;
                let header_h = 28.0;
                let row_h = 24.0;
                let h = header_h + rows.len() as f32 * row_h + 4.0;
                let (x, y) = self.place_hud(1, w, h, screen_w, screen_h, header_h);
                dl.hud_panel(x, y, w, h, s.accent);
                dl.text(
                    x + 12.0,
                    (y + (header_h - th) * 0.5).floor(),
                    "hotkeys",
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
                for (i, (name, val)) in rows.iter().enumerate() {
                    let ry = y + header_h + i as f32 * row_h;
                    dl.rect(x + 4.0, ry + 8.0, 2.0, 8.0, s.text);
                    dl.text(
                        x + 12.0,
                        (ry + (row_h - th) * 0.5).floor(),
                        name,
                        s.text,
                        1.0,
                    );
                    let vw = dl.text_width(val, 1.0);
                    dl.text(
                        x + w - 12.0 - vw,
                        (ry + (row_h - th) * 0.5).floor(),
                        val,
                        s.text,
                        1.0,
                    );
                }
            }
        }

        // 3) Spectators: draggable chamfered panel on the right.
        if self.ext.spectator_list {
            let rows: Vec<String> = state
                .snapshot()
                .spectators
                .iter()
                .map(|name| name.to_string())
                .collect();
            if rows.is_empty() && !self.open {
                // Hidden outside menu edit mode when nobody observes the local pawn.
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

        // 4) Status indicators: draggable panel.
        if self.ext.indicators_hud {
            let (bhop, edgejump, jumpbug) = yandere_core::state::movement_activity();
            let mut rows: Vec<(&str, &str)> = Vec::new();
            if bhop {
                rows.push(("BHOP", "on"));
            }
            if edgejump {
                rows.push(("EDGEJUMP", "on"));
            }
            if jumpbug {
                rows.push(("JUMPBUG", "on"));
            }
            let speed = {
                let snapshot = state.snapshot();
                if snapshot.valid {
                    let v = snapshot.local_velocity;
                    Some(format!("{:.0} u/s", v.x.hypot(v.y)))
                } else {
                    None
                }
            };
            if let Some(ref speed) = speed {
                rows.insert(0, ("SPEED", speed.as_str()));
            }
            if rows.is_empty() && self.open {
                rows.push(("MOVEMENT", "idle"));
            }
            if !rows.is_empty() || self.open {
                let w = 150.0;
                let row_h = 24.0;
                let h = rows.len().max(1) as f32 * row_h + 4.0;
                let (x, y) = self.place_hud(2, w, h, screen_w, screen_h, row_h);
                dl.hud_panel(x, y, w, h, s.accent);
                for (i, (k, v)) in rows.iter().enumerate() {
                    let ry = y + 2.0 + i as f32 * row_h;
                    dl.rect(x + 4.0, ry + 8.0, 2.0, 8.0, s.text);
                    dl.text(x + 12.0, (ry + (row_h - th) * 0.5).floor(), k, s.text, 1.0);
                    let vw = dl.text_width(v, 1.0);
                    dl.text(
                        x + w - 12.0 - vw,
                        (ry + (row_h - th) * 0.5).floor(),
                        v,
                        s.text,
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

        // Weapon selection lives inside aimbot group (menu.core.cpp:225)
        if self.tab <= 1 {
            return;
        }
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
                    self.ext.skins_browsing = None;
                    self.skin_scroll = 0;
                }
                self.subtab = i;
                self.ui.close_overlays();
            }
            let selected = self.subtab == i;
            if selected {
                dl.rect(
                    bx + 6.0,
                    seg_y + seg_h - 2.0,
                    (btn_w - 12.0).max(1.0),
                    2.0,
                    s.accent,
                );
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

    /// Ragebot panel with only settings that `combat::run` actually reads.
    /// Aim and command-only AA controls connected to the active backend.
    fn draw_ragebot(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let mut settings = state.settings_mut();
        settings.combat.normalize_groups();
        let combat = &mut settings.combat;
        let col_w = (w - GAP) * 0.5;
        let right_x = x + col_w + GAP;
        let top_h = (h - GAP) * 0.56;
        let bottom_h = (h - GAP) * 0.44;

        self.ui.child(dl, x, y, col_w, top_h, true, s, |ui, dl| {
            ui.heading(dl, "Aimbot", s);
            ui.separator(dl, s);
            ui.combo(
                dl,
                "weapon group##rage",
                &mut combat.ragebot.weapon_group,
                &WEAPON_GROUPS,
                s,
            );
            let idx = combat.ragebot.weapon_group.min(5);
            combat.ragebot.weapon_group = idx;
            let wg = &mut combat.ragebot.groups[idx];
            ui.checkbox(dl, "enabled", &mut combat.ragebot.enabled, s);
            ui.checkbox(dl, "auto fire", &mut combat.ragebot.auto_fire, s);
            ui.checkbox(dl, "silent", &mut combat.ragebot.silent, s);
            ui.checkbox(dl, "nospread", &mut combat.ragebot.no_spread, s);
            ui.slider_f32(dl, "fov", &mut wg.max_fov, 1.0, 180.0, 0, " deg", s);
            ui.slider_i32(dl, "min damage", &mut wg.min_damage, 0, 130, "", s);
        });

        self.ui.child(
            dl,
            x,
            y + top_h + GAP,
            col_w,
            bottom_h,
            true,
            s,
            |ui, dl| {
                ui.heading(dl, "Target selection", s);
                ui.separator(dl, s);
                let idx = combat.ragebot.weapon_group.min(5);
                let wg = &mut combat.ragebot.groups[idx];
                ui.multicombo(dl, "hitboxes", &mut wg.hitboxes, &HITBOXES, s);
                ui.slider_f32(dl, "pointscale", &mut wg.pointscale, 0.0, 100.0, 0, "%", s);
                ui.checkbox(dl, "dynamic pointscale", &mut wg.dynamic_pointscale, s);
                ui.slider_i32(dl, "hitchance", &mut wg.hitchance, 0, 100, "%", s);
                ui.text(
                    dl,
                    "HC uses collision bounds; visibility is traced.",
                    s.text_dim,
                    0.8,
                );
            },
        );

        self.ui
            .child(dl, right_x, y, col_w, top_h, true, s, |ui, dl| {
                ui.heading(dl, "Overrides & timing", s);
                ui.text(dl, &yandere_core::state::combat_status(), s.text_dim, 0.8);
                ui.separator(dl, s);
                let idx = combat.ragebot.weapon_group.min(5);
                let wg = &mut combat.ragebot.groups[idx];
                ui.checkbox(dl, "hitchance override", &mut wg.hitchance_override, s);
                ui.popup(dl, "##hitchance_popup", POPUP_W, 56.0, s, |ui, dl| {
                    ui.slider_i32(
                        dl,
                        "value##hc",
                        &mut wg.hitchance_override_value,
                        1,
                        100,
                        "%",
                        s,
                    );
                });
                ui.checkbox(dl, "min damage override", &mut wg.min_damage_override, s);
                ui.popup(dl, "##mindamage_popup", POPUP_W, 56.0, s, |ui, dl| {
                    ui.slider_i32(
                        dl,
                        "value##md",
                        &mut wg.min_damage_override_value,
                        0,
                        130,
                        "",
                        s,
                    );
                });
                ui.checkbox(dl, "autostop##rage", &mut wg.autostop, s);
                ui.checkbox(dl, "air autostop##rage", &mut wg.air_autostop, s);
                ui.checkbox(dl, "prediction", &mut wg.extrapolation, s);
                ui.slider_i32(
                    dl,
                    "prediction ticks",
                    &mut wg.extrapolation_ticks,
                    1,
                    12,
                    "",
                    s,
                );
            });

        self.ui.child(
            dl,
            right_x,
            y + top_h + GAP,
            col_w,
            bottom_h,
            true,
            s,
            |ui, dl| {
                anti_aim_controls(ui, dl, &mut combat.antiaim, s);
            },
        );
    }

    /// Opt-in aim, recoil and crosshair-trigger controls for each weapon group.
    fn draw_legitbot(
        &mut self,
        dl: &mut DrawList,
        state: &GameState,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s: &Style,
    ) {
        let mut settings = state.settings_mut();
        settings.combat.normalize_groups();
        let combat = &mut settings.combat;
        let col_w = ((w - GAP) * 0.5).max(160.0);
        let right_x = x + col_w + GAP;
        let mut selected = combat.legit.weapons.min(5);
        let idx = selected;
        let wg = &mut combat.legit.groups[idx];

        self.ui.child(dl, x, y, col_w, h, true, s, |ui, dl| {
            ui.heading(dl, "Aimbot", s);
            ui.separator(dl, s);
            ui.combo(dl, "weapon group##legit", &mut selected, &WEAPON_GROUPS, s);
            ui.checkbox(dl, "enabled", &mut combat.legit.enabled, s);
            ui.checkbox(dl, "aimbot", &mut wg.aimbot, s);
            ui.checkbox(dl, "autostop##legit", &mut wg.autostop, s);
            ui.checkbox(dl, "autowall##legit", &mut wg.autowall, s);
            if wg.autowall {
                ui.slider_i32(dl, "min damage##legit", &mut wg.min_damage, 1, 100, "", s);
            }
            ui.slider_f32(dl, "fov", &mut wg.fov, 0.5, 30.0, 1, " deg", s);
            ui.slider_i32(dl, "smooth", &mut wg.smooth, 0, 100, "", s);
            ui.checkbox(dl, "humanize", &mut wg.humanize, s);
            ui.slider_i32(
                dl,
                "humanize strength",
                &mut wg.humanize_strength,
                0,
                100,
                "%",
                s,
            );
            ui.checkbox(dl, "rcs with aim", &mut wg.rcs, s);
            ui.checkbox(dl, "standalone rcs", &mut wg.standalone_rcs, s);
            ui.slider_i32(dl, "aim rcs strength", &mut wg.rcs_strength, 0, 100, "%", s);
            ui.slider_i32(
                dl,
                "standalone strength",
                &mut wg.standalone_rcs_strength,
                0,
                100,
                "%",
                s,
            );
            ui.slider_i32(
                dl,
                "rcs starts at shot",
                &mut wg.rcs_start_shots,
                1,
                10,
                "",
                s,
            );
        });

        self.ui.child(dl, right_x, y, col_w, h, true, s, |ui, dl| {
            ui.heading(dl, "Hitboxes", s);
            ui.separator(dl, s);
            ui.multicombo(dl, "hitboxes##legit", &mut wg.hitboxes, &LEGIT_HITBOXES, s);
            ui.separator(dl, s);
            ui.heading(dl, "Trigger", s);
            ui.checkbox(dl, "triggerbot", &mut wg.triggerbot, s);
            ui.checkbox(dl, "seed trigger", &mut wg.give_me_your_seed, s);
            ui.slider_i32(
                dl,
                "trigger delay",
                &mut wg.trigger_delay,
                0,
                1000,
                " ms",
                s,
            );
            ui.slider_i32(
                dl,
                "trigger hitchance",
                &mut wg.trigger_hitchance,
                0,
                100,
                "%",
                s,
            );
            ui.text(
                dl,
                "Seed trigger checks spread; no aim correction.",
                s.text_dim,
                0.85,
            );
        });
        combat.legit.weapons = selected.min(5);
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
        if self.need_refresh {
            let _ = self.storage.ensure_dir();
            self.config_list = self.storage.list().unwrap_or_default();
            self.need_refresh = false;
            if let Some(sel) = self.selected {
                if sel >= self.config_list.len() {
                    self.selected = None;
                }
            }
        }

        self.ui.child(dl, x, y, w, h, false, s, |ui, dl| {
            let avail_w = ui.avail_w();
            let top = ui.cursor();
            dl.text(top.x + 4.0, top.y + 4.0, "CONFIG LIBRARY", s.text, 1.0);
            dl.text(
                top.x + 4.0,
                top.y + 20.0,
                "Select a profile, then Load to apply",
                s.text_dim,
                1.0,
            );
            ui.advance(36.0);

            ui.text_input(
                dl,
                "new profile",
                &mut self.create_buf,
                64,
                "profile name...",
                s,
            );
            if ui.button(dl, "Create profile", 126.0, 26.0, s) && !self.create_buf.trim().is_empty()
            {
                let name = self.create_buf.trim().to_string();
                let mut snapshot = state.settings().clone();
                snapshot.active_profile = name.clone();
                if self.storage.save(&name, &snapshot).is_ok() {
                    *state.settings_mut() = snapshot;
                    self.status = format!("Created {name}.wb");
                    self.create_buf.clear();
                    self.need_refresh = true;
                } else {
                    self.status = "Could not create profile".to_string();
                }
            }
            ui.text_input(
                dl,
                "##cfg_search",
                &mut self.search_buf,
                64,
                "search configs...",
                s,
            );

            let btn_h = 28.0;
            let list_y = ui.cursor().y;
            let list_h = ((y + h) - list_y - btn_h - 42.0).max(80.0);
            let search = self.search_buf.to_lowercase();

            ui.child(dl, top.x, list_y, avail_w, list_h, true, s, |ui, dl| {
                let rw = ui.avail_w();
                let row_h = 40.0;
                let mut visible = 0usize;
                for (i, name) in self.config_list.iter().enumerate() {
                    if !search.is_empty() && !name.to_lowercase().contains(&search) {
                        continue;
                    }
                    let pos = ui.cursor();
                    if pos.y + row_h > list_y + list_h {
                        break;
                    }
                    let is_sel = self.selected == Some(i);
                    let is_hov = !ui.overlay_blocking() && ui.inside(pos.x, pos.y, rw, row_h);
                    if is_hov && ui.mouse_clicked() {
                        self.selected = Some(i);
                        self.confirm_delete = false;
                        self.confirm_reset = false;
                    }
                    if is_sel {
                        dl.rect_rounded(
                            pos.x + 2.0,
                            pos.y + 2.0,
                            rw - 4.0,
                            row_h - 4.0,
                            WIDGET_ROUNDING,
                            [18, 18, 18, 255],
                        );
                        dl.rect(pos.x + 3.0, pos.y + 7.0, 2.0, row_h - 14.0, s.text);
                    }
                    let tcol = if is_sel || is_hov { s.text } else { s.text_dim };
                    dl.text(
                        pos.x + 14.0,
                        pos.y + 7.0,
                        &dl.truncate(name, rw - 28.0, 1.0),
                        tcol,
                        1.0,
                    );
                    dl.text(
                        pos.x + 14.0,
                        pos.y + 23.0,
                        if is_sel {
                            "selected profile"
                        } else {
                            "local profile"
                        },
                        s.text_dim,
                        1.0,
                    );
                    dl.line(
                        pos.x + 12.0,
                        pos.y + row_h - 1.0,
                        pos.x + rw - 12.0,
                        pos.y + row_h - 1.0,
                        1.0,
                        s.border,
                    );
                    ui.advance(row_h);
                    visible += 1;
                }
                if visible == 0 {
                    let pos = ui.cursor();
                    dl.text(
                        pos.x + 10.0,
                        pos.y + 8.0,
                        "no configs found",
                        s.text_dim,
                        1.0,
                    );
                }
            });

            ui.set_cursor(top.x, list_y + list_h + 8.0);
            let sel_name = self
                .selected
                .and_then(|i| self.config_list.get(i))
                .map(|s| s.as_str())
                .unwrap_or("No profile selected");
            let summary = format!("{}  |  {}", self.status, sel_name);
            ui.text(
                dl,
                &dl.truncate(&summary, avail_w - 12.0, 1.0),
                s.text_dim,
                1.0,
            );

            let btn_w = (avail_w - ITEM_SPACING_X * 3.0) / 4.0;
            if ui.button(dl, "Load", btn_w, btn_h, s) {
                if let Some(i) = self.selected {
                    if let Some(name) = self.config_list.get(i) {
                        match self.storage.load(name) {
                            Ok(loaded) => {
                                let mut guard = state.settings_mut();
                                *guard = loaded;
                                yandere_config::hotkeys::finalize_binds(&mut guard);
                                self.status = format!("Loaded {name}.wb");
                            }
                            Err(_) => self.status = "Could not load profile".to_string(),
                        }
                    }
                }
            }
            ui.same_line();
            if ui.button(dl, "save", btn_w, btn_h, s) {
                if let Some(i) = self.selected {
                    if let Some(name) = self.config_list.get(i).cloned() {
                        let mut snapshot = state.settings().clone();
                        snapshot.active_profile = name.clone();
                        self.status = if self.storage.save(&name, &snapshot).is_ok() {
                            *state.settings_mut() = snapshot;
                            format!("Saved {name}.wb")
                        } else {
                            "Could not save profile".to_string()
                        };
                    }
                }
            }
            ui.same_line();
            if self.confirm_reset {
                if ui.button(dl, "confirm##reset", btn_w, btn_h, s) {
                    let mut defaults = yandere_config::Settings::default();
                    defaults.active_profile = DEFAULT_PROFILE.to_owned();
                    *state.settings_mut() = defaults;
                    self.status = format!("Defaults restored ({DEFAULT_PROFILE}.wb)");
                    self.confirm_reset = false;
                }
            } else if ui.button(dl, "reset", btn_w, btn_h, s) {
                self.confirm_reset = true;
                self.confirm_delete = false;
            }
            ui.same_line();
            if self.confirm_delete {
                if ui.button(dl, "confirm##del", btn_w, btn_h, s) {
                    if let Some(i) = self.selected {
                        if let Some(name) = self.config_list.get(i).cloned() {
                            if self.storage.remove(&name).is_ok() {
                                if state.settings().active_profile == name {
                                    state.settings_mut().active_profile =
                                        DEFAULT_PROFILE.to_owned();
                                }
                                self.selected = None;
                                self.need_refresh = true;
                                self.status = format!("Deleted {name}.wb");
                            } else {
                                self.status = "Could not delete profile".to_string();
                            }
                        }
                    }
                    self.confirm_delete = false;
                }
            } else if ui.button(dl, "delete", btn_w, btn_h, s) && self.selected.is_some() {
                self.confirm_delete = true;
                self.confirm_reset = false;
            }
        });
        // Create/load/reset replace the whole Settings object; refresh the
        // cached UI state so the next commit cannot restore stale controls.
        self.load_ui_settings(state);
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
