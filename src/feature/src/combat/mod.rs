// Combat subsystem root: unified entry points, shared types, and module exports.
pub mod antiaim;
pub mod autostop;
pub mod cmd;
pub mod hide_shots;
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
    NoPoint,
    WeaponUnknown,
    WeaponNotReady,
    TraceUnknown,
    Blocked,
    AccuracyUnknown,
    LowChance,
    LowDamage,
    NoSpreadUnknown,
    Budget,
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
            Self::NoPoint => "hitbox unavailable",
            Self::WeaponUnknown => "unsupported weapon / accuracy unavailable",
            Self::WeaponNotReady => "weapon not ready",
            Self::TraceUnknown => "trace unavailable",
            Self::Blocked => "target blocked",
            Self::AccuracyUnknown => "accuracy unavailable",
            Self::LowChance => "hitchance below threshold",
            Self::LowDamage => "damage below threshold",
            Self::NoSpreadUnknown => "nospread solution unavailable",
            Self::Budget => "evaluation budget reached",
            Self::WriteFailed => "command / mouse write failed",
            Self::Ready => "ready",
        }
    }
}

pub fn report(reason: Reason) {
    yandere_core::state::set_combat_status(reason.label());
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
    let legit = settings.combat.legit.group();
    if !legit.aimbot {
        return Decision::default();
    }
    let mut hitboxes = [false; 6];
    hitboxes[..5].copy_from_slice(&legit.hitboxes);
    let cfg = scan::ScanConfig {
        max_fov: legit.fov,
        hitchance_target: 0,
        min_damage: if legit.autowall {
            legit.min_damage.clamp(1, 100)
        } else {
            1
        },
        lethal_damage: false,
        extrapolation_ticks: 0,
        use_multipoints: false,
        point_scale: 0.0,
        dynamic_pointscale: false,
        hitboxes,
        allow_autowall: legit.autowall,
        require_ready: false,
        no_spread: false,
    };
    drop(settings);
    let decision = scan::scan(state, tick, preferred, &cfg);
    report(decision.reason);
    decision
}
