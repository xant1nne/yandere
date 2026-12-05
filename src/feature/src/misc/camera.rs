// Config: build 14201 camera slots verified by tools/audit_camera.mjs on local PE.
// Offsets are aliases; settings remain off by default. No worker or tick loop.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use yandere_config::offsets::{
    CSGO_INPUT_CAMERA_OFFSET, CSGO_INPUT_IN_THIRDPERSON, VIEW_FLAG_EXPLICIT_ASPECT,
    VIEW_SETUP_ASPECT_RATIO, VIEW_SETUP_FLAGS, VIEW_SETUP_ORIGIN, VIEW_SETUP_VIEW_ANGLE,
    VIEW_SETUP_WORLD_FOV,
};
use yandere_core::{
    hooks::VTableHook,
    math::{QAngle, Vec3},
    memory, modules, mutation,
    pawn::Pawn,
    state::GameState,
    trace,
    usercmd::UserCmd,
};
const VIEW_SLOT_RVA: usize = 0x1C9F628;
const VIEW_TARGET_RVA: usize = 0xB97500;
const ANGLE_SYNC_SLOT_RVA: usize = 0x1C9D4F0;
const ANGLE_SYNC_TARGET_RVA: usize = 0xCE6C20;
const SET_VIEW_ANGLES_RVA: usize = 0xB7B990;
const GET_VIEW_ANGLES_RVA: usize = 0xB6BA40;
const CVAR_REFRESH: Duration = Duration::from_millis(250);
const CAMERA_MARGIN: f32 = 2.0;
type ViewFn = unsafe extern "system" fn(usize, usize);
type SyncAnglesFn = unsafe extern "system" fn(usize, i32);
type SetAnglesFn = unsafe extern "system" fn(usize, i32, *const QAngle);
type GetAnglesFn = unsafe extern "system" fn(usize, i32) -> usize;
static VIEW_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ANGLE_SYNC_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static HOOKS: Mutex<Vec<VTableHook>> = Mutex::new(Vec::new());
static VIEW_ISOLATED: AtomicBool = AtomicBool::new(false);
static PRESERVE_REQUESTED: AtomicBool = AtomicBool::new(false);
pub fn request_silent_view() {
    PRESERVE_REQUESTED.store(true, Ordering::Release);
}
pub fn silent_view_available() -> bool {
    VIEW_ISOLATED.load(Ordering::Acquire)
}
struct ThirdPersonSaved {
    input: usize,
    flag: u8,
    orbit: [f32; 3],
}
static THIRD_PERSON: Mutex<Option<ThirdPersonSaved>> = Mutex::new(None);
static LAST_CVARS: Mutex<Option<Instant>> = Mutex::new(None);

pub fn real_view() -> Option<(usize, QAngle)> {
    if modules::build_supported() != Some(true) {
        return None;
    }
    let input = modules::csgo_input()?;
    let base = modules::module_base("client.dll")?;
    // Read the latest mouse frame, not a stale +688 while input frames exist.
    // sync_angles prevents the player's AA command from contaminating either store.
    let get: GetAnglesFn = unsafe { std::mem::transmute(base + GET_VIEW_ANGLES_RVA) };
    let address = unsafe { get(input, 0) };
    let raw = unsafe { memory::read::<[f32; 3]>(address)? };
    if !raw.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some((address, QAngle::new(raw[0], raw[1], raw[2])))
}

pub fn init() -> usize {
    if modules::build_supported() != Some(true) {
        return 0;
    }
    let Some(base) = modules::module_base("client.dll") else {
        return 0;
    };
    let mut hooks = HOOKS.lock();
    if !hooks.is_empty() {
        return hooks.len();
    }
    if unsafe { memory::read::<[u8; 3]>(base + SET_VIEW_ANGLES_RVA) } != Some([0x85, 0xd2, 0x75]) {
        return 0;
    }
    for (slot, target, detour, original) in [
        (
            VIEW_SLOT_RVA,
            VIEW_TARGET_RVA,
            override_view as *const () as usize,
            &VIEW_ORIGINAL,
        ),
        (
            ANGLE_SYNC_SLOT_RVA,
            ANGLE_SYNC_TARGET_RVA,
            sync_angles as *const () as usize,
            &ANGLE_SYNC_ORIGINAL,
        ),
    ] {
        if unsafe { memory::read_ptr(base + slot) } != Some(base + target) {
            continue;
        }
        original.store(base + target, Ordering::Release);
        if let Some(hook) = unsafe { VTableHook::install_slot(base + slot, detour) } {
            hooks.push(hook);
        }
    }
    VIEW_ISOLATED.store(hooks.len() == 2, Ordering::Release);
    hooks.len()
}

