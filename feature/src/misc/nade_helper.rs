//! Nade helper: loads lineup JSON files from `<configs>/nades/*.json` and draws
//! the "stand here" / "aim here" guides and the stored flight path for the map
//! the player is currently on. Optionally snaps the view angles to the nearest
//! lineup while its bind is held.
//!
//! Files are user-provided so the binary stays self-contained: drop any number of
//! standard/native-format JSONs into the folder and press Reload in the menu.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use parking_lot::Mutex;
use yandere_core::input::BindLatch;
use yandere_core::math::{w2s, QAngle, Vec3};
use yandere_core::state::GameState;
use yandere_core::usercmd::UserCmd;
use yandere_render::{Color, DrawList};
use yandere_resources::nade_lineups::{self, Lineup, NadeKind};

/// Upper bound on a single lineup file, matching the config profile limit.
const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
/// Hammer units per metre, kept identical to the ESP distance readouts.
const UNIT_TO_METRE: f32 = 0.0254;
/// Length of the "aim here" guide line in world units.
const AIM_GUIDE_LEN: f32 = 48.0;
/// Within this many world units of a lineup's stand point the player counts as
/// standing on it (the reference "you are on the stand point" feedback).
const ON_SPOT_RADIUS: f32 = 20.0;
/// Length of the arrow-head arms marking "throw this way".
const ARROW_ARM: f32 = 11.0;

#[derive(Default)]
struct Store {
    initialized: bool,
    maps: BTreeMap<String, Vec<Lineup>>,
    files: usize,
    lineups: usize,
    errors: usize,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
static AIM_LATCH: Mutex<BindLatch> = Mutex::new(BindLatch::new());

fn store() -> &'static Mutex<Store> {
    STORE.get_or_init(|| Mutex::new(Store::default()))
}

/// `<configs>/nades` — the folder the user drops lineup JSON files into.
pub fn dir() -> PathBuf {
    yandere_config::storage::default_dir().join("nades")
}

/// Rescans the nades folder, creating it when missing. Returns a one-line summary.
pub fn reload() -> String {
    let dir = dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut maps: BTreeMap<String, Vec<Lineup>> = BTreeMap::new();
    let (mut files, mut errors) = (0usize, 0usize);

    let mut paths: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_json = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            if path.is_file() && is_json {
                paths.push(path);
            }
        }
    }
    paths.sort();

    for path in paths {
        let Ok(bytes) = yandere_config::storage::read_bounded(&path, MAX_FILE_BYTES) else {
            errors += 1;
            continue;
        };
        match nade_lineups::parse(&bytes) {
            Ok(parsed) => {
                files += 1;
                for (map, list) in parsed {
                    maps.entry(map).or_default().extend(list);
                }
            }
            Err(_) => errors += 1,
        }
    }

    let lineups = maps.values().map(Vec::len).sum();
    let summary = format!("nade helper: {files} file(s), {lineups} lineup(s), {errors} error(s)");
    *store().lock() = Store {
        initialized: true,
        maps,
        files,
        lineups,
        errors,
    };
    summary
}

fn ensure_loaded() {
    if !store().lock().initialized {
        reload();
    }
}

/// Current load state, shown by the menu.
pub fn status() -> String {
    let guard = store().lock();
    if !guard.initialized {
        return "not loaded".to_owned();
    }
    format!(
        "{} file(s) · {} lineup(s) · {} error(s)",
        guard.files, guard.lineups, guard.errors
    )
}

fn color(kind: NadeKind) -> Color {
    match kind {
        NadeKind::He => [255, 120, 120, 235],
        NadeKind::Flash => [255, 235, 130, 235],
        NadeKind::Smoke => [150, 200, 255, 235],
        NadeKind::Molotov => [255, 150, 70, 235],
        NadeKind::Decoy => [205, 205, 205, 235],
        NadeKind::Other => [180, 180, 180, 220],
    }
}

fn project(matrix: &[f32; 16], point: Vec3, viewport: (f32, f32)) -> Option<(f32, f32)> {
    w2s(matrix, point, viewport.0, viewport.1).map(|screen| (screen.x, screen.y))
}

