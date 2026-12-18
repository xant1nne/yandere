// Combat subsystem root: unified entry points, shared types, and module exports.
pub mod antiaim;
pub mod autostop;
pub mod cmd;
mod dump_aa;
mod dump_rules;
mod extrapolation;
pub mod hitbox;
pub mod lagcomp;
pub mod legit;
pub mod math;
pub mod multipoint;
pub mod rage;
pub mod scan;
pub mod silent;
pub mod target;
pub mod weapon;

use yandere_core::math::{QAngle, Vec3};
use yandere_core::state::GameState;

pub fn trace_diagnostics() -> String {
    scan::trace_diagnostics()
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub index: usize,
    pub address: usize,
    pub origin: Vec3,
    pub velocity: Vec3,
    pub health: i32,
    pub score: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Decision {
    pub fire: bool,
    pub target: Option<Target>,
    pub point: Vec3,
    pub angles: QAngle,
    pub hitchance: f32,
    pub damage: f32,
    pub reason: Reason,
}

impl Default for Decision {
    fn default() -> Self {
        Self {
            fire: false,
            target: None,
            point: Vec3::default(),
            angles: QAngle::default(),
            hitchance: 0.0,
            damage: 0.0,
            reason: Reason::Disabled,
        }
    }
}

pub fn local_view_angles() -> Option<QAngle> {
    crate::misc::camera::real_view().map(|(_, angles)| angles)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Disabled,
    InputBlocked,
    InvalidSnapshot,
    ViewUnknown,
    NoTarget,
    NoEnemies,
    NoPoint,
    WeaponUnknown,
    WeaponNotReady,
    ScopePending,
    TraceUnknown,
    Blocked,
    AccuracyUnknown,
    LowChance,
    LowDamage,
    NoSpreadUnknown,
    Budget,
    BacktrackUnavailable,
    WriteFailed,
    Ready,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::InputBlocked => "menu / focus",
            Self::InvalidSnapshot => "snapshot unavailable",
            Self::ViewUnknown => "view unavailable",
            Self::NoTarget => "no candidate in FOV",
            Self::NoEnemies => "no eligible enemies",
            Self::NoPoint => "hitbox unavailable",
            Self::WeaponUnknown => "unsupported weapon / accuracy unavailable",
            Self::WeaponNotReady => "weapon not ready",
            Self::ScopePending => "scope pending",
            Self::TraceUnknown => "trace unavailable",
            Self::Blocked => "target blocked",
            Self::AccuracyUnknown => "accuracy unavailable",
            Self::LowChance => "hitchance below threshold",
            Self::LowDamage => "damage below threshold",
            Self::NoSpreadUnknown => "nospread solution unavailable",
            Self::Budget => "evaluation budget reached",
            Self::BacktrackUnavailable => {
                "backtrack unavailable: historical pose / server rewind unverified"
            }
            Self::WriteFailed => "command / mouse write failed",
            Self::Ready => "ready",
        }
    }
}

pub fn report(reason: Reason) {
    yandere_core::state::set_combat_status(reason.label());
    scan::note_reported_reason(reason.label());
}

/// Reports a decision produced without a firearm scan (for example knifebot)
/// and clears stale scan geometry from previous ticks.
pub(crate) fn report_non_scan(reason: Reason) {
    yandere_core::state::set_combat_status(reason.label());
    scan::note_non_scan_reason(reason.label());
}

/// Reports an auxiliary combat status (legit trigger / hide-on-shot) while
/// keeping `last_scan reason=` aligned with the visible status.
pub(crate) fn report_status(label: &'static str) {
    yandere_core::state::set_combat_status(label);
    scan::note_reported_reason(label);
}

pub fn run(state: &GameState, tick: u32) -> Decision {
    rage::evaluate(state, tick)
}

pub fn run_legit(state: &GameState, tick: u32, preferred: usize) -> Decision {
    let Some(settings) = state.try_settings() else {
        return Decision::default();
    };
    if !settings.combat.legit.enabled {
        return Decision::default();
    }
    let Some(legit) = rage::active_group_index().and_then(|i| settings.combat.legit.groups.get(i))
    else {
        return Decision::default();
    };
    if !legit.aimbot {
        return Decision::default();
    }
    let mut hitboxes = [false; 6];
    hitboxes[..5].copy_from_slice(&legit.hitboxes);
    let zones = (legit.aim_type == 1).then_some([legit.body_zone_radius, legit.head_zone_radius]);
    if zones.is_some() {
        hitboxes[2..].fill(false);
    }
    let cfg = scan::ScanConfig {
        legit_zones: zones,
        shot_tick: None,
        max_fov: legit.fov,
        // Acquisition follows the selected aim point, not a different point
        // chosen for its HC. Trigger/stop evaluates accuracy independently.
        hitchance_target: 0,
        min_damage: if legit.autowall {
            legit.min_damage.clamp(1, 100)
        } else {
            1
        },
        lethal_damage: false,
        extrapolation_ticks: 0,
        backtrack_ticks: 0,
        use_multipoints: false,
        point_scale: 0.0,
        dynamic_pointscale: false,
        hitboxes,
        allow_autowall: legit.autowall,
        max_penetration_traces: 6,
        force_shot: false,
        force_shot_hitchance: 0,
        double_precision: false,
        require_ready: false,
        seeded_spread: false,
        no_spread: false,
        rank_candidates: false,
    };
    drop(settings);
    let decision = scan::scan(state, tick, preferred, &cfg);
    report(decision.reason);
    decision
}