unsafe extern "system" fn sync_angles(this: usize, slot: i32) {
    let original = ANGLE_SYNC_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return;
    }
    let preserve =
        mutation::is_allowed() && slot == 0 && PRESERVE_REQUESTED.load(Ordering::Acquire);
    let saved = if preserve {
        real_view().map(|(_, angles)| angles)
    } else {
        None
    };
    let call: SyncAnglesFn = std::mem::transmute(original);
    call(this, slot);
    if let Some(angles) = saved {
        if let (Some(base), Some(input)) =
            (modules::module_base("client.dll"), modules::csgo_input())
        {
            let set: SetAnglesFn = std::mem::transmute(base + SET_VIEW_ANGLES_RVA);
            set(input, slot, &angles);
        }
    }
}

#[cfg(test)]
unsafe fn restore_mouse_view(
    guard: &mutation::MutationGuard,
    input: usize,
    slot: i32,
    angles: QAngle,
    set: SetAnglesFn,
) {
    if guard.write(
        input + yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES,
        [angles.pitch, angles.yaw, angles.roll],
    ) {
        set(input, slot, &angles);
    }
}

fn restore_thirdperson() {
    if let Some(saved) = THIRD_PERSON.lock().take() {
        // A saved override must be restored even after the runtime gate closes.
        unsafe {
            memory::write(saved.input + CSGO_INPUT_IN_THIRDPERSON, saved.flag);
            memory::write(saved.input + CSGO_INPUT_CAMERA_OFFSET, saved.orbit);
        }
    }
}

fn normalize_deg(mut angle: f32) -> f32 {
    while angle > 180.0 {
        angle -= 360.0;
    }
    while angle < -180.0 {
        angle += 360.0;
    }
    angle
}

fn angle_distance(a: QAngle, b: QAngle) -> f32 {
    let dp = a.pitch - b.pitch;
    let dy = normalize_deg(a.yaw - b.yaw);
    dp.hypot(dy)
}

