// Config block: DEFAULT_MENU_W/DEFAULT_MENU_H; все новые поля имеют serde(default),
// чтобы старые JSON-профили продолжали грузиться.

use serde::{Deserialize, Serialize};

use crate::constants::{DEFAULT_MENU_H, DEFAULT_MENU_W, DEFAULT_PROFILE};
use crate::ui_state::ExtendedUiState;

/// Weapon groups в ragebot: rifle, smg, pistol, shotgun, sniper, lmg.
pub const WEAPON_GROUP_COUNT: usize = 6;

/// Built-in CS2 `pak01` skyboxes native Source 2 loader.
pub const SKYBOX_NAMES: [&str; 20] = [
    "Map default",
    "Vertigo",
    "Mirage",
    "Dust 2",
    "Nuke",
    "Anubis",
    "Overpass",
    "Train",
    "Aztec",
    "Italy",
    "Office",
    "Cloudy",
    "Rain Night",
    "Daylight",
    "Jungle",
    "Sunset",
    "Overcast",
    "Rush Cloudy",
    "Inferno",
    "Convoy",
];

pub const SKYBOX_PATHS: [&str; 20] = [
    "",
    "materials/skybox/sky_de_vertigo_exr_c70a3937.vtex",
    "materials/skybox/sky_de_mirage_exr_71e5f2a1.vtex",
    "materials/skybox/sky_de_dust2_exr_908a35ba.vtex",
    "materials/skybox/sky_de_nuke_exr_f04e84b2.vtex",
    "materials/skybox/sky_de_annubis_exr_2c5e0b53.vtex",
    "materials/skybox/sky_de_overpass_01_exr_f8534391.vtex",
    "materials/skybox/sky_de_train03_exr_4fdb8a38.vtex",
    "materials/skybox/sky_hr_aztec_02_exr_f84f8de9.vtex",
    "materials/skybox/cs_italy_s2_skybox_sunset_2_exr_e56cedf6.vtex",
    "materials/skybox/sky_cs_office_45_0_exr_d0152542.vtex",
    "materials/skybox/sky_csgo_cloudy01_cube_pfm_f9a0b177.vtex",
    "materials/skybox/sky_rain_night_01_exr_8d775aee.vtex",
    "materials/skybox/sky_cs15_daylight01_hdr_cube_pfm_a4b050d1.vtex",
    "materials/skybox/jungle_cube_pfm_bc16d813.vtex",
    "materials/skybox/tests/src/lightingtest_sky_sunset_light_exr_f7b19a45.vtex",
    "materials/skybox/sky_overcast_01_exr_da4019b1.vtex",
    "materials/skybox/rush_cloudy_01a_exr_ae2e17c0.vtex",
    "materials/skybox/test/s2_de_inferno_sky01_exr_94895b8b.vtex",
    "materials/skybox/convoy_sky_001_exr_cd9c7418.vtex",
];

/// Game subfolders (relative to the game's `csgo` folder) scanned for
/// compiled loose skies.
const SKY_SCAN_DIRS: [&str; 2] = ["materials\\skybox", "materials\\skies"];

/// Stem fragments that mark utility textures rather than equipable skies.
const SKY_STEM_MARKERS: [&str; 3] = ["cloud", "fog", "rainsplash"];

/// Cached local sky list, rescanned at most every two seconds. Returns
/// `(label, absolute file path)` pairs in sorted label order. The `Arc` keeps
/// per-frame game-thread calls cheap (the scan cache itself is shared).
type LocalSkyCache = parking_lot::Mutex<(
    Option<std::time::Instant>,
    std::sync::Arc<[(String, String)]>,
)>;

pub fn local_skyboxes() -> std::sync::Arc<[(String, String)]> {
    static SKIES: std::sync::LazyLock<LocalSkyCache> =
        std::sync::LazyLock::new(|| parking_lot::Mutex::new((None, std::sync::Arc::new([]))));
    let mut cell = SKIES.lock();
    let stale = cell
        .0
        .is_none_or(|since| since.elapsed() >= std::time::Duration::from_secs(2));
    if stale {
        cell.1 = scan_local_skies().into();
        cell.0 = Some(std::time::Instant::now());
    }
    std::sync::Arc::clone(&cell.1)
}