fn stand_point(lineup: &Lineup) -> Vec3 {
    Vec3::new(lineup.stand[0], lineup.stand[1], lineup.stand[2])
}

/// A screen-space ring drawn from short segments (the draw list only exposes a
/// filled circle), used to mark the stand point the player is standing on.
fn ring(dl: &mut DrawList, cx: f32, cy: f32, radius: f32, color: Color) {
    const SEGMENTS: usize = 20;
    let mut prev: Option<(f32, f32)> = None;
    for i in 0..=SEGMENTS {
        let angle = i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        let point = (cx + angle.cos() * radius, cy + angle.sin() * radius);
        if let Some(p) = prev {
            dl.line(p.0, p.1, point.0, point.1, 2.0, color);
        }
        prev = Some(point);
    }
}

/// Two short arms at `tip` pointing away from `from` — the "throw this way",
/// direction cue at the end of the aim guide.
fn arrow_head(dl: &mut DrawList, from: (f32, f32), tip: (f32, f32), color: Color) {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let (bx, by) = (-ux * ARROW_ARM, -uy * ARROW_ARM);
    let (cs, sn) = (0.5f32.cos(), 0.5f32.sin());
    let arm_l = (tip.0 + bx * cs - by * sn, tip.1 + bx * sn + by * cs);
    let arm_r = (tip.0 + bx * cs + by * sn, tip.1 - bx * sn + by * cs);
    dl.line(tip.0, tip.1, arm_l.0, arm_l.1, 2.0, color);
    dl.line(tip.0, tip.1, arm_r.0, arm_r.1, 2.0, color);
}

/// Draws every in-range lineup for the current map. Runs from the overlay.
pub fn draw(dl: &mut DrawList, state: &GameState) {
    let Some(settings) = state.try_settings() else {
        return;
    };
    let cfg = settings.misc.nade_helper.clone();
    drop(settings);
    if !cfg.enabled {
        return;
    }
    let Some(map) = yandere_core::engine::map_name() else {
        return;
    };
    let (matrix, viewport, local) = {
        let Some(snapshot) = state.try_snapshot() else {
            return;
        };
        if !snapshot.valid || !snapshot.local_alive {
            return;
        }
        (
            snapshot.view_matrix,
            (snapshot.screen_w, snapshot.screen_h),
            snapshot.local_origin,
        )
    };
    ensure_loaded();

    let guard = store().lock();
    let Some(list) = guard.maps.get(&map) else {
        return;
    };
    let max_units = cfg.max_distance / UNIT_TO_METRE;
    let max_sqr = max_units * max_units;

    // Find the nearest drawable lineup so it can be highlighted.
    let mut nearest = None;
    let mut nearest_sqr = f32::MAX;
    for (index, lineup) in list.iter().enumerate() {
        let kind = lineup.kind.index();
        if kind >= NadeKind::COUNT || !cfg.filters[kind] {
            continue;
        }
        let distance = stand_point(lineup).sub(local).length_sqr();
        if distance <= max_sqr && distance < nearest_sqr {
            nearest_sqr = distance;
            nearest = Some(index);
        }
    }

    for (index, lineup) in list.iter().enumerate() {
        let kind = lineup.kind.index();
        if kind >= NadeKind::COUNT || !cfg.filters[kind] {
            continue;
        }
        let stand = stand_point(lineup);
        if stand.sub(local).length_sqr() > max_sqr {
            continue;
        }
        let selected = nearest == Some(index);
        let base = color(lineup.kind);
        let alpha_boost = if selected { 255 } else { base[3] };
        let on_spot = selected && stand.sub(local).length_sqr() <= ON_SPOT_RADIUS * ON_SPOT_RADIUS;

        if cfg.paths {
            let path = [base[0], base[1], base[2], alpha_boost.saturating_sub(60)];
            let mut prev: Option<(f32, f32)> = None;
            for point in &lineup.points {
                let current = project(&matrix, Vec3::new(point[0], point[1], point[2]), viewport);
                if let (Some(a), Some(b)) = (prev, current) {
                    dl.line(a.0, a.1, b.0, b.1, 1.5, path);
                }
                prev = current;
            }
            // The flight path ends at the landing spot: mark "where it lands".
            if selected {
                if let Some(last) = lineup.points.last() {
                    if let Some(land) =
                        project(&matrix, Vec3::new(last[0], last[1], last[2]), viewport)
                    {
                        let marker = [255, 255, 255, 255];
                        dl.line(land.0 - 6.0, land.1, land.0 + 6.0, land.1, 2.0, marker);
                        dl.line(land.0, land.1 - 6.0, land.0, land.1 + 6.0, 2.0, marker);
                        dl.circle_filled(land.0, land.1, 2.0, marker);
                    }
                }
            }
        }

        let Some(screen) = project(&matrix, stand, viewport) else {
            continue;
        };
        if cfg.stand {
            let radius = if selected { 5.0 } else { 3.5 };
            if on_spot {
                ring(dl, screen.0, screen.1, radius + 7.0, [130, 255, 130, 255]);
            }
            dl.circle_filled(screen.0, screen.1, radius + 1.0, [0, 0, 0, alpha_boost]);
            dl.circle_filled(
                screen.0,
                screen.1,
                radius,
                [base[0], base[1], base[2], alpha_boost],
            );
        }
        if cfg.aim {
            let forward = QAngle::new(lineup.aim[0], lineup.aim[1], 0.0).forward();
            let end = stand.add(forward.scale(AIM_GUIDE_LEN));
            if let Some(tip) = project(&matrix, end, viewport) {
                let guide = [base[0], base[1], base[2], alpha_boost];
                dl.line(screen.0, screen.1, tip.0, tip.1, 1.5, guide);
                arrow_head(dl, (screen.0, screen.1), (tip.0, tip.1), guide);
            }
        }
        if cfg.labels {
            let label = if lineup.name.is_empty() {
                lineup.kind.label().to_owned()
            } else {
                format!("{} {}", lineup.kind.label(), lineup.name)
            };
            dl.text(
                screen.0 + 6.0,
                screen.1 - 6.0,
                &label,
                [base[0], base[1], base[2], alpha_boost],
                1.0,
            );
        }
        if on_spot {
            dl.text(
                screen.0 + 6.0,
                screen.1 + 12.0,
                "ON STAND POINT",
                [130, 255, 130, 255],
                1.0,
            );
        }
    }
}

