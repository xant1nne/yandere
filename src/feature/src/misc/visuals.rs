// Config block: клиентские визуальные фичи, которым не нужен UserCmd (только
// запись в сущности). Всё под MutationGuard + allow_writes; без разрешения —
// полный no-op.
use parking_lot::Mutex;
use yandere_config::offsets::{PAWN_SPOTTED, PAWN_SPOTTED_BY_MASK};
use yandere_core::pawn::Pawn;
use yandere_core::state::GameState;
use yandere_core::{memory, mutation};

static FLASH_MODIFIED_PAWN: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// Reveal radar: помечает врагов как «замеченных» (m_bSpotted + маска), как это
/// делает движок для подсказок радара. Пишем только чужих живых пехотинцев.
fn reveal_radar(state: &GameState) {
    let snapshot = state.snapshot();
    if !snapshot.valid {
        return;
    }
    for player in snapshot.players.iter() {
        if player.address == snapshot.local_address || !player.enemy {
            continue;
        }
        unsafe {
            memory::write(player.address + PAWN_SPOTTED, 1u8);
            memory::write(
                player.address + PAWN_SPOTTED_BY_MASK,
                [0xFFFF_FFFFu32, 0xFFFF_FFFFu32],
            );
        }
    }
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