/// The running game's `csgo` folder. Prefers the directory three levels above
/// the executed game binary (`...\game\bin\win64\cs2.exe` -> `...\game\csgo`),
/// then the working directory, then the standard Steam layout.
pub fn game_csgo_root() -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(game) = exe
            .parent()
            .and_then(|win64| win64.parent())
            .and_then(|bin| bin.parent())
        {
            candidates.push(game.join("csgo"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let text = cwd.to_string_lossy().replace('/', "\\");
        if let Some(pos) = text.find("bin\\win64") {
            candidates.push(std::path::PathBuf::from(format!("{}csgo", &text[..pos])));
        } else if text.ends_with("\\csgo") {
            candidates.push(cwd.clone());
        } else {
            candidates.push(cwd.join("csgo"));
        }
    }
    if let Ok(program_files) = std::env::var("ProgramFiles(x86)") {
        candidates.push(std::path::PathBuf::from(format!(
            "{program_files}\\Steam\\steamapps\\common\\Counter-Strike Global Offensive\\game\\csgo"
        )));
    }
    candidates.into_iter().find(|root| root.is_dir())
}

/// File name of a compiled texture (`x.vtex_c`) -> its resource stem (`x`).
/// Matches the full name because `Path::extension` would split `x.vtex_c` at
/// the final dot (yielding `c`) and never report a `vtex_c` extension.
fn compiled_vtex_stem(file_name: &str) -> Option<&str> {
    let split = file_name.len().checked_sub(".vtex_c".len())?;
    let stem = file_name.get(..split)?;
    file_name
        .get(split..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(".vtex_c"))
        .then_some(stem)
}

/// Pack stems end in `_exr_<8 hex digits>`; labels keep the readable part only.
fn sky_label(stem: &str) -> String {
    let readable = match stem.rfind("_exr_") {
        Some(pos) if stem.len() - pos == "_exr_".len() + 8 => &stem[..pos],
        _ => stem,
    };
    readable
        .replace("__", " ")
        .replace('_', " ")
        .trim()
        .to_owned()
}

fn scan_local_skies() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(root) = game_csgo_root() else {
        return out;
    };
    for dir in SKY_SCAN_DIRS {
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            let Some(stem) = compiled_vtex_stem(name) else {
                continue;
            };
            let lowered = stem.to_ascii_lowercase();
            if lowered.is_empty()
                || lowered.as_bytes()[0].is_ascii_digit()
                || SKY_STEM_MARKERS
                    .iter()
                    .any(|marker| lowered.contains(marker))
            {
                continue;
            }
            out.push((sky_label(stem), path.to_string_lossy().to_string()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// RGBA colour used by every visual setting.
pub type Rgba = [u8; 4];

/// One chams layer. `material` indexes `yandere_resources::CHAM_MATERIALS`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ChamsMaterialLayer {
    pub enabled: bool,
    pub material: usize,
    pub color: Rgba,
}

impl Default for ChamsMaterialLayer {
    fn default() -> Self {
        Self {
            enabled: false,
            material: 3,
            color: [173, 192, 255, 150],
        }
    }
}

/// Up to three layers per chams target: primary, ignore-z, overlay.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ChamsPreset {
    pub enabled: bool,
    pub primary: ChamsMaterialLayer,
    pub secondary: ChamsMaterialLayer,
    pub overlay: ChamsMaterialLayer,
}

/// Player and viewmodel chams presets. Everything is off by default.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ChamsSettings {
    pub enemy: ChamsPreset,
    pub team: ChamsPreset,
    pub local: ChamsPreset,
    pub weapon: ChamsPreset,
    pub arms: ChamsPreset,
    pub ragdoll: Vec<ChamsPreset>,
}

impl Default for ChamsSettings {
    fn default() -> Self {
        Self {
            enemy: ChamsPreset::default(),
            team: ChamsPreset::default(),
            local: ChamsPreset::default(),
            weapon: ChamsPreset::default(),
            arms: ChamsPreset::default(),
            ragdoll: vec![ChamsPreset::default(); 3],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GrenadeSettings {
    /// Preview the flight path, bounces and landing point before release.
    pub trajectory: bool,
    pub trajectory_color: Rgba,
    /// Soft glow behind the predicted path (Line style only).
    pub trajectory_glow: bool,
    /// Path line thickness in pixels.
    pub trajectory_width: f32,
    /// Warn about dangerous grenades near the local player.
    pub warnings: bool,
    pub warning_radius: f32,
}

impl Default for GrenadeSettings {
    fn default() -> Self {
        Self {
            trajectory: false,
            trajectory_color: [255, 196, 92, 220],
            trajectory_glow: true,
            trajectory_width: 1.5,
            warnings: false,
            warning_radius: 6.0,
        }
    }
}

/// Ambience controls. Values are stored even when the engine backend is not
/// active, so switching to an available backend never loses a user's setup.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AmbienceSettings {
    pub skybox: bool,
    pub skybox_idx: usize,
    /// Optional user supplied compiled Source 2 cubemap (`.vtex_c`).
    pub custom_skybox_file: String,
    /// Engine-light night pass. This intentionally does not use post-processing.
    pub night_shader: bool,
    pub night_shader_strength: f32,
    pub skybox_color: bool,
    pub sky_color: Rgba,
    pub cloud_color: Rgba,
    pub sun_color: Rgba,
    pub world_material: bool,
    pub world_material_type: usize,
    pub world_material_color: Rgba,
    /// Rewrites world-node tint colors during scene draw. Guarded + restored.
    pub world_color: bool,
    pub world_color_tint: Rgba,
    pub lighting: bool,
    pub lighting_intensity: f32,
    pub lighting_color: Rgba,
    /// Skip the scene-system skybox draw entirely (3D skybox removal).
    pub remove_3d_skybox: bool,
    /// Skip the fog setup pass (skybox/global fog removal).
    pub remove_skybox_fog: bool,
    pub fog: bool,
    pub fog_density: f32,
    pub fog_color: Rgba,
    /// Engine-side `fog_override_end` used when `fog` is on.
    pub fog_end: f32,
    pub weather_on: bool,
    /// 0 snow, 1 rain, 2 stars; rendered in world space by our particle renderer.
    pub weather: usize,
    pub weather_color: Rgba,
    /// Particle density, mapped to a bounded local particle budget.
    pub weather_density: f32,
    pub weather_speed: f32,
    pub weather_wind: f32,
    #[serde(default)]
    pub wet_world: bool,
    #[serde(default = "default_wet_density")]
    pub wet_world_density: f32,
    #[serde(default = "default_wet_speed")]
    pub wet_world_speed: f32,
    #[serde(default)]
    pub rain_lightning: bool,
    #[serde(default = "default_lightning_color")]
    pub rain_lightning_color: Rgba,
    #[serde(default = "default_lightning_interval")]
    pub rain_lightning_interval: f32,
    #[serde(default = "default_lightning_duration")]
    pub rain_lightning_duration: f32,
    #[serde(default = "default_lightning_width")]
    pub rain_lightning_width: f32,
    #[serde(default = "default_lightning_height")]
    pub rain_lightning_height: f32,
    #[serde(default = "default_lightning_distance")]
    pub rain_lightning_distance: f32,
    #[serde(default = "default_lightning_branches")]
    pub rain_lightning_branches: i32,
    #[serde(default = "default_lightning_volume")]
    pub rain_lightning_volume: f32,
    #[serde(default = "default_true")]
    pub rain_lightning_flash: bool,
    #[serde(default = "default_true")]
    pub rain_lightning_sound: bool,
    pub ambient_particles: bool,
    /// 0 fireflies, 1 embers.
    pub particle_style: usize,
    pub particle_color: Rgba,
    pub particle_density: f32,
    pub bloom: bool,
    pub bloom_strength: f32,
    pub gamma: bool,
    pub gamma_value: f32,
    pub dof: bool,
    pub dof_near_blurry: f32,
    pub dof_far_blurry: f32,
    /// Reduces smoke rendering through the confirmed smoke cvars.
    pub smoke_removal: bool,
    /// 3D volumetric ground snow drifts lying on world geometry.
    #[serde(default)]
    pub deep_snow: bool,
    #[serde(default = "default_deep_snow_depth")]
    pub deep_snow_depth: f32,
    #[serde(default = "default_deep_snow_ground")]
    pub deep_snow_ground: f32,
    #[serde(default = "default_deep_snow_drifts")]
    pub deep_snow_drifts: f32,
    #[serde(default = "default_deep_snow_distance")]
    pub deep_snow_distance: f32,
    #[serde(default = "default_deep_snow_color")]
    pub deep_snow_color: Rgba,
    #[serde(default = "default_deep_snow_sparkle")]
    pub deep_snow_sparkle: f32,
}

fn default_deep_snow_depth() -> f32 {
    7.0
}
fn default_deep_snow_ground() -> f32 {
    2.2
}
fn default_deep_snow_drifts() -> f32 {
    0.65
}
fn default_deep_snow_distance() -> f32 {
    2560.0
}
fn default_deep_snow_color() -> Rgba {
    [232, 240, 252, 255]
}
fn default_deep_snow_sparkle() -> f32 {
    0.65
}

fn default_wet_density() -> f32 {
    1.5
}
fn default_wet_speed() -> f32 {
    1.0
}
fn default_lightning_color() -> Rgba {
    [200, 230, 255, 255]
}
fn default_lightning_interval() -> f32 {
    6.0
}
fn default_lightning_duration() -> f32 {
    0.3
}
fn default_lightning_width() -> f32 {
    2.5
}
fn default_lightning_height() -> f32 {
    1800.0
}
fn default_lightning_distance() -> f32 {
    900.0
}
fn default_lightning_branches() -> i32 {
    3
}
fn default_lightning_volume() -> f32 {
    0.65
}
fn default_true() -> bool {
    true
}

impl Default for AmbienceSettings {
    fn default() -> Self {
        Self {
            skybox: false,
            skybox_idx: 0,
            custom_skybox_file: String::new(),
            night_shader: false,
            night_shader_strength: 0.72,
            skybox_color: false,
            sky_color: [120, 165, 220, 255],
            cloud_color: [220, 225, 235, 255],
            sun_color: [255, 235, 190, 255],
            world_material: false,
            world_material_type: 0,
            world_material_color: [200, 200, 200, 255],
            world_color: false,
            world_color_tint: [200, 220, 255, 255],
            lighting: false,
            lighting_intensity: 1.0,
            lighting_color: [255, 255, 255, 255],
            remove_3d_skybox: false,
            remove_skybox_fog: false,
            fog: false,
            fog_density: 0.25,
            fog_color: [180, 195, 215, 255],
            fog_end: 4000.0,
            weather_on: false,
            weather: 0,
            weather_color: [220, 230, 245, 255],
            weather_density: 1000.0,
            weather_speed: 1.0,
            wet_world: false,
            wet_world_density: 1.5,
            wet_world_speed: 1.0,
            rain_lightning: false,
            rain_lightning_color: default_lightning_color(),
            rain_lightning_interval: default_lightning_interval(),
            rain_lightning_duration: default_lightning_duration(),
            rain_lightning_width: default_lightning_width(),
            rain_lightning_height: default_lightning_height(),
            rain_lightning_distance: default_lightning_distance(),
            rain_lightning_branches: default_lightning_branches(),
            rain_lightning_volume: default_lightning_volume(),
            rain_lightning_flash: true,
            rain_lightning_sound: true,
            weather_wind: 0.3,
            ambient_particles: false,
            particle_style: 0,
            particle_color: [255, 193, 105, 210],
            particle_density: 120.0,
            bloom: false,
            bloom_strength: 0.5,
            gamma: false,
            gamma_value: 2.2,
            dof: false,
            dof_near_blurry: 10.0,
            dof_far_blurry: 40.0,
            smoke_removal: false,
            deep_snow: false,
            deep_snow_depth: default_deep_snow_depth(),
            deep_snow_ground: default_deep_snow_ground(),
            deep_snow_drifts: default_deep_snow_drifts(),
            deep_snow_distance: default_deep_snow_distance(),
            deep_snow_color: default_deep_snow_color(),
            deep_snow_sparkle: default_deep_snow_sparkle(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewmodelSettings {
    /// Viewmodel FOV override used while `adjust` is on.
    pub fov: f32,
    /// x, y, z, fov — same layout as the C++ viewmodel offset helper.
    pub offset: [f32; 4],
    pub thirdperson: bool,
    pub camera_smoothing: bool,
    /// Legacy response setting mapped to screen-space shutter duration.
    pub camera_smoothing_seconds: f32,
    pub tp_dist: f32,
    pub tp_hull: f32,
    /// Overlay/input layout:/`fov_value`: world FOV override (not while scoped).
    pub fov_override: bool,
    pub fov_value: f32,
    /// Scoped FOV override.
    pub scoped_fov_override: bool,
    pub scoped_fov: f32,
    /// Overlay/input layout:/`aspect_ratio_value`.
    pub aspect_enabled: bool,
    pub aspect_value: f32,
    /// Overlay/input layout:/`enabled`: viewmodel adjust master.
    pub adjust: bool,
    pub custom_scope: bool,
    /// Hide native sniper mask. Custom scope also requests this removal.
    pub remove_scope: bool,
    /// Reduce or remove flashbang blind alpha (`m_flFlashMaxAlpha`).
    pub remove_flash: bool,
    pub flash_alpha: f32,
    /// Remove visual weapon recoil / aim punch from the camera view.
    pub no_visual_recoil: bool,
    /// 0: gradient, 1: fixed one-pixel black full-screen lines.
    pub custom_scope_mode: usize,
    pub custom_scope_gap: f32,
    pub custom_scope_length: f32,
    pub custom_scope_color: Rgba,
    #[serde(default)]
    pub china_hat: bool,
    #[serde(default = "default_china_hat_color")]
    pub china_hat_color: Rgba,
    #[serde(default)]
    pub china_hat_rainbow: bool,
    #[serde(default = "default_china_hat_radius")]
    pub china_hat_radius: f32,
    #[serde(default)]
    pub angel_wings: bool,
    #[serde(default = "default_angel_wings_color")]
    pub angel_wings_color: Rgba,
    #[serde(default)]
    pub angel_wings_rainbow: bool,
    #[serde(default = "default_angel_wings_scale")]
    pub angel_wings_scale: f32,
}

fn default_china_hat_color() -> Rgba {
    [224, 104, 154, 165]
}
fn default_china_hat_radius() -> f32 {
    18.0
}
fn default_angel_wings_color() -> Rgba {
    [245, 248, 255, 210]
}
fn default_angel_wings_scale() -> f32 {
    1.0
}

impl Default for ViewmodelSettings {
    fn default() -> Self {
        Self {
            fov: 68.0,
            offset: [0.0, 0.0, 0.0, 68.0],
            thirdperson: false,
            camera_smoothing: false,
            camera_smoothing_seconds: 0.06,
            tp_dist: 120.0,
            tp_hull: 6.0,
            fov_override: false,
            fov_value: 90.0,
            scoped_fov_override: false,
            scoped_fov: 45.0,
            aspect_enabled: false,
            aspect_value: 1.333,
            adjust: false,
            custom_scope: false,
            remove_scope: false,
            remove_flash: false,
            flash_alpha: 0.0,
            no_visual_recoil: false,
            custom_scope_mode: 0,
            custom_scope_gap: 10.0,
            custom_scope_length: 160.0,
            custom_scope_color: [255, 190, 225, 220],
            china_hat: false,
            china_hat_color: default_china_hat_color(),
            china_hat_rainbow: false,
            china_hat_radius: default_china_hat_radius(),
            angel_wings: false,
            angel_wings_color: default_angel_wings_color(),
            angel_wings_rainbow: false,
            angel_wings_scale: default_angel_wings_scale(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TracerSettings {
    pub bullet_tracers: bool,
    /// 0 beam, 1 Yandere hearts, 2 laser, 3 pulse, 4 lightning.
    pub tracer_style: usize,
    pub tracer_width: f32,
    pub tracer_lifetime: f32,
    pub tracer_color: Rgba,
    pub tracer_length: f32,
    pub hit_marker: bool,
    /// 0 = Screen, 1 = World 3D, 2 = Both.
    pub hit_marker_type: usize,
    pub hit_color: Rgba,
    pub hit_effect: bool,
    /// 0 = Pulse, 1 = Chromatic ring, 2 = Shards.
    pub hit_effect_type: usize,
    pub kill_effect: bool,
    /// 0 = Crimson burst, 1 = Soul ring, 2 = Yandere hearts.
    pub kill_effect_type: usize,
    /// Popping world-space damage numbers styled after Fortnite.
    #[serde(default)]
    pub fortnite_damage: bool,
    /// Standalone bullet impact markers (independent of bullet tracers).
    #[serde(default)]
    pub bullet_impacts: bool,
    /// 0 = Sparks, 1 = 3D Box, 2 = 3D Cross.
    #[serde(default)]
    pub bullet_impact_type: usize,
    #[serde(default = "default_bullet_impact_color")]
    pub bullet_impact_color: Rgba,
    #[serde(default = "default_bullet_impact_lifetime")]
    pub bullet_impact_lifetime: f32,
}

fn default_bullet_impact_color() -> Rgba {
    [130, 195, 255, 220]
}
fn default_bullet_impact_lifetime() -> f32 {
    3.0
}

impl Default for TracerSettings {
    fn default() -> Self {
        Self {
            bullet_tracers: false,
            tracer_style: 0,
            tracer_width: 1.5,
            tracer_lifetime: 1.0,
            tracer_color: [164, 204, 232, 220],
            tracer_length: 24.0,
            hit_marker: false,
            hit_marker_type: 0,
            hit_color: [255, 236, 160, 255],
            hit_effect: false,
            hit_effect_type: 0,
            kill_effect: false,
            kill_effect_type: 0,
            fortnite_damage: false,
            bullet_impacts: false,
            bullet_impact_type: 1,
            bullet_impact_color: default_bullet_impact_color(),
            bullet_impact_lifetime: default_bullet_impact_lifetime(),
        }
    }
}

/// HUD overlays. These stay off until a real data source is wired.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct HudSettings {
    pub radar: bool,
    pub binds: bool,
    pub spectators: bool,
    pub events: bool,
    pub connection: bool,
    pub performance: bool,
}

impl Default for HudSettings {
    fn default() -> Self {
        Self {
            radar: false,
            binds: false,
            spectators: false,
            events: false,
            connection: false,
            performance: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemEspSettings {
    /// One entry per `yandere_resources::WEAPON_GROUPS`.
    pub groups: Vec<bool>,
    pub enabled: bool,
    pub max_distance: f32,
    pub display: usize,
    pub color: Rgba,
}

impl Default for ItemEspSettings {
    fn default() -> Self {
        Self {
            groups: vec![false; 6],
            enabled: false,
            max_distance: 20.0,
            display: 0,
            color: [180, 200, 230, 220],
        }
    }
}

/// Everything under the Visuals tab.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualSettings {
    pub chams: ChamsSettings,
    pub grenade: GrenadeSettings,
    /// Read-only inferno/fire hull overlay.
    pub fire_area: bool,
    pub fire_area_color: Rgba,
    pub ambience: AmbienceSettings,
    pub viewmodel: ViewmodelSettings,
    pub tracers: TracerSettings,
    pub hud: HudSettings,
    pub items: ItemEspSettings,
}

impl Default for VisualSettings {
    fn default() -> Self {
        Self {
            chams: ChamsSettings::default(),
            grenade: GrenadeSettings::default(),
            fire_area: false,
            fire_area_color: [255, 120, 60, 180],
            ambience: AmbienceSettings::default(),
            viewmodel: ViewmodelSettings::default(),
            tracers: TracerSettings::default(),
            hud: HudSettings::default(),
            items: ItemEspSettings::default(),
        }
    }
}

/// One equipped inventory item. `def_index` is an item definition index,
/// `paint_index` indexes `PAINT_KITS` in the skin catalog.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppliedSkin {
    pub def_index: i16,
    pub paint_index: usize,
    /// Actual Valve paint-kit ID, independent of UI catalog ordering.
    pub paint_kit_id: u32,
    pub custom_name: String,
    pub wear: f32,
    pub seed: i32,
    pub stattrak: bool,
}

impl Default for AppliedSkin {
    fn default() -> Self {
        Self {
            def_index: 0,
            paint_index: 0,
            paint_kit_id: 0,
            custom_name: String::new(),
            wear: 0.01,
            seed: 0,
            stattrak: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StickerSlot {
    pub sticker_id: i32,
    pub x: f32,
    pub y: f32,
    pub rotation: f32,
    pub scale: f32,
}

/// Everything under the Skins/Inventory tab.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SkinSettings {
    pub enabled: bool,
    /// Explicit Apply command; committed with settings, never saved to profiles.
    #[serde(skip)]
    pub apply_revision: u64,
    pub selected_item: usize,
    pub agent_enabled: bool,
    pub agent_def_index: i16,
    /// Local loose agent model (`characters/models/...vmdl`); overrides the
    /// catalog agent while enabled. Files live in the game's csgo folder.
    pub custom_model_enabled: bool,
    pub custom_model_path: String,
    pub applied: Vec<AppliedSkin>,
    pub stickers: Vec<StickerSlot>,
    pub charms: Vec<StickerSlot>,
    pub knife: AppliedSkin,
    pub gloves: AppliedSkin,
    pub agent: String,
    pub agent_voice: String,
    pub inspect_yaw: f32,
    pub inspect_pitch: f32,
    pub inspect_zoom: f32,
}

impl Default for SkinSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            selected_item: 0,
            apply_revision: 0,
            agent_enabled: false,
            agent_def_index: 0,
            custom_model_enabled: false,
            custom_model_path: String::new(),
            applied: Vec::new(),
            stickers: vec![StickerSlot::default(); 5],
            charms: vec![StickerSlot::default(); 2],
            knife: AppliedSkin::default(),
            gloves: AppliedSkin::default(),
            agent: "tm_phoenix".to_owned(),
            agent_voice: "default".to_owned(),
            inspect_yaw: 0.0,
            inspect_pitch: 0.0,
            inspect_zoom: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MovementBind {
    /// Zero is the standard empty binding (always active).
    pub key: u16,
    /// 0 always, 1 hold, 2 toggle.
    pub mode: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MovementSettings {
    pub pixel_surf: bool,
    pub pixel_surf_silent: bool,
    /// Search cone in degrees, centered on the camera yaw, for the edge guide /
    /// smart edgebug; 360 scans the full circle.
    pub edge_fov: f32,
    pub prediction_bhop: bool,
    pub edge_guide_bind: MovementBind,
    pub surf_bind: MovementBind,
    pub bhop_bind: MovementBind,
    pub edgejump_bind: MovementBind,
    pub jumpbug_bind: MovementBind,
    pub acceleration: f32,
    pub turn_boost: f32,
    pub obstacle_avoidance: bool,
    pub jumpbug: bool,
    /// Overlay/input layout: crouch on the jump tick for lower jumps.
    pub mini_jump: bool,
    pub edgejump: bool,
    pub edgestop: bool,
    pub edgebug: bool,
    /// Key-directed air strafe; works independently of the view-directed Auto strafe toggle.
    pub strafe_assist: bool,
    pub last_input_priority: bool,
    pub fast_ladder: bool,
    pub super_toss: bool,
    /// Legacy Auto Peek controls. Not shown or used at runtime any more;
    /// `finalize_binds` migrates them into `combat.quickpeek` once.
    pub auto_peek: bool,
    pub auto_peek_bind: MovementBind,
    /// 0 = On Shot, 1 = Default.
    pub auto_peek_mode: usize,
    pub slow_walk: bool,
    pub slow_walk_bind: MovementBind,
    /// Analog movement scale during slow walk (0.10..=0.80).
    pub slow_walk_speed: f32,
    /// Preserve native world-space movement after an otherwise uncorrected command yaw edit.
    /// Does not rotate the camera or replace movement owned by another controller.
    pub movement_fix: bool,
}

impl Default for MovementSettings {
    fn default() -> Self {
        Self {
            pixel_surf: false,
            pixel_surf_silent: true,
            edge_fov: 180.0,
            prediction_bhop: true,
            edge_guide_bind: MovementBind { key: 0x06, mode: 1 },
            surf_bind: MovementBind { key: 0x05, mode: 1 },
            bhop_bind: MovementBind::default(),
            edgejump_bind: MovementBind::default(),
            jumpbug_bind: MovementBind::default(),
            acceleration: 1.0,
            turn_boost: 1.0,
            obstacle_avoidance: false,
            jumpbug: false,
            mini_jump: false,
            edgejump: false,
            edgestop: false,
            edgebug: false,
            strafe_assist: false,
            last_input_priority: true,
            fast_ladder: false,
            super_toss: false,
            auto_peek: false,
            auto_peek_bind: MovementBind { key: 0, mode: 1 },
            auto_peek_mode: 0,
            slow_walk: false,
            slow_walk_bind: MovementBind { key: 0x10, mode: 1 },
            slow_walk_speed: 0.34,
            movement_fix: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GrenadeAutoSettings {
    pub he_release: bool,
    pub he_min_damage: i32,
    pub molotov_release: bool,
    pub molotov_max_distance: f32,
}

impl Default for GrenadeAutoSettings {
    fn default() -> Self {
        Self {
            he_release: false,
            he_min_damage: 40,
            molotov_release: false,
            molotov_max_distance: 8.0,
        }
    }
}

/// Nade helper: draws stored lineups loaded from `<configs>/nades/*.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct NadeHelperSettings {
    pub enabled: bool,
    /// Draw the stored flight path of nearby lineups.
    pub paths: bool,
    /// Draw the "stand here" marker.
    pub stand: bool,
    /// Draw the "aim here" guide line.
    pub aim: bool,
    /// Draw the lineup label next to the stand marker.
    pub labels: bool,
    /// Per-family filter: he, flash, smoke, molotov, decoy.
    pub filters: [bool; 5],
    /// Maximum distance (metres) at which lineups are drawn.
    pub max_distance: f32,
    /// Hold to snap the view angles to the nearest lineup's throw angles.
    pub aim_bind: MovementBind,
}

impl Default for NadeHelperSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            paths: true,
            stand: true,
            aim: true,
            labels: true,
            filters: [true; 5],
            max_distance: 40.0,
            aim_bind: MovementBind { key: 0, mode: 1 },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AutobuySettings {
    pub enabled: bool,
    pub primary: usize,
    pub secondary: usize,
    pub armor: bool,
    pub defuser: bool,
    pub taser: bool,
    pub grenades: [bool; 5],
}

impl Default for AutobuySettings {
    fn default() -> Self {
        Self {
            enabled: false,
            primary: 0,
            secondary: 0,
            armor: true,
            defuser: true,
            taser: false,
            grenades: [true, true, true, true, false],
        }
    }
}

/// Hit/death sounds. Sound assets are local to this project.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub hit_sound: bool,
    pub hit_sound_type: usize,
    pub hit_sound_volume: f32,
    pub death_sound: bool,
    pub death_sound_type: usize,
    pub death_sound_volume: f32,
    pub custom_hit_sound: String,
    pub custom_death_sound: String,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            hit_sound: false,
            hit_sound_type: 3,
            hit_sound_volume: 25.0,
            death_sound: false,
            death_sound_type: 2,
            death_sound_volume: 20.0,
            custom_hit_sound: "hit.wav".to_owned(),
            custom_death_sound: "kill.wav".to_owned(),
        }
    }
}

/// Complete user configuration, serialized as a single compact JSON object.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub menu: MenuSettings,
    pub combat: CombatSettings,
    pub esp: EspSettings,
    pub misc: MiscSettings,
    pub visual: VisualSettings,
    #[serde(default)]
    pub postprocess: PostProcessSettings,
    pub skins: SkinSettings,
    /// Serialized mirror of the legacy C++ menu controls.
    pub ui: ExtendedUiState,
    /// Name of the profile that owns these settings, without `.wb`.
    #[serde(default = "default_active_profile")]
    pub active_profile: String,
}

fn default_active_profile() -> String {
    DEFAULT_PROFILE.to_owned()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            menu: MenuSettings::default(),
            combat: CombatSettings::default(),
            esp: EspSettings::default(),
            misc: MiscSettings::default(),
            visual: VisualSettings::default(),
            postprocess: PostProcessSettings::default(),
            skins: SkinSettings::default(),
            ui: ExtendedUiState::default(),
            active_profile: default_active_profile(),
        }
    }
}

/// Menu position, size, accent colour and open-state.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PostProcessSettings {
    pub enabled: bool,
    /// 0=Custom, 1=Competitive, 2=Vibrant, 3=Cinematic, 4=High Contrast, 5=Cold, 6=Warm, 7=Night Vision, 8=Desaturated
    pub preset: usize,
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub temperature: f32,
    pub tint: f32,
    pub gamma: f32,
    pub nightmode: f32,
    pub vignette: f32,
    pub sharpen: f32,
    pub clarity: f32,
    pub hdr_toning: f32,
    pub bloom: f32,
    pub world_tint: [u8; 4],
    pub world_tint_strength: f32,
    pub motion_blur: bool,
    pub motion_blur_strength: f32,
    pub motion_blur_forward: bool,
    pub motion_blur_shutter: f32,
    pub motion_blur_max_pixels: f32,
}

impl Default for PostProcessSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: 0,
            exposure: 0.0,
            contrast: 1.0,
            highlights: 0.0,
            shadows: 0.0,
            saturation: 1.0,
            vibrance: 0.0,
            temperature: 0.0,
            tint: 0.0,
            gamma: 1.0,
            nightmode: 0.0,
            vignette: 0.0,
            sharpen: 0.0,
            clarity: 0.0,
            hdr_toning: 0.0,
            bloom: 0.0,
            world_tint: [140, 175, 255, 255],
            world_tint_strength: 0.0,
            motion_blur: false,
            motion_blur_strength: 0.8,
            motion_blur_forward: true,
            motion_blur_shutter: 180.0,
            motion_blur_max_pixels: 32.0,
        }
    }
}

impl PostProcessSettings {
    pub fn apply_preset(&mut self, preset: usize) {
        self.preset = preset;
        match preset {
            1 => {
                // Competitive
                self.exposure = 0.08;
                self.contrast = 1.12;
                self.saturation = 1.15;
                self.vibrance = 0.35;
                self.temperature = 0.0;
                self.tint = 0.0;
                self.gamma = 0.95;
                self.nightmode = 0.0;
                self.vignette = 0.0;
                self.sharpen = 0.55;
            }
            2 => {
                // Vibrant
                self.exposure = 0.05;
                self.contrast = 1.10;
                self.saturation = 1.38;
                self.vibrance = 0.55;
                self.temperature = 0.06;
                self.tint = 0.0;
                self.gamma = 1.0;
                self.nightmode = 0.0;
                self.vignette = 0.08;
                self.sharpen = 0.30;
            }
            3 => {
                // Cinematic
                self.exposure = -0.05;
                self.contrast = 1.22;
                self.saturation = 0.92;
                self.vibrance = 0.20;
                self.temperature = -0.10;
                self.tint = 0.05;
                self.gamma = 1.05;
                self.nightmode = 0.0;
                self.vignette = 0.35;
                self.sharpen = 0.25;
            }
            4 => {
                // High Contrast
                self.exposure = 0.0;
                self.contrast = 1.38;
                self.saturation = 1.08;
                self.vibrance = 0.15;
                self.temperature = 0.0;
                self.tint = 0.0;
                self.gamma = 1.0;
                self.nightmode = 0.0;
                self.vignette = 0.12;
                self.sharpen = 0.40;
            }
            5 => {
                // Cold
                self.exposure = 0.0;
                self.contrast = 1.08;
                self.saturation = 0.95;
                self.vibrance = 0.15;
                self.temperature = -0.35;
                self.tint = -0.05;
                self.gamma = 1.0;
                self.nightmode = 0.0;
                self.vignette = 0.15;
                self.sharpen = 0.20;
            }
            6 => {
                // Warm
                self.exposure = 0.04;
                self.contrast = 1.06;
                self.saturation = 1.12;
                self.vibrance = 0.25;
                self.temperature = 0.32;
                self.tint = 0.04;
                self.gamma = 1.0;
                self.nightmode = 0.0;
                self.vignette = 0.12;
                self.sharpen = 0.20;
            }
            7 => {
                // Night Vision
                self.exposure = 0.18;
                self.contrast = 1.25;
                self.saturation = 0.30;
                self.vibrance = 0.0;
                self.temperature = -0.15;
                self.tint = -0.55;
                self.gamma = 0.85;
                self.nightmode = 0.35;
                self.vignette = 0.45;
                self.sharpen = 0.50;
            }
            8 => {
                // Desaturated
                self.exposure = 0.0;
                self.contrast = 1.18;
                self.saturation = 0.22;
                self.vibrance = 0.0;
                self.temperature = -0.05;
                self.tint = 0.0;
                self.gamma = 1.0;
                self.nightmode = 0.0;
                self.vignette = 0.20;
                self.sharpen = 0.30;
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuLayout {
    Sidebar,
    #[default]
    TopTabs,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuSettings {
    pub layout: MenuLayout,
    pub open: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// RGBA accent colour.
    pub accent: [u8; 4],
    /// Virtual-key code of the menu toggle (VK_INSERT by default).
    pub toggle_key: u32,
    /// Show developer/debug render controls when enabled.
    pub developer: bool,
}

impl Default for MenuSettings {
    fn default() -> Self {
        Self {
            layout: MenuLayout::TopTabs,
            open: false,
            x: 0.0,
            y: 0.0,
            w: DEFAULT_MENU_W,
            h: DEFAULT_MENU_H,
            accent: [224, 104, 154, 255],
            toggle_key: 0x2D,
            developer: false,
        }
    }
}

/// Per-weapon-group ragebot settings (как settings::combat::ragebot::group в C++ меню).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WeaponGroup {
    pub max_fov: f32,
    pub min_damage: i32,
    /// head, chest, stomach, arms, legs, feet.
    pub hitboxes: [bool; 6],
    pub pointscale: f32,
    pub dynamic_pointscale: bool,
    pub hitchance: i32,
    pub hitchance_override: bool,
    pub hitchance_override_value: i32,
    pub min_damage_override: bool,
    pub min_damage_override_value: i32,
    pub lethal_damage: bool,
    pub autostop: bool,
    /// Air braking uses selected-target HC feedback, independent of jump phase.
    pub air_autostop: bool,
    /// Auto-scope sniper rifles when a valid target is acquired.
    pub auto_scope: bool,
    /// Continue braking between shots while a target remains in sight.
    pub stop_between_shots: bool,
    /// Brake briefly on the landing tick after being airborne.
    pub stop_on_land: bool,
    /// Iterative spread-weighted aimpoint refinement + lower fallback hitchance.
    pub force_shot: bool,
    pub force_shot_hitchance: i32,
    /// Hold shot while target/spread is settling unless lethal or damage threshold passes.
    pub delay_shot: bool,
    pub delay_shot_damage: bool,
    /// Extra refinement pass on selected aimpoints.
    pub double_precision: bool,
    pub extrapolation: bool,
    pub extrapolation_ticks: i32,
    /// Стрельба по записанной позиции из прошлого (backtrack).
    pub backtrack: bool,
    pub backtrack_ticks: i32,
}

impl Default for WeaponGroup {
    fn default() -> Self {
        Self {
            max_fov: 180.0,
            min_damage: 0,
            hitboxes: [true, true, false, false, false, false],
            pointscale: 0.0,
            dynamic_pointscale: false,
            hitchance: 0,
            hitchance_override: false,
            hitchance_override_value: 60,
            min_damage_override: false,
            min_damage_override_value: 0,
            lethal_damage: false,
            autostop: false,
            air_autostop: false,
            auto_scope: true,
            stop_between_shots: false,
            stop_on_land: false,
            force_shot: false,
            force_shot_hitchance: 35,
            delay_shot: false,
            delay_shot_damage: false,
            double_precision: false,
            extrapolation: false,
            extrapolation_ticks: 1,
            backtrack: false,
            backtrack_ticks: 6,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RagebotSettings {
    pub enabled: bool,
    pub auto_fire: bool,
    pub silent: bool,
    pub no_spread: bool,
    /// 0 none, 1 fire only when the current server seed hits, 2 compensate spread.
    pub spread_mode: usize,
    pub knifebot: bool,
    pub auto_revolver: bool,
    pub duck_peek_assist: bool,
    pub limiters: bool,
    /// Maximum angular slew rate (deg/sec) when limiters are enabled.
    pub aim_speed: f32,
    /// Clamped FOV (deg) when limiters are enabled.
    pub aim_fov: f32,
    /// Delay (ms) after acquiring a new target before firing.
    pub reaction_time_ms: i32,
    /// Cooldown (ms) after killing a target before firing at the next target.
    pub kill_delay_ms: i32,
    /// Maximum penetration trace count per scan when limiters are enabled.
    pub max_walls: i32,
    pub weapon_group: usize,
    pub groups: Vec<WeaponGroup>,
}

impl Default for RagebotSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_fire: false,
            silent: false,
            no_spread: false,
            spread_mode: 0,
            knifebot: false,
            auto_revolver: false,
            duck_peek_assist: false,
            limiters: false,
            aim_speed: 180.0,
            aim_fov: 30.0,
            reaction_time_ms: 120,
            kill_delay_ms: 150,
            max_walls: 4,
            weapon_group: 0,
            groups: vec![WeaponGroup::default(); WEAPON_GROUP_COUNT],
        }
    }
}

impl RagebotSettings {
    #[inline]
    pub fn group(&self) -> &WeaponGroup {
        self.groups
            .get(self.weapon_group)
            .or_else(|| self.groups.first())
            .unwrap_or(&EMPTY_GROUP)
    }
}

static EMPTY_GROUP: WeaponGroup = WeaponGroup {
    max_fov: 180.0,
    min_damage: 0,
    hitboxes: [false; 6],
    pointscale: 0.0,
    dynamic_pointscale: false,
    hitchance: 0,
    hitchance_override: false,
    hitchance_override_value: 0,
    min_damage_override: false,
    min_damage_override_value: 0,
    lethal_damage: false,
    autostop: false,
    air_autostop: false,
    auto_scope: true,
    stop_between_shots: false,
    stop_on_land: false,
    force_shot: false,
    force_shot_hitchance: 35,
    delay_shot: false,
    delay_shot_damage: false,
    double_precision: false,
    extrapolation: false,
    extrapolation_ticks: 0,
    backtrack: false,
    backtrack_ticks: 0,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AntiAimSettings {
    pub enabled: bool,
    /// Experimental base/history angle separation; indexed Rage shots only.
    pub hide_shots: bool,
    /// 0 zero, 1 down, 2 up, 3 custom (preserves old 1/2 profile values).
    pub pitch: i32,
    pub custom_pitch: f32,
    /// 0 backward, 1 at target.
    pub yaw_mode: usize,
    pub yaw_offset: f32,
    /// Continuous command-indexed rotation; independent of render frame rate.
    pub spin: bool,
    /// Degrees per second, negative values rotate clockwise.
    pub spin_speed: f32,
    pub jitter: bool,
    /// 0 offset, 1 center, 2 random, 3 four-way.
    pub jitter_style: usize,
    pub jitter_range: f32,
    pub jitter_disable_air: bool,
    /// Held manual directions. Zero means unbound; both held cancels the override.
    pub left_key: u16,
    pub right_key: u16,
    pub auto_yaw_adjust: bool,
    pub manual_left: bool,
    pub manual_right: bool,
    pub avoid_backstab: bool,
    pub direction_indicator: bool,
}

impl Default for AntiAimSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            hide_shots: false,
            pitch: 0,
            custom_pitch: 0.0,
            yaw_mode: 0,
            yaw_offset: 0.0,
            spin: false,
            spin_speed: 180.0,
            jitter: false,
            jitter_style: 0,
            jitter_range: 0.0,
            jitter_disable_air: false,
            left_key: 0,
            right_key: 0,
            auto_yaw_adjust: false,
            manual_left: false,
            manual_right: false,
            avoid_backstab: false,
            direction_indicator: false,
        }
    }
}

/// Neverlose-style Quick Peek Assist: save the anchor before a peek, draw it,
/// retreat to it on a confirmed shot (or bind release) with an optional auto
/// stop and duck assist. Replaces the separate legacy Auto Peek feature.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickPeekSettings {
    pub enabled: bool,
    /// Optional arm bind. `key == 0` keeps the assist always armed.
    pub bind: MovementBind,
    /// Start returning after a confirmed shot.
    pub retreat_on_shot: bool,
    /// Actively stop movement on arrival instead of releasing input.
    pub auto_stop: bool,
    /// Hold duck while peeking out (neverlose Duck Peek Assist).
    pub duck_peek: bool,
    pub color: [u8; 4],
    pub retrack_color: [u8; 4],
}

impl Default for QuickPeekSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: MovementBind::default(),
            retreat_on_shot: true,
            auto_stop: false,
            duck_peek: false,
            color: [120, 180, 255, 160],
            retrack_color: [255, 120, 120, 160],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DuckPeekSettings {
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ZeusSettings {
    pub enabled: bool,
    pub max_fov: f32,
    pub drop_after: bool,
}

impl Default for ZeusSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_fov: 180.0,
            drop_after: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct KnifeSettings {
    pub enabled: bool,
    pub max_fov: f32,
}

impl Default for KnifeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_fov: 180.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AutosSettings {
    pub scope: bool,
    pub revolver: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PenetrationCrosshairSettings {
    pub enabled: bool,
    pub half_size: f32,
    pub glow: bool,
    pub glow_strength: f32,
    pub can_penetrate_fill: [u8; 4],
    pub can_penetrate_outline: [u8; 4],
    pub blocked_fill: [u8; 4],
    pub blocked_outline: [u8; 4],
}

impl Default for PenetrationCrosshairSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            half_size: 5.0,
            glow: false,
            glow_strength: 0.5,
            can_penetrate_fill: [64, 220, 54, 190],
            can_penetrate_outline: [64, 220, 54, 230],
            blocked_fill: [235, 64, 64, 190],
            blocked_outline: [235, 64, 64, 230],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LegitGroup {
    pub aimbot: bool,
    /// 0: crosshair FOV in degrees; 1: head/body capture zones in screen pixels.
    pub aim_type: usize,
    pub body_zone_radius: f32,
    pub head_zone_radius: f32,
    pub body_zone_color: [u8; 4],
    pub head_zone_color: [u8; 4],
    pub humanize: bool,
    pub humanize_strength: i32,
    pub rcs_strength: i32,
    pub rcs_start_shots: i32,
    pub autostop: bool,
    pub autoscope: bool,
    pub fov: f32,
    pub smooth: i32,
    /// head, chest, stomach, arms, legs.
    pub hitboxes: [bool; 5],
    pub visualize_fov: bool,
    pub fov_color: [u8; 4],
    pub rcs: bool,
    pub rcs_min: i32,
    pub rcs_max: i32,
    pub standalone_rcs: bool,
    pub standalone_rcs_strength: i32,
    pub standalone_rcs_min: i32,
    pub standalone_rcs_max: i32,
    pub triggerbot: bool,
    pub trigger_delay: i32,
    pub trigger_hitchance: i32,
    pub give_me_your_seed: bool,
    pub autowall: bool,
    pub min_damage: i32,
    /// Write smooth view angles directly via CCSGOInput/UserCmd instead of SendInput mouse deltas.
    #[serde(default = "default_true")]
    pub direct_aim: bool,
}

impl Default for LegitGroup {
    fn default() -> Self {
        Self {
            aimbot: false,
            aim_type: 0,
            body_zone_radius: 60.0,
            head_zone_radius: 30.0,
            body_zone_color: [120, 180, 255, 160],
            head_zone_color: [245, 110, 170, 180],
            humanize: false,
            humanize_strength: 50,
            rcs_strength: 100,
            rcs_start_shots: 2,
            autostop: false,
            autoscope: false,
            fov: 4.0,
            smooth: 8,
            hitboxes: [true, true, false, false, false],
            visualize_fov: false,
            fov_color: [120, 180, 255, 160],
            rcs: false,
            rcs_min: 50,
            rcs_max: 150,
            standalone_rcs: false,
            standalone_rcs_strength: 100,
            standalone_rcs_min: 50,
            standalone_rcs_max: 150,
            triggerbot: false,
            trigger_delay: 20,
            trigger_hitchance: 60,
            give_me_your_seed: false,
            autowall: false,
            min_damage: 1,
            direct_aim: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LegitSettings {
    pub enabled: bool,
    pub weapons: usize,
    pub groups: Vec<LegitGroup>,
}

impl Default for LegitSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            weapons: 0,
            groups: vec![LegitGroup::default(); WEAPON_GROUP_COUNT],
        }
    }
}

impl LegitSettings {
    #[inline]
    pub fn group(&self) -> &LegitGroup {
        self.groups
            .get(self.weapons)
            .or_else(|| self.groups.first())
            .unwrap_or(&EMPTY_LEGIT_GROUP)
    }
}

static EMPTY_LEGIT_GROUP: LegitGroup = LegitGroup {
    aimbot: false,
    aim_type: 0,
    body_zone_radius: 60.0,
    head_zone_radius: 30.0,
    body_zone_color: [120, 180, 255, 160],
    head_zone_color: [245, 110, 170, 180],
    humanize: false,
    humanize_strength: 50,
    rcs_strength: 100,
    rcs_start_shots: 2,
    autostop: false,
    autoscope: false,
    fov: 0.0,
    smooth: 0,
    hitboxes: [false; 5],
    visualize_fov: false,
    fov_color: [0; 4],
    rcs: false,
    rcs_min: 0,
    rcs_max: 0,
    standalone_rcs: false,
    standalone_rcs_strength: 0,
    standalone_rcs_min: 0,
    standalone_rcs_max: 0,
    triggerbot: false,
    trigger_delay: 0,
    trigger_hitchance: 0,
    give_me_your_seed: false,
    autowall: false,
    min_damage: 0,
    direct_aim: true,
};

/// Aim assist / rage and legit bot settings.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CombatSettings {
    pub ragebot: RagebotSettings,
    pub legit: LegitSettings,
    pub antiaim: AntiAimSettings,
    pub quickpeek: QuickPeekSettings,
    pub duckpeek: DuckPeekSettings,
    pub zeusbot: ZeusSettings,
    pub knifebot: KnifeSettings,
    pub autos: AutosSettings,
    pub penetration_crosshair: PenetrationCrosshairSettings,
}

impl CombatSettings {
    /// Repair profile/script-provided vectors before a panel indexes weapon groups.
    pub fn normalize_groups(&mut self) {
        self.ragebot
            .groups
            .resize_with(WEAPON_GROUP_COUNT, WeaponGroup::default);
        self.legit
            .groups
            .resize_with(WEAPON_GROUP_COUNT, LegitGroup::default);
        self.ragebot.weapon_group = self.ragebot.weapon_group.min(WEAPON_GROUP_COUNT - 1);
        self.legit.weapons = self.legit.weapons.min(WEAPON_GROUP_COUNT - 1);
    }
}

impl Default for CombatSettings {
    fn default() -> Self {
        Self {
            ragebot: RagebotSettings::default(),
            legit: LegitSettings::default(),
            antiaim: AntiAimSettings::default(),
            quickpeek: QuickPeekSettings::default(),
            duckpeek: DuckPeekSettings::default(),
            zeusbot: ZeusSettings::default(),
            knifebot: KnifeSettings::default(),
            autos: AutosSettings::default(),
            penetration_crosshair: PenetrationCrosshairSettings::default(),
        }
    }
}

/// ESP option bit masks, 1:1 with Overlay/input layout:.
pub mod esp_bits {
    // health/ammo element types (shared mask layout)
    pub const TEXT: usize = 1 << 0;
    pub const BAR: usize = 1 << 1;
    pub const GRADIENT: usize = 1 << 2;

    // weapon display types
    pub const WEAPON_TEXT: usize = 1 << 0;
    pub const WEAPON_ICON: usize = 1 << 1;

    // right-side info flags
    pub const FLAG_DISTANCE: usize = 1 << 0;
    pub const FLAG_CASH: usize = 1 << 1;
    pub const FLAG_ARMOR: usize = 1 << 2;
    pub const FLAG_SCOPED: usize = 1 << 3;
    pub const FLAG_BOMB: usize = 1 << 4;
}

#[inline]
pub const fn has_flag(mask: usize, flag: usize) -> bool {
    mask & flag != 0
}

/// One ESP target config, 1:1 with Overlay/input layout:.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EspPlayerSettings {
    pub enabled: bool,
    /// Serialized as the JSON key `box` (`box` is a Rust keyword).
    #[serde(rename = "box")]
    pub r#box: bool,
    /// Corner length as a fraction of the smaller box side (0.005..=0.5).
    /// 0.5 draws a full rectangle.
    pub corner_length: f32,
    pub name: bool,
    pub weapon: bool,
    /// `esp_bits::WEAPON_TEXT` / `esp_bits::WEAPON_ICON`.
    pub weapon_type: usize,
    pub health_bar: bool,
    /// `esp_bits::BAR` / `esp_bits::GRADIENT` / `esp_bits::TEXT`.
    pub health_type: usize,
    pub skeleton: bool,
    pub ammo: bool,
    pub ammo_type: usize,
    pub flags: bool,
    pub flags_type: usize,
    pub box_color: Rgba,
    pub name_color: Rgba,
    pub weapon_color: Rgba,
    pub health_low_color: Rgba,
    pub health_high_color: Rgba,
    pub skeleton_color: Rgba,
    pub ammo_low_color: Rgba,
    pub ammo_high_color: Rgba,
    pub flags_color: Rgba,
}

impl Default for EspPlayerSettings {
    fn default() -> Self {
        Self {
            // Same defaults as standard, except that nothing draws until the
            // user enables the target class explicitly.
            enabled: false,
            r#box: false,
            corner_length: 0.25,
            name: false,
            weapon: false,
            weapon_type: esp_bits::WEAPON_TEXT,
            health_bar: false,
            health_type: esp_bits::BAR | esp_bits::GRADIENT | esp_bits::TEXT,
            skeleton: false,
            ammo: false,
            ammo_type: esp_bits::BAR | esp_bits::GRADIENT | esp_bits::TEXT,
            flags: false,
            flags_type: 0,
            box_color: [255, 255, 255, 255],
            name_color: [255, 255, 255, 255],
            weapon_color: [255, 255, 255, 255],
            health_low_color: [255, 102, 170, 255],
            health_high_color: [255, 255, 255, 255],
            skeleton_color: [255, 255, 255, 255],
            ammo_low_color: [255, 102, 102, 255],
            ammo_high_color: [102, 204, 255, 255],
            flags_color: [255, 255, 255, 255],
        }
    }
}

/// Player ESP overlays.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EspSettings {
    pub enabled: bool,
    /// Per-target per-target configs driving the world overlay.
    pub enemies: EspPlayerSettings,
    pub teammates: EspPlayerSettings,
    /// Serialized as the JSON key `box` (`box` is a Rust keyword).
    #[serde(rename = "box")]
    pub r#box: bool,
    pub skeleton: bool,
    pub name: bool,
    pub health: bool,
    pub armor: bool,
    pub distance: bool,
    /// Current weapon name and remaining ammo.
    pub weapon: bool,
    pub ammo: bool,
    pub visible_only: bool,
    /// 0 corner, 1 full; shared by the world overlay and preview.
    pub box_style: usize,
    pub corner_size: f32,
    pub box_color: Rgba,
    pub skeleton_thickness: f32,
    pub skeleton_visible_color: Rgba,
    pub skeleton_occluded_color: Rgba,
    pub health_bar: bool,
    /// 0 above box, 1 left, 2 right.
    pub health_pos: usize,
    pub health_full_color: Rgba,
    pub health_low_color: Rgba,
    pub name_color: Rgba,
    pub armor_color: Rgba,
    pub distance_color: Rgba,
    /// Ammo bar colour (the bar is drawn right of the box).
    pub ammo_color: Rgba,
    /// Use the optional Panorama engine model instead of the built-in skinned render.
    pub preview_engine: bool,
    /// Show raw preview state values in the preview panel.
    pub preview_debug: bool,
}

impl Default for EspSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            enemies: EspPlayerSettings::default(),
            teammates: EspPlayerSettings::default(),
            r#box: false,
            skeleton: false,
            name: false,
            health: false,
            armor: false,
            distance: false,
            weapon: false,
            ammo: false,
            visible_only: false,
            box_style: 0,
            corner_size: 10.0,
            box_color: [255, 122, 110, 240],
            skeleton_thickness: 1.4,
            skeleton_visible_color: [236, 240, 248, 245],
            skeleton_occluded_color: [255, 112, 104, 225],
            health_bar: true,
            health_pos: 0,
            health_full_color: [110, 228, 145, 255],
            health_low_color: [235, 85, 85, 255],
            name_color: [255, 142, 128, 255],
            armor_color: [164, 204, 232, 255],
            distance_color: [190, 194, 202, 255],
            ammo_color: [190, 194, 202, 255],
            preview_engine: false,
            preview_debug: false,
        }
    }
}

/// Motion blur controls from the Miscellaneous tab.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionBlurSettings {
    pub enabled: bool,
    /// 0.0..1.0; scales the blur trail length.
    pub strength: f32,
    /// 0 screen, 1 viewmodel.
    pub mode: usize,
    /// Only blur while the local player is moving.
    pub on_velocity: bool,
}

impl Default for MotionBlurSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: 0.5,
            mode: 0,
            on_velocity: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClantagSettings {
    pub enabled: bool,
    /// 0=Fixed, 1=Typewriter, 2=Scroll, 3=Bounce, 4=Blink
    pub style: usize,
    pub step_ms: i32,
    pub phrase: String,
}

impl Default for ClantagSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            style: 1,
            step_ms: 450,
            phrase: "YANDERE".to_owned(),
        }
    }
}