/// Snaps the view angles to the nearest lineup while the aim bind is held.
/// Called from the CreateMove pipeline (game thread).
pub fn apply_aim(cmd: UserCmd, state: &GameState) {
    yandere_core::state::set_nade_aim_bind_activity(false);
    if cmd.base() == 0 {
        return;
    }
    let Some(settings) = state.try_settings() else {
        return;
    };
    let cfg = settings.misc.nade_helper.clone();
    drop(settings);

    let mut latch = AIM_LATCH.lock();
    if !cfg.enabled {
        latch.reset();
        return;
    }
    if !latch.active(cfg.aim_bind.key, cfg.aim_bind.mode) {
        return;
    }
    yandere_core::state::set_nade_aim_bind_activity(true);
    drop(latch);

    let Some(map) = yandere_core::engine::map_name() else {
        return;
    };
    let Some(local) = unsafe { yandere_core::pawn::Pawn::local() }.and_then(|pawn| pawn.origin())
    else {
        return;
    };
    ensure_loaded();
    let guard = store().lock();
    let Some(list) = guard.maps.get(&map) else {
        return;
    };
    let max_units = cfg.max_distance / UNIT_TO_METRE;
    let max_sqr = max_units * max_units;
    let mut best: Option<[f32; 2]> = None;
    let mut best_sqr = f32::MAX;
    for lineup in list {
        let kind = lineup.kind.index();
        if kind >= NadeKind::COUNT || !cfg.filters[kind] {
            continue;
        }
        let stand = stand_point(lineup);
        let distance = stand.sub(local).length_sqr();
        if distance <= max_sqr && distance < best_sqr {
            best_sqr = distance;
            best = Some(lineup.aim);
        }
    }
    if let Some(aim) = best {
        cmd.set_view_angles(QAngle::new(aim[0], aim[1], 0.0));
    }
}