unsafe extern "system" fn override_view(this: usize, setup: usize) {
    let original = VIEW_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return;
    }
    // Use the active mouse frame consistently with AA and the surface crosshair.
    let input_view = real_view().map(|(_, angles)| angles);
    let preserve_camera = mutation::is_allowed() && PRESERVE_REQUESTED.load(Ordering::Acquire);
    let thirdperson_requested = yandere_core::state()
        .try_settings()
        .is_some_and(|s| s.visual.viewmodel.thirdperson);
    // Solas `CameraHold::BeforeViewSetup` (camera_hold.cpp:248-282):
    // In first-person, temporarily align `pawn->m_angEyeAngles` with the mouse view
    // so `OverrideView` renders the camera from mouse angles while the model keeps AA angles.
    let mut saved_eye: Option<(usize, QAngle)> = None;
    if preserve_camera && !thirdperson_requested {
        if let (Some(view), Some(pawn), Some(eye_off)) = (
            input_view,
            Pawn::local().filter(|p| p.alive()),
            crate::combat::weapon::field("C_CSPlayerPawn", "m_angEyeAngles"),
        ) {
            let eye_addr = pawn.address + eye_off;
            if let Some(raw) = memory::read::<[f32; 3]>(eye_addr) {
                if raw.iter().all(|v| v.is_finite()) {
                    let eye = QAngle::new(raw[0], raw[1], raw[2]);
                    if angle_distance(eye, view) > 0.01 {
                        if let Some(guard) = mutation::acquire() {
                            if guard.write(eye_addr, [view.pitch, view.yaw, 0.0]) {
                                saved_eye = Some((eye_addr, eye));
                            }
                        }
                    }
                }
            }
        }
    }
    let call: ViewFn = std::mem::transmute(original);
    call(this, setup);
    if let Some((eye_addr, eye)) = saved_eye {
        // Restore model/pawn eye angles immediately after view setup.
        memory::write(eye_addr, [eye.pitch, eye.yaw, eye.roll]);
    }
    let Some(guard) = mutation::acquire() else {
        restore_thirdperson();
        return;
    };
    if !memory::is_plausible_ptr(setup) {
        restore_thirdperson();
        return;
    }
    let state = yandere_core::state();
    let Some(settings) = state.try_settings() else {
        restore_thirdperson();
        return;
    };
    let cfg = settings.visual.viewmodel.clone();
    drop(settings);
    let real_angles = input_view;
    if cfg.no_visual_recoil {
        if let Some(angles) = real_angles {
            guard.write(
                setup + VIEW_SETUP_VIEW_ANGLE,
                [angles.pitch, angles.yaw, angles.roll],
            );
        }
    } else if preserve_camera && !cfg.thirdperson {
        // Solas `CameraHold::AfterViewSetup`: if `setup->angles` was interpolated from
        // command/model angles, shift it back to mouse view while preserving recoil punch.
        if let (Some(view), Some((_, eye)), Some(raw)) = (
            real_angles,
            saved_eye,
            memory::read::<[f32; 3]>(setup + VIEW_SETUP_VIEW_ANGLE),
        ) {
            if raw.iter().all(|v| v.is_finite()) {
                let cam = QAngle::new(raw[0], raw[1], raw[2]);
                if angle_distance(cam, eye) + 0.5 < angle_distance(cam, view) {
                    let pitch = (cam.pitch + (view.pitch - eye.pitch)).clamp(-89.0, 89.0);
                    let yaw = normalize_deg(cam.yaw + normalize_deg(view.yaw - eye.yaw));
                    guard.write(setup + VIEW_SETUP_VIEW_ANGLE, [pitch, yaw, raw[2]]);
                }
            }
        }
    }
    if let Some(pawn) = Pawn::local().filter(|p| p.alive() && p.team().is_some_and(|t| t >= 2)) {
        if cfg.fov_override && (!pawn.scoped() || cfg.scoped_fov_override) {
            let fov = if pawn.scoped() {
                cfg.scoped_fov
            } else {
                cfg.fov_value
            };
            if fov.is_finite() {
                guard.write(setup + VIEW_SETUP_WORLD_FOV, fov.clamp(10.0, 150.0));
            }
        }
        let mut thirdperson_applied = false;
        if cfg.thirdperson {
            if let (Some(view), Some(eye)) = (real_angles, UserCmd::local_eye_position()) {
                if cfg.tp_dist.is_finite() {
                    let dist = cfg.tp_dist.clamp(35.0, 200.0);
                    let (sp, cp) = view.pitch.to_radians().sin_cos();
                    let (sy, cy) = view.yaw.to_radians().sin_cos();
                    let delta = Vec3::new(cp * cy, cp * sy, -sp).scale(-dist);
                    let mut fraction = 1.0f32;
                    if trace::available() {
                        if let Some(hit) =
                            trace::trace_checked(eye, delta, pawn.address, trace::MASK_SOLID)
                        {
                            if hit.fraction < 1.0 {
                                let radius = if cfg.tp_hull.is_finite() {
                                    cfg.tp_hull.clamp(0.0, 24.0)
                                } else {
                                    0.0
                                };
                                fraction =
                                    (hit.fraction - (CAMERA_MARGIN + radius) / dist).max(0.0);
                            }
                        }
                    }
                    if guard.write(setup + VIEW_SETUP_ORIGIN, eye.add(delta.scale(fraction))) {
                        if let Some(input) = modules::csgo_input() {
                            let mut saved = THIRD_PERSON.lock();
                            if saved.is_none() {
                                if let (Some(flag), Some(orbit)) = (
                                    memory::read_unchecked::<u8>(input + CSGO_INPUT_IN_THIRDPERSON),
                                    memory::read_unchecked::<[f32; 3]>(
                                        input + CSGO_INPUT_CAMERA_OFFSET,
                                    ),
                                ) {
                                    *saved = Some(ThirdPersonSaved { input, flag, orbit });
                                }
                            }
                            if saved.as_ref().is_some_and(|v| v.input == input) {
                                if guard.write(
                                    input + CSGO_INPUT_CAMERA_OFFSET,
                                    [view.pitch, view.yaw, dist],
                                ) {
                                    thirdperson_applied =
                                        guard.write(input + CSGO_INPUT_IN_THIRDPERSON, 1u8);
                                }
                            }
                        }
                    }
                }
            }
        }
        if !thirdperson_applied {
            restore_thirdperson();
        }
    } else {
        restore_thirdperson();
    }
    if cfg.aspect_enabled && cfg.aspect_value.is_finite() {
        if let (Some(fov), Some(flags)) = (
            memory::read_unchecked::<f32>(setup + VIEW_SETUP_WORLD_FOV),
            memory::read_unchecked::<u8>(setup + VIEW_SETUP_FLAGS),
        ) {
            let aspect = cfg.aspect_value.clamp(1.0, 2.5);
            let scaled = 2.0
                * ((fov.to_radians() * 0.5).tan() * aspect * 0.75)
                    .atan()
                    .to_degrees();
            if scaled.is_finite() {
                guard.write(setup + VIEW_SETUP_WORLD_FOV, scaled);
                guard.write(setup + VIEW_SETUP_ASPECT_RATIO, aspect);
                guard.write(setup + VIEW_SETUP_FLAGS, flags | VIEW_FLAG_EXPLICIT_ASPECT);
            }
        }
    } else if let Some(flags) = memory::read_unchecked::<u8>(setup + VIEW_SETUP_FLAGS) {
        guard.write(setup + VIEW_SETUP_FLAGS, flags & !VIEW_FLAG_EXPLICIT_ASPECT);
    }
}

