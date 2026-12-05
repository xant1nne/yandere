// Config: Celerity c_bhop::run port; preserve grounded input, suppress jump in air.
// Offsets: command layouts and pawn fields are owned by yandere_core/schema.
// Source: celerity/src/features/movement/movement.cpp (His local reference).
use std::sync::atomic::{AtomicU64, Ordering};
use yandere_core::{
    math::Vec3,
    usercmd::{UserCmd, IN_JUMP},
};

static GROUND_PASSES: AtomicU64 = AtomicU64::new(0);
static AIR_CLEARS: AtomicU64 = AtomicU64::new(0);

pub(super) fn diagnostics() -> String {
    format!(
        "hop_mode=celerity hop_ground_passes={} hop_air_clears={}",
        GROUND_PASSES.swap(0, Ordering::Relaxed),
        AIR_CLEARS.swap(0, Ordering::Relaxed),
    )
}

/// Celerity bhop is stateless; there is no held output or cached plan to reset.
pub fn reset() {}

pub(super) fn run(cmd: UserCmd, enabled: bool) -> bool {
    if !enabled {
        return false;
    }
    let Some(pawn) = super::impls::live_pawn() else {
        return false;
    };
    let Some(flags) = pawn.flags() else {
        return false;
    };
    let jump_requested = (cmd.buttons() | cmd.base_buttons()) & IN_JUMP != 0;
    if flags & yandere_core::usercmd::FL_ONGROUND != 0 {
        if jump_requested {
            GROUND_PASSES.fetch_add(1, Ordering::Relaxed);
        }
        // No generated press, changed bit, or subtick: keep the game's input.
        return jump_requested;
    }
    if jump_requested {
        cmd.clear_button_events(IN_JUMP);
        AIR_CLEARS.fetch_add(1, Ordering::Relaxed);
    }
    false
}

/// Resolves `m_Collision.m_collisionAttribute.m_nInteractsWith` from live CS2 schema
/// (Solas `solace_common.cpp:153-156`).
pub(super) fn pawn_interact_mask(pawn_address: usize) -> Option<u64> {
    let collision = crate::combat::weapon::field("C_BaseModelEntity", "m_Collision")?;
    let attribute = crate::combat::weapon::field("CCollisionProperty", "m_collisionAttribute")?;
    let interacts =
        crate::combat::weapon::field("VPhysicsCollisionAttribute_t", "m_nInteractsWith")?;
    unsafe { yandere_core::memory::read::<u64>(pawn_address + collision + attribute + interacts) }
        .filter(|&m| m != 0)
}

/// Matches Solas `PlayerHull` (`solace_common.cpp:88-125`): falls back to the engine
/// standing/ducked hull if `m_Collision` bounds diverge.
pub(super) fn engine_hull_bounds(pawn_address: usize, bounds: (Vec3, Vec3)) -> (Vec3, Vec3) {
    let ducked = unsafe {
        yandere_core::memory::read_ptr(
            pawn_address + yandere_config::offsets::PAWN_MOVEMENT_SERVICES,
        )
        .and_then(|services| {
            let off = crate::combat::weapon::field("CCSPlayer_MovementServices", "m_bDucked")?;
            yandere_core::memory::read::<u8>(services + off).map(|v| v != 0)
        })
        .unwrap_or(false)
    };
    let engine_mins = Vec3::new(-16.0, -16.0, 0.0);
    let engine_maxs = Vec3::new(16.0, 16.0, if ducked { 54.0 } else { 72.0 });
    let near = |a: Vec3, b: Vec3| {
        (a.x - b.x).abs() <= 0.01 && (a.y - b.y).abs() <= 0.01 && (a.z - b.z).abs() <= 0.01
    };
    if near(bounds.0, engine_mins) && near(bounds.1, engine_maxs) {
        bounds
    } else {
        (engine_mins, engine_maxs)
    }
}
