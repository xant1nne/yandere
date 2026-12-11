// Config: amphs jumpbug.cpp 4-step subtick duck/jump pulse port.
// Offsets: pawn fields and command layouts are owned by yandere_core/schema.
use parking_lot::Mutex;
use yandere_core::{
    math::Vec3,
    trace,
    usercmd::{UserCmd, FL_ONGROUND, IN_DUCK, IN_JUMP},
};

const TICK_INTERVAL: f32 = 1.0 / 64.0;
const FLOOR_PROBE: f32 = 2.0;
const STANDABLE_NORMAL: f32 = 0.7;
const JUMPBUG_HARD_NORMAL: f32 = 0.985;

#[derive(Default)]
struct Cycle {
    pawn: usize,
    active_this_tick: bool,
}
static CYCLE: Mutex<Cycle> = Mutex::new(Cycle {
    pawn: 0,
    active_this_tick: false,
});

pub(super) fn reset() {
    *CYCLE.lock() = Cycle::default();
}

fn probe_delta(velocity: Vec3) -> Vec3 {
    velocity
        .scale(TICK_INTERVAL)
        .sub(Vec3::new(0.0, 0.0, FLOOR_PROBE))
}

fn landing_contact(hit: trace::TraceResult) -> bool {
    hit.fraction.is_finite()
        && (0.0..1.0).contains(&hit.fraction)
        && hit.normal.z.is_finite()
        && hit.normal.z >= STANDABLE_NORMAL
}

fn jumpbug_pulse_allowed(hit: trace::TraceResult, velocity: Vec3) -> bool {
    if !landing_contact(hit) || hit.normal.z < JUMPBUG_HARD_NORMAL {
        return false;
    }
    let dot = velocity.x * hit.normal.x + velocity.y * hit.normal.y;
    hit.normal.z >= 0.98 || dot >= 0.0
}

pub(super) fn run(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled {
        reset();
        return false;
    }
    let Some(pawn) = super::impls::live_pawn() else {
        reset();
        return false;
    };
    let Some(flags) = pawn.flags() else {
        reset();
        return false;
    };
    let mut cycle = CYCLE.lock();
    if cycle.pawn != pawn.address {
        *cycle = Cycle {
            pawn: pawn.address,
            active_this_tick: false,
        };
    }
    cycle.active_this_tick = false;

    let jump_held = super::impls::jump_input_held(cmd.buttons() | cmd.base_buttons());
    if !jump_held || flags & FL_ONGROUND != 0 {
        return false;
    }
    let Some(origin) = pawn.origin() else {
        return false;
    };
    let Some(velocity) = pawn.abs_velocity() else {
        return false;
    };
    if ![velocity.x, velocity.y, velocity.z]
        .iter()
        .all(|v| v.is_finite())
        || velocity.z > 0.0
    {
        return false;
    }
    let Some(hit) = trace::trace_checked(
        origin,
        probe_delta(velocity),
        pawn.address,
        trace::MASK_SOLID,
    ) else {
        return false;
    };
    if !jumpbug_pulse_allowed(hit, velocity) {
        return false;
    }

    let when = hit.fraction.clamp(0.001, 0.99);
    // amphs jumpbug.cpp 4-step subtick pulse:
    // duck_down@0.0 -> duck_up@when -> jump_up@when -> jump_down@when.
    let mut ok = true;
    ok &= cmd.append_subtick_button(IN_DUCK, 0.0, true);
    ok &= cmd.append_subtick_button(IN_DUCK, when, false);
    ok &= cmd.append_subtick_button(IN_JUMP, when, false);
    ok &= cmd.append_subtick_button(IN_JUMP, when, true);
    cycle.active_this_tick = ok;
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn celerity_probe_uses_full_velocity_and_two_units_below_next_tick() {
        let delta = probe_delta(Vec3::new(320.0, -128.0, -256.0));
        assert_eq!((delta.x, delta.y, delta.z), (5.0, -2.0, -6.0));
    }
    #[test]
    fn celerity_landing_accepts_floor_and_rejects_wall_miss_and_unknown() {
        let hit = |fraction, z| trace::TraceResult {
            fraction,
            normal: Vec3::new(0.0, 0.0, z),
            ..Default::default()
        };
        assert!(landing_contact(hit(0.5, 0.7)));
        assert!(!landing_contact(hit(1.0, 1.0)));
        assert!(!landing_contact(hit(0.5, 0.69)));
        assert!(!landing_contact(hit(f32::NAN, 1.0)));
    }
}