pub fn on_frame(state: &GameState) {
    if let Some(settings) = state.try_settings() {
        PRESERVE_REQUESTED.store(
            settings.combat.antiaim.enabled
                || (settings.combat.ragebot.enabled && settings.combat.ragebot.silent)
                || settings.misc.movement.pixel_surf,
            Ordering::Release,
        );
    }
    let now = Instant::now();
    let mut last = LAST_CVARS.lock();
    if last.is_some_and(|t| now.saturating_duration_since(t) < CVAR_REFRESH) {
        return;
    }
    *last = Some(now);
    let settings = state.settings();
    let cfg = &settings.visual.viewmodel;
    let active = cfg.adjust && mutation::is_allowed() && state.snapshot().valid;
    for (index, (key, name)) in [
        ("camera_vm_x", "viewmodel_offset_x"),
        ("camera_vm_y", "viewmodel_offset_y"),
        ("camera_vm_z", "viewmodel_offset_z"),
        ("camera_vm_fov", "viewmodel_fov"),
    ]
    .into_iter()
    .enumerate()
    {
        if active && cfg.offset[index].is_finite() {
            let value = if index == 3 {
                cfg.offset[index].clamp(54.0, 90.0)
            } else {
                cfg.offset[index].clamp(-10.0, 10.0)
            };
            super::cvar::apply(key, name, value as f64);
        } else {
            super::cvar::restore(key);
        }
    }
}

pub fn shutdown() {
    super::surface_crosshair::shutdown_scope();
    VIEW_ISOLATED.store(false, Ordering::Release);
    for hook in HOOKS.lock().drain(..) {
        unsafe {
            hook.restore();
        }
    }
    restore_thirdperson();
    for key in ["camera_vm_x", "camera_vm_y", "camera_vm_z", "camera_vm_fov"] {
        super::cvar::restore(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES;
    const ACTIVE_TEST_VIEW: usize = 0x430;
    unsafe extern "system" fn set_frame(input: usize, _: i32, angles: *const QAngle) {
        memory::write(
            input + ACTIVE_TEST_VIEW,
            [(*angles).pitch, (*angles).yaw, (*angles).roll],
        );
    }
    #[test]
    fn resync_restores_persistent_and_selected_frame_without_touching_command_pose() {
        let mut input = [0u64; 256];
        let address = input.as_mut_ptr() as usize;
        let real = QAngle::new(-12.0, 42.0, 0.0);
        let command_pose = [89.0f32, -138.0, 0.0];
        unsafe {
            memory::write(address + CSGO_INPUT_LIVE_VIEW_ANGLES, command_pose);
            memory::write(address + ACTIVE_TEST_VIEW, command_pose);
            // Separate command storage must retain the AA pose.
            memory::write(address + 0x100, command_pose);
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    mutation::set_allowed(false);
                }
            }
            mutation::set_allowed(true);
            let _reset = Reset;
            let guard = mutation::acquire().unwrap();
            restore_mouse_view(&guard, address, 0, real, set_frame);
            for offset in [CSGO_INPUT_LIVE_VIEW_ANGLES, ACTIVE_TEST_VIEW] {
                assert_eq!(
                    memory::read::<[f32; 3]>(address + offset),
                    Some([-12.0, 42.0, 0.0])
                );
            }
            assert_eq!(
                memory::read::<[f32; 3]>(address + 0x100),
                Some(command_pose)
            );
        }
    }
}
