// Config block: TICK_SLEEP_MS задаёт частоту refresh; NAME_CACHE_TTL_MS/NAME_RETRY_MS
// задают TTL кэша имён игроков; все офсеты алиасируются в config::offsets.
use crate::{
    entity::EntityList,
    math::{Mat4, Vec3},
    modules,
    pawn::{sanitize_player_name, Pawn, WeaponFields},
};
use parking_lot::{Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use yandere_config::collections::HashMap;
use yandere_config::{
    offsets::{
        self, CONTROLLER_OBSERVER_PAWN, CONTROLLER_PING, CONTROLLER_PLAYER_PAWN, DW_VIEW_MATRIX,
        OBSERVER_TARGET, PAWN_OBSERVER_SERVICES,
    },
    Settings,
};

/// How long a resolved player name is reused before the controller is re-read.
/// Names only change on a reconnect, so this is a cold path.
const NAME_CACHE_TTL_MS: u128 = 4_000;
/// Retry interval after a failed resolve (controller not spawned yet).
const NAME_RETRY_MS: u128 = 250;
/// Upper bound on cached pawn→name entries; a full match never exceeds it.
const NAME_CACHE_CAPACITY: usize = 128;

static TRACE: Mutex<Option<fn(&str)>> = Mutex::new(None);
static TRACE_COUNT: AtomicU32 = AtomicU32::new(0);
/// Logged once when the build guard blocks a snapshot read.
static BUILD_WARNED: AtomicBool = AtomicBool::new(false);

/// Game swapchain backbuffer size, written by the Present hook every frame.
/// ESP must project with the same dimensions the frame is drawn at:
/// `GetSystemMetrics` returns the desktop size and desyncs the projection on
/// any non-native render resolution (that is what made the overlay look
/// "external" in the first playtest).
static VIEWPORT_W: AtomicU32 = AtomicU32::new(0);
static VIEWPORT_H: AtomicU32 = AtomicU32::new(0);
static MOVEMENT_ACTIVITY: AtomicU32 = AtomicU32::new(0);
static MOVEMENT_BINDS: AtomicU32 = AtomicU32::new(0);
static NADE_AIM_BIND: AtomicBool = AtomicBool::new(false);

pub fn set_movement_bind_activity(active: [bool; 6]) {
    let bits = active
        .iter()
        .enumerate()
        .fold(0u32, |bits, (index, &active)| {
            bits | ((active as u32) << index)
        });
    MOVEMENT_BINDS.store(bits, Ordering::Relaxed);
}

pub fn movement_bind_activity() -> [bool; 6] {
    let bits = MOVEMENT_BINDS.load(Ordering::Relaxed);
    std::array::from_fn(|index| bits & (1 << index) != 0)
}

pub fn set_nade_aim_bind_activity(active: bool) {
    NADE_AIM_BIND.store(active, Ordering::Relaxed);
}

pub fn nade_aim_bind_activity() -> bool {
    NADE_AIM_BIND.load(Ordering::Relaxed)
}
static COMBAT_STATUS: Mutex<&'static str> = Mutex::new("disabled");
pub fn set_combat_status(status: &'static str) {
    *COMBAT_STATUS.lock() = status;
}
pub fn combat_status() -> String {
    format!("Combat: {}", *COMBAT_STATUS.lock())
}

pub fn set_movement_activity(bhop: bool, edgejump: bool, jumpbug: bool) {
    MOVEMENT_ACTIVITY.store(
        (bhop as u32) | ((edgejump as u32) << 1) | ((jumpbug as u32) << 2),
        Ordering::Relaxed,
    );
}

pub fn movement_activity() -> (bool, bool, bool) {
    let bits = MOVEMENT_ACTIVITY.load(Ordering::Relaxed);
    (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0)
}

/// Live Quick Peek Assist state (armed or actively returning), published by the
/// movement feature each tick so the HUD hotkey list can highlight it.
static QUICKPEEK_ACTIVITY: AtomicU32 = AtomicU32::new(0);

pub fn set_quickpeek_activity(active: bool) {
    QUICKPEEK_ACTIVITY.store(active as u32, Ordering::Relaxed);
}

pub fn quickpeek_activity() -> bool {
    QUICKPEEK_ACTIVITY.load(Ordering::Relaxed) != 0
}

/// Called from `render::hooks` once the swapchain size is known.
pub fn set_viewport(width: u32, height: u32) {
    VIEWPORT_W.store(width, Ordering::Relaxed);
    VIEWPORT_H.store(height, Ordering::Relaxed);
}

fn viewport() -> (f32, f32) {
    let width = VIEWPORT_W.load(Ordering::Relaxed);
    let height = VIEWPORT_H.load(Ordering::Relaxed);
    if width > 0 && height > 0 {
        (width as f32, height as f32)
    } else {
        modules::screen_size()
    }
}

// Diagnostic counters for the Present-hook FPS investigation.
static PROF_CALLS: AtomicU32 = AtomicU32::new(0);
static PROF_LOCAL_US: AtomicU64 = AtomicU64::new(0);
static PROF_ITER_US: AtomicU64 = AtomicU64::new(0);
static PROF_PAWN_US: AtomicU64 = AtomicU64::new(0);
static PROF_ENTRIES: AtomicU64 = AtomicU64::new(0);
static PROF_PLAYERS: AtomicU64 = AtomicU64::new(0);

/// Returns and resets aggregated refresh costs (called from the render timing log).
pub fn profile_summary() -> String {
    let n = PROF_CALLS.swap(0, Ordering::Relaxed).max(1) as u64;
    format!(
        "refresh_profile calls={n} local={}us iterate={}us pawns={}us entries={} players={}",
        PROF_LOCAL_US.swap(0, Ordering::Relaxed) / n,
        PROF_ITER_US.swap(0, Ordering::Relaxed) / n,
        PROF_PAWN_US.swap(0, Ordering::Relaxed) / n,
        PROF_ENTRIES.swap(0, Ordering::Relaxed) / n,
        PROF_PLAYERS.swap(0, Ordering::Relaxed) / n,
    )
}

/// Диагностический колбэк из app::diag: только первые вызовы, чтобы не заспамить лог.
pub fn set_trace(callback: fn(&str)) {
    *TRACE.lock() = Some(callback);
}

fn trace(message: &str) {
    if TRACE_COUNT.fetch_add(1, Ordering::Relaxed) < 60 {
        if let Some(callback) = *TRACE.lock() {
            callback(message);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PlayerSnapshot {
    pub flags: u32,
    pub collision_valid: bool,
    pub simulation_tick: i32,
    pub simulation_time: f32,
    pub index: usize,
    pub address: usize,
    pub health: i32,
    pub armor: i32,
    pub team: i32,
    pub spotted: bool,
    pub scoped: bool,
    pub alive: bool,
    pub origin: Vec3,
    /// Engine collision AABB in world space (crouch/jump already applied).
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    pub velocity: Vec3,
    pub enemy: bool,
    /// Sanitized `m_sSanitizedPlayerName`; `None` until the controller spawns.
    pub name: Option<Arc<str>>,
    /// `m_iAccount` from the controller's money services.
    pub money: i32,
    pub helmet: bool,
    pub has_c4: bool,
    pub weapon: WeaponFields,
}

/// One cached name lookup. `last` is the instant the controller was read, so a
/// pawn whose controller has not spawned yet is retried after NAME_RETRY_MS
/// instead of on every snapshot refresh.
struct CachedName {
    name: Option<Arc<str>>,
    last: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub valid: bool,
    /// Local observation stamp; never a server simulation timestamp.
    pub observed_at: Option<Instant>,
    pub local_address: usize,
    pub local_alive: bool,
    pub local_team: i32,
    pub local_origin: Vec3,
    pub local_velocity: Vec3,
    pub local_name: Option<Arc<str>>,
    pub local_ping: u32,
    pub spectators: Vec<Arc<str>>,
    pub view_matrix: Mat4,
    pub screen_w: f32,
    pub screen_h: f32,
    pub players: Vec<PlayerSnapshot>,
    /// Local pawn simulation tick sampled with this snapshot, not an input command tick.
    pub client_tick: u32,
}

pub struct GameState {
    settings: RwLock<Settings>,
    snapshot: RwLock<Snapshot>,
    names: Mutex<HashMap<usize, CachedName>>,
}

impl Default for GameState {
    fn default() -> Self {
        Self::new()
    }
}

impl GameState {
    pub fn new() -> Self {
        Self {
            settings: RwLock::new(Settings::default()),
            snapshot: RwLock::new(Snapshot::default()),
            names: Mutex::new(HashMap::default()),
        }
    }

    #[inline]
    pub fn settings(&self) -> RwLockReadGuard<'_, Settings> {
        self.settings.read()
    }

    /// Simulation callbacks must not wait for a menu/settings writer.
    #[inline]
    pub fn try_settings(&self) -> Option<RwLockReadGuard<'_, Settings>> {
        self.settings.try_read()
    }

    #[inline]
    pub fn settings_mut(&self) -> RwLockWriteGuard<'_, Settings> {
        self.settings.write()
    }

    #[inline]
    pub fn snapshot(&self) -> RwLockReadGuard<'_, Snapshot> {
        self.snapshot.read()
    }

    pub fn try_snapshot(&self) -> Option<RwLockReadGuard<'_, Snapshot>> {
        self.snapshot.try_read()
    }

    /// Cached pawn→name resolution. The snapshot walk only re-reads the
    /// controller when the cache entry is missing or stale, so the 16 ms hot
    /// path never pays for a string read per frame.
    fn resolve_name(&self, pawn: usize) -> Option<Arc<str>> {
        let now = Instant::now();
        {
            let cache = self.names.lock();
            if let Some(entry) = cache.get(&pawn) {
                let ttl = if entry.name.is_some() {
                    NAME_CACHE_TTL_MS
                } else {
                    NAME_RETRY_MS
                };
                if now.saturating_duration_since(entry.last).as_millis() < ttl {
                    return entry.name.clone();
                }
            }
        }
        let resolved = unsafe {
            Pawn::new(pawn)
                .name()
                .and_then(|raw| sanitize_player_name(&raw))
                .map(Arc::<str>::from)
        };
        let mut cache = self.names.lock();
        if cache.len() >= NAME_CACHE_CAPACITY && !cache.contains_key(&pawn) {
            // Pawn addresses are recycled between matches; clearing keeps the
            // map bounded and drops the previous match's names in one step.
            cache.clear();
        }
        cache.insert(
            pawn,
            CachedName {
                name: resolved.clone(),
                last: now,
            },
        );
        resolved
    }

    fn invalidate_snapshot(&self) {
        *self.snapshot.write() = Snapshot::default();
        self.names.lock().clear();
    }

    /// Read-only snapshot, вызывается из тик-лупа и Present-хука.
    pub fn refresh(&self) {
        // Build guard: офсеты сняты под конкретный engine build. На другом
        // билде ни entity layout, ни dw* не валидны — читать память нельзя.
        if !matches!(modules::build_supported(), Some(true)) {
            if !BUILD_WARNED.swap(true, Ordering::Relaxed) {
                trace(&format!(
                    "refresh: build guard blocked snapshot (actual={:?}, expected={})",
                    modules::build_number(),
                    offsets::EXPECTED_BUILD_NUMBER
                ));
            }
            self.invalidate_snapshot();
            return;
        }
        if !offsets::is_resolved() {
            trace("refresh: offsets not resolved");
            self.invalidate_snapshot();
            return;
        }
        let client = match modules::module_base("client.dll") {
            Some(b) => b,
            None => {
                trace("refresh: client.dll missing");
                self.invalidate_snapshot();
                return;
            }
        };
        let mut snap = Snapshot::default();
        let (screen_w, screen_h) = viewport();
        snap.screen_w = screen_w;
        snap.screen_h = screen_h;
        // ESP-only reads are gated: names, weapon display strings, money, helmet
        // and the C4 inventory walk cost validation syscalls per player, so they
        // only run when the overlay actually needs them (that gating is part of
        // the refresh budget: an unfiltered refresh hit 45 ms in the playtest).
        let (
            want_name,
            want_local_name,
            want_weapon_name,
            want_weapon,
            want_money,
            want_armor,
            want_bomb,
            want_spectators,
        ) = {
            use yandere_config::settings::{esp_bits, has_flag};
            let settings = self.settings();
            let esp = &settings.esp;
            let flags = if esp.enemies.flags {
                esp.enemies.flags_type
            } else {
                0
            } | if esp.teammates.flags {
                esp.teammates.flags_type
            } else {
                0
            };
            (
                esp.enabled && (esp.enemies.name || esp.teammates.name),
                settings.misc.watermark
                    || settings.visual.hud.spectators
                    || settings.ui.spectator_list,
                esp.enabled && (esp.enemies.weapon || esp.teammates.weapon),
                esp.enabled
                    && (esp.enemies.weapon
                        || esp.teammates.weapon
                        || esp.enemies.ammo
                        || esp.teammates.ammo),
                esp.enabled && has_flag(flags, esp_bits::FLAG_CASH),
                esp.enabled && has_flag(flags, esp_bits::FLAG_ARMOR),
                esp.enabled && has_flag(flags, esp_bits::FLAG_BOMB),
                settings.visual.hud.spectators || settings.ui.spectator_list,
            )
        };

        unsafe {
            if let Some(matrix) = crate::memory::read_unchecked::<Mat4>(client + DW_VIEW_MATRIX) {
                if matrix.iter().all(|value| value.is_finite()) {
                    snap.view_matrix = matrix;
                } else {
                    trace("refresh: view matrix contains non-finite values");
                }
            }
            let t = std::time::Instant::now();
            if let Some(local) = Pawn::local() {
                if let Some(fields) = local.fields() {
                    snap.local_address = local.address;
                    snap.local_alive = fields.health > 0 && fields.life_state == 0;
                    snap.local_team = fields.team;
                    snap.local_origin = fields.origin;
                    snap.local_velocity = fields.velocity;
                    snap.client_tick = fields.simulation_tick.max(0) as u32;
                    if want_local_name {
                        snap.local_name = self.resolve_name(local.address);
                    }
                    if let Some(controller) = Pawn::local_controller() {
                        snap.local_ping =
                            crate::memory::read_unchecked::<u32>(controller + CONTROLLER_PING)
                                .unwrap_or(0);
                    }
                }
            }
            PROF_LOCAL_US.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
            let t = std::time::Instant::now();
            // Walk only the 64 player controller slots (1..=64) instead of scanning all
            // 700-1000+ world entities (props, weapons, decals) every Present frame.
            let mut entries = Vec::with_capacity(16);
            for slot in 1..=64usize {
                let Some(controller) = EntityList::slot(slot) else {
                    continue;
                };
                if want_spectators && snap.local_address != 0 {
                    if let Some(obs_handle) =
                        crate::memory::read_unchecked::<u32>(controller + CONTROLLER_OBSERVER_PAWN)
                    {
                        if obs_handle != 0 && obs_handle != u32::MAX {
                            if let Some(obs_pawn) = EntityList::slot((obs_handle & 0x7FFF) as usize)
                            {
                                if obs_pawn != snap.local_address {
                                    let observer = crate::memory::read_ptr_unchecked(
                                        obs_pawn + PAWN_OBSERVER_SERVICES,
                                    )
                                    .unwrap_or(0);
                                    if observer != 0 {
                                        let target = crate::memory::read_unchecked::<u32>(
                                            observer + OBSERVER_TARGET,
                                        )
                                        .unwrap_or(u32::MAX);
                                        if target != u32::MAX
                                            && EntityList::slot((target & 0x7FFF) as usize)
                                                == Some(snap.local_address)
                                        {
                                            if let Some(name) = self.resolve_name(obs_pawn) {
                                                snap.spectators.push(name);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                let Some(pawn_handle) =
                    crate::memory::read_unchecked::<u32>(controller + CONTROLLER_PLAYER_PAWN)
                else {
                    continue;
                };
                if pawn_handle == 0 || pawn_handle == u32::MAX {
                    continue;
                }
                let pawn_slot = (pawn_handle & 0x7FFF) as usize;
                let Some(instance) = EntityList::slot(pawn_slot) else {
                    continue;
                };
                entries.push((pawn_slot, instance));
            }
            PROF_ENTRIES.fetch_add(entries.len() as u64, Ordering::Relaxed);
            PROF_ITER_US.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
            let t = std::time::Instant::now();
            for (index, instance) in entries {
                let Some(fields) = Pawn::new(instance).fields() else {
                    continue;
                };
                if fields.health <= 0 || fields.life_state != 0 {
                    continue;
                }
                if !(2..=3).contains(&fields.team) {
                    continue;
                }
                snap.players.push(PlayerSnapshot {
                    flags: fields.flags,
                    collision_valid: fields.bounds_max.x > fields.bounds_min.x
                        && fields.bounds_max.y > fields.bounds_min.y
                        && fields.bounds_max.z > fields.bounds_min.z,
                    simulation_tick: fields.simulation_tick,
                    simulation_time: fields.simulation_time,
                    index,
                    address: instance,
                    health: fields.health,
                    armor: fields.armor,
                    team: fields.team,
                    spotted: fields.spotted,
                    scoped: fields.scoped,
                    alive: true,
                    origin: fields.origin,
                    bounds_min: if fields.bounds_max.z > fields.bounds_min.z {
                        fields.bounds_min
                    } else {
                        // Collision property not streamed in yet: fall back to a
                        // standing capsule on top of the abs origin (origin is
                        // at the feet, so the box grows upward only).
                        Vec3::new(
                            fields.origin.x - 16.0,
                            fields.origin.y - 16.0,
                            fields.origin.z,
                        )
                    },
                    bounds_max: if fields.bounds_max.z > fields.bounds_min.z {
                        fields.bounds_max
                    } else {
                        Vec3::new(
                            fields.origin.x + 16.0,
                            fields.origin.y + 16.0,
                            fields.origin.z + 72.0,
                        )
                    },
                    velocity: fields.velocity,
                    enemy: fields.team != snap.local_team,
                    name: if want_name {
                        self.resolve_name(instance)
                    } else {
                        None
                    },
                    money: if want_money {
                        Pawn::new(instance).money().unwrap_or(0)
                    } else {
                        0
                    },
                    helmet: if want_armor {
                        Pawn::new(instance)
                            .item_services()
                            .map(|(helmet, _)| helmet)
                            .unwrap_or(false)
                    } else {
                        false
                    },
                    has_c4: want_bomb && Pawn::new(instance).has_c4(),
                    weapon: if want_weapon {
                        Pawn::new(instance)
                            .weapon(want_weapon_name)
                            .unwrap_or_default()
                    } else {
                        WeaponFields::default()
                    },
                });
            }
            // Far-to-near: nearer boxes are painted last, on top of the further
            // ones (same order as the C++ overlay).
            let local_origin = snap.local_origin;
            snap.players.sort_by(|a, b| {
                b.origin
                    .distance_to(local_origin)
                    .partial_cmp(&a.origin.distance_to(local_origin))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            PROF_PAWN_US.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
            PROF_PLAYERS.fetch_add(snap.players.len() as u64, Ordering::Relaxed);
        }
        snap.valid = snap.local_address != 0;
        snap.observed_at = Some(Instant::now());
        *self.snapshot.write() = snap;
        PROF_CALLS.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn invalidation_discards_players_and_cached_names() {
        let state = GameState::new();
        {
            let mut snapshot = state.snapshot.write();
            snapshot.valid = true;
            snapshot.local_address = 123;
            snapshot.players.push(PlayerSnapshot::default());
            snapshot.spectators.push(Arc::from("old spectator"));
        }
        state.names.lock().insert(
            123,
            CachedName {
                name: Some(Arc::from("old player")),
                last: Instant::now(),
            },
        );
        state.invalidate_snapshot();
        let snapshot = state.snapshot();
        assert!(!snapshot.valid);
        assert_eq!(snapshot.local_address, 0);
        assert!(snapshot.players.is_empty());
        assert!(snapshot.spectators.is_empty());
        assert!(state.names.lock().is_empty());
    }
}