fn writes_by_feature() -> bool {
    true
}

/// Miscellaneous quality-of-life features.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct MiscSettings {
    pub watermark: bool,
    /// Reveal all enemies on the radar (writes m_bSpotted + mask; needs allow_writes).
    pub reveal_radar: bool,
    pub bhop: bool,
    pub autostrafe: bool,
    /// Runtime build gate; not a user-facing toggle. Old saved values are ignored.
    #[serde(skip, default = "writes_by_feature")]
    pub allow_writes: bool,
    pub hit_log: bool,
    pub miss_log: bool,
    pub vote_revealer: bool,
    pub clantag: ClantagSettings,
    pub motion_blur: MotionBlurSettings,
    /// UI language index. Only English resources are compiled at present.
    pub language: usize,
    pub movement: MovementSettings,
    pub grenade_auto: GrenadeAutoSettings,
    pub nade_helper: NadeHelperSettings,
    pub autobuy: AutobuySettings,
    pub audio: AudioSettings,
}

impl Default for MiscSettings {
    fn default() -> Self {
        Self {
            watermark: false,
            reveal_radar: false,
            bhop: false,
            autostrafe: false,
            allow_writes: true,
            hit_log: false,
            miss_log: false,
            vote_revealer: false,
            clantag: ClantagSettings::default(),
            motion_blur: MotionBlurSettings::default(),
            language: 0,
            movement: MovementSettings::default(),
            grenade_auto: GrenadeAutoSettings::default(),
            nade_helper: NadeHelperSettings::default(),
            autobuy: AutobuySettings::default(),
            audio: AudioSettings::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_write_policy_ignores_saved_global_switch_and_layout_round_trips() {
        let mut settings = Settings::default();
        assert!(settings.misc.allow_writes);
        assert_eq!(settings.menu.layout, MenuLayout::TopTabs);
        settings.menu.layout = MenuLayout::Sidebar;
        let json = serde_json::to_vec(&settings).unwrap();
        let loaded: Settings = serde_json::from_slice(&json).unwrap();
        assert_eq!(loaded.menu.layout, MenuLayout::Sidebar);
        assert!(loaded.misc.allow_writes);
        let old: Settings = serde_json::from_str(r#"{"misc":{"allow_writes":false}}"#).unwrap();
        assert!(old.misc.allow_writes);
    }

    #[test]
    fn new_visual_and_inventory_fields_round_trip() {
        let mut settings = Settings::default();
        settings.visual.chams.enemy.enabled = true;
        settings.visual.chams.enemy.primary.material = 6;
        settings.visual.chams.enemy.primary.color = [12, 34, 56, 78];
        settings.visual.ambience.skybox_idx = 3;
        settings.visual.ambience.weather_on = true;
        settings.visual.tracers.hit_marker = true;
        settings.skins.applied.push(AppliedSkin {
            def_index: 9,
            paint_index: 4,
            wear: 0.07,
            seed: 42,
            stattrak: true,
            ..AppliedSkin::default()
        });
        settings.skins.stickers[0].sticker_id = 7;
        settings.misc.movement.edgejump = true;
        settings.misc.audio.hit_sound = true;
        settings.esp.weapon = true;
        settings.esp.ammo = true;

        let json = serde_json::to_vec(&settings).expect("serialize");
        let loaded: Settings = serde_json::from_slice(&json).expect("deserialize");
        assert!(loaded.visual.chams.enemy.enabled);
        assert_eq!(loaded.visual.chams.enemy.primary.material, 6);
        assert_eq!(loaded.visual.chams.enemy.primary.color, [12, 34, 56, 78]);
        assert_eq!(loaded.visual.ambience.skybox_idx, 3);
        assert!(loaded.visual.tracers.hit_marker);
        assert_eq!(loaded.skins.applied.len(), 1);
        assert_eq!(loaded.skins.applied[0].seed, 42);
        assert_eq!(loaded.skins.stickers[0].sticker_id, 7);
        assert!(loaded.misc.movement.edgejump);
        assert!(loaded.misc.audio.hit_sound);
        assert!(loaded.esp.weapon && loaded.esp.ammo);
    }

    #[test]
    fn old_profile_missing_new_fields_uses_defaults() {
        let json = br#"{"esp":{"enabled":true},"misc":{"bhop":true}}"#;
        let settings: Settings = serde_json::from_slice(json).expect("deserialize");
        assert!(settings.esp.enabled);
        assert!(settings.misc.bhop);
        assert!(!settings.visual.chams.enemy.enabled);
        assert_eq!(settings.skins.agent, "tm_phoenix");
        assert!(settings.misc.audio.custom_hit_sound.ends_with(".wav"));
        assert_eq!(settings.active_profile, DEFAULT_PROFILE);
    }

    #[test]
    fn compiled_vtex_stem_accepts_only_the_vtex_c_suffix() {
        assert_eq!(compiled_vtex_stem("arctic.vtex_c"), Some("arctic"));
        assert_eq!(compiled_vtex_stem("ARCTIC.VTEX_C"), Some("ARCTIC"));
        assert_eq!(
            compiled_vtex_stem("arctic_cubemap_exr_62a49350.vtex_c"),
            Some("arctic_cubemap_exr_62a49350")
        );
        // Not compiled textures: different tag, no `_c`, or the bare extension.
        assert_eq!(compiled_vtex_stem("arctic.vmdl_c"), None);
        assert_eq!(compiled_vtex_stem("arctic.vtex"), None);
        assert_eq!(compiled_vtex_stem("vtex_c"), None);
        assert_eq!(compiled_vtex_stem(""), None);
    }

    #[test]
    fn sky_label_strips_encoded_suffixes() {
        assert_eq!(sky_label("arctic_cubemap_exr_62a49350"), "arctic cubemap");
        assert_eq!(
            sky_label("aurorasky__cubemap_exr_4e2c614a"),
            "aurorasky cubemap"
        );
        assert_eq!(
            sky_label("belfast_sunset_puresky_4k_exr_b34844d2"),
            "belfast sunset puresky 4k"
        );
        // Not the encoded pattern -> stem kept as-is (underscores spaced).
        assert_eq!(sky_label("001_sky"), "001 sky");
        assert_eq!(sky_label("sky_rain_night"), "sky rain night");
        assert_eq!(sky_label("_exr_short"), "exr short");
    }
}

#[cfg(test)]
mod hide_onshot_profile_tests {
    use super::*;
    #[test]
    fn legacy_hud_indicators_are_ignored_and_new_tracer_fields_default_safely() {
        let old: crate::ui_state::ExtendedUiState =
            serde_json::from_str(r#"{"indicators_hud":true,"spotify_hud":true}"#).unwrap();
        assert!(old.spotify_hud);
        assert_eq!(old.spotify_pos, [0.5, 1.0]);
        assert!(serde_json::to_value(old)
            .unwrap()
            .get("indicators_hud")
            .is_none());
        let tracers: TracerSettings = serde_json::from_str(r#"{"bullet_tracers":true}"#).unwrap();
        assert!(tracers.bullet_tracers);
        assert_eq!(tracers.tracer_style, 0);
        assert_eq!(tracers.tracer_width, 1.5);
    }
    #[test]
    fn hide_onshot_defaults_off_in_existing_profiles_and_round_trips() {
        let old: AntiAimSettings = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(old.enabled);
        assert!(!old.hide_shots);
        assert!(!old.spin);
        assert_eq!(old.spin_speed, 180.0);
        let mut config = old;
        config.hide_shots = true;
        config.spin = true;
        config.spin_speed = -360.0;
        let encoded = serde_json::to_vec(&config).unwrap();
        let decoded: AntiAimSettings = serde_json::from_slice(&encoded).unwrap();
        assert!(decoded.hide_shots);
        assert!(decoded.spin);
        assert_eq!(decoded.spin_speed, -360.0);
        assert!(decoded.enabled);
    }
}
