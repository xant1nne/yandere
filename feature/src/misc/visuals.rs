// Config block: клиентские визуальные фичи, которым не нужен UserCmd (только
// запись в сущности). Всё под MutationGuard + allow_writes; без разрешения —
// полный no-op.
use parking_lot::Mutex;
use yandere_config::offsets::{PAWN_SPOTTED, PAWN_SPOTTED_BY_MASK};
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;
use yandere_core::{memory, mutation};

static FLASH_MODIFIED_PAWN: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// Reveal radar: marks enemy pawns as spotted (`m_entitySpottedState.m_bSpotted` + mask)
/// using live schema resolution with build-14201 fallback.
pub fn reveal_radar_game_thread(state: &GameState) {
    let want_radar = state
        .try_settings()
        .is_some_and(|s| s.misc.allow_writes && s.misc.reveal_radar);
    if !want_radar || !mutation::is_allowed() {
        return;
    }
    let Some(_guard) = mutation::acquire() else {
        return;
    };
    let Some(snapshot) = state.try_snapshot() else {
        return;
    };
    if !snapshot.valid {
        return;
    }
    let (spotted_off, mask_off) =
        crate::combat::weapon::field("C_CSPlayerPawn", "m_entitySpottedState")
            .map(|base| (base + 0x8, base + 0xC))
            .unwrap_or((PAWN_SPOTTED, PAWN_SPOTTED_BY_MASK));
    for player in snapshot.players.iter() {
        if player.address == snapshot.local_address || !player.enemy || !player.alive {
            continue;
        }
        unsafe {
            memory::write(player.address + spotted_off, 1u8);
            memory::write(player.address + mask_off, [0xFFFF_FFFFu32, 0xFFFF_FFFFu32]);
        }
    }
}

fn reveal_radar(state: &GameState) {
    reveal_radar_game_thread(state);
}

fn update_flash_removal(enabled: bool, max_alpha: f32, guard: &mutation::MutationGuard) {
    let Some(pawn) = (unsafe { Pawn::local().filter(|p| p.alive()) }) else {
        *FLASH_MODIFIED_PAWN.lock() = None;
        return;
    };
    if enabled {
        let Some(offset) = crate::combat::weapon::field("C_CSPlayerPawnBase", "m_flFlashMaxAlpha")
        else {
            return;
        };
        let target = if max_alpha.is_finite() {
            max_alpha.clamp(0.0, 255.0)
        } else {
            0.0
        };
        if unsafe { guard.write(pawn.address + offset, target) } {
            *FLASH_MODIFIED_PAWN.lock() = Some((pawn.address, offset));
        }
    } else if let Some((saved_pawn, offset)) = FLASH_MODIFIED_PAWN.lock().take() {
        if saved_pawn == pawn.address {
            unsafe { guard.write(pawn.address + offset, 255.0f32) };
        }
    }
}

/// Вызывается из Present-кадра после обновления snapshot.
pub fn on_frame(state: &GameState) {
    super::camera::on_frame(state);
    let Some((want_radar, remove_flash, flash_alpha)) = state.try_settings().map(|s| {
        (
            s.misc.reveal_radar,
            s.visual.viewmodel.remove_flash,
            s.visual.viewmodel.flash_alpha,
        )
    }) else {
        return;
    };
    if !mutation::is_allowed() {
        return;
    }
    let Some(guard) = mutation::acquire() else {
        return;
    };
    update_flash_removal(remove_flash, flash_alpha, &guard);
    if want_radar {
        reveal_radar(state);
    }
}
