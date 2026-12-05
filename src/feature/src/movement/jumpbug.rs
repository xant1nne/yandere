// Config: Celerity c_jumpbug::run port, one-tick ray forecast with a 2-unit probe.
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

#[derive(Default)]
struct Cycle {
    pawn: usize,
    ducked: bool,
}
static CYCLE: Mutex<Cycle> = Mutex::new(Cycle {
    pawn: 0,
    ducked: false,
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
            ducked: false,
        };
    }
    if flags & FL_ONGROUND != 0 {
        let jump = cycle.ducked;
        cycle.ducked = false;
        // Celerity publishes jump on the first grounded command after its duck.
        return jump && cmd.add_buttons(IN_JUMP);
    }
    let Some(origin) = pawn.origin() else {
        cycle.ducked = false;
        return false;
    };
    if cycle.ducked {
        return false;
    }
    let Some(velocity) = pawn.abs_velocity() else {
        return false;
    };
    if ![velocity.x, velocity.y, velocity.z]
        .iter()
        .all(|v| v.is_finite())
        || velocity.z >= 0.0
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
    if !landing_contact(hit) || !cmd.add_buttons(IN_DUCK) {
        return false;
    }
    cycle.ducked = true;
    true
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
