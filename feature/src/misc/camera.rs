// Config: build 14202 camera slots verified against the local PE (2026-12-18).
// Offsets are aliases; settings remain off by default. No worker or tick loop.
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use yandere_config::offsets::{
    CSGO_INPUT_CAMERA_OFFSET, CSGO_INPUT_IN_THIRDPERSON, CSGO_INPUT_LIVE_VIEW_ANGLES,
    VIEW_FLAG_EXPLICIT_ASPECT, VIEW_SETUP_ASPECT_RATIO, VIEW_SETUP_FLAGS, VIEW_SETUP_ORIGIN,
    VIEW_SETUP_VIEW_ANGLE, VIEW_SETUP_WORLD_FOV,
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
const VIEW_SLOT_RVA: usize = 0x1C9F638;
const VIEW_TARGET_RVA: usize = 0xB97530;
const ANGLE_SYNC_SLOT_RVA: usize = 0x1C9D500;
const ANGLE_SYNC_TARGET_RVA: usize = 0xCE6C40;
const SET_VIEW_ANGLES_RVA: usize = 0xB7B9C0;
const GET_VIEW_ANGLES_RVA: usize = 0xB6BA70;
const CVAR_REFRESH: Duration = Duration::from_millis(250);
const CAMERA_MARGIN: f32 = 2.0;
const CAMERA_MAX_GAP_SECONDS: f32 = 0.25;
const CAMERA_COLLISION_RECOVER_SECONDS: f32 = 0.08;
type ViewFn = unsafe extern "system" fn(usize, usize);
type SyncAnglesFn = unsafe extern "system" fn(usize, i32);
type GetAnglesFn = unsafe extern "system" fn(usize, i32) -> usize;
static VIEW_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static ANGLE_SYNC_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static HOOKS: Mutex<Vec<VTableHook>> = Mutex::new(Vec::new());
static VIEW_ISOLATED: AtomicBool = AtomicBool::new(false);
static PRESERVE_REQUESTED: AtomicBool = AtomicBool::new(false);
#[derive(Default)]
struct MouseViewSnapshot {
    input: usize,
    view: Option<QAngle>,
}
impl MouseViewSnapshot {
    fn for_input(&self, input: usize) -> Option<QAngle> {
        (self.input == input).then_some(self.view).flatten()
    }
    fn capture(&mut self, input: usize, view: QAngle) {
        self.input = input;
        self.view = Some(view);
    }
}
static MOUSE_VIEW: Mutex<MouseViewSnapshot> = Mutex::new(MouseViewSnapshot {
    input: 0,
    view: None,
});
static VIEW_CAPTURES: AtomicU64 = AtomicU64::new(0);
static VIEW_RESTORES: AtomicU64 = AtomicU64::new(0);
static VIEW_RESTORE_FAILURES: AtomicU64 = AtomicU64::new(0);
#[derive(Clone, Copy, Debug)]
struct ModelView {
    pawn: usize,
    eye: Option<QAngle>,
    scene_rotation: Option<QAngle>,
    thirdperson: bool,
}
static MODEL_VIEW: Mutex<Option<ModelView>> = Mutex::new(None);

pub fn diagnostics() -> String {
    let view = MOUSE_VIEW.try_lock().and_then(|snapshot| snapshot.view);
    let model = MODEL_VIEW
        .try_lock()
        .and_then(|snapshot| *snapshot)
        .map(|model| {
            format!(
                "pawn=0x{:x} eye={:?} scene={:?} thirdperson={}",
                model.pawn, model.eye, model.scene_rotation, model.thirdperson
            )
        });
    format!(
        "mouse captures={} restores={} restore_fail={} view={:?} model={:?} | {}",
        VIEW_CAPTURES.swap(0, Ordering::Relaxed),
        VIEW_RESTORES.swap(0, Ordering::Relaxed),
        VIEW_RESTORE_FAILURES.swap(0, Ordering::Relaxed),
        view,
        model,
        super::surface_crosshair::diagnostics(),
    )
}
pub fn request_silent_view() {
    PRESERVE_REQUESTED.store(true, Ordering::Release);
}
/// Clears a silent-view request on a tick that short-circuits before
/// `begin_command`; otherwise the previous tick's preservation flag would leak.
pub(crate) fn cancel_silent_view() {
    PRESERVE_REQUESTED.store(false, Ordering::Release);
}
/// Called once the native command builder has supplied the unmodified view.
/// Preservation is requested by an actual producer, never by an enabled toggle.
pub fn begin_command(cmd: UserCmd) {
    PRESERVE_REQUESTED.store(false, Ordering::Release);
    if let (Some(input), Some(view)) = (
        modules::csgo_input(),
        native_mouse_view()
            .map(|(_, view)| view)
            .or_else(|| cmd.view_angles()),
    ) {
        MOUSE_VIEW.lock().capture(input, view);
        VIEW_CAPTURES.fetch_add(1, Ordering::Relaxed);
    }
}
pub fn silent_view_available() -> bool {
    VIEW_ISOLATED.load(Ordering::Acquire)
}
#[cfg(test)]
pub(crate) fn silent_view_requested() -> bool {
    PRESERVE_REQUESTED.load(Ordering::Acquire)
}
struct ThirdPersonSaved {
    input: usize,
    flag: u8,
    orbit: [f32; 3],
}
static THIRD_PERSON: Mutex<Option<ThirdPersonSaved>> = Mutex::new(None);
static LAST_CVARS: Mutex<Option<Instant>> = Mutex::new(None);
static VIEW_CONFIG: Mutex<Option<yandere_config::settings::ViewmodelSettings>> = Mutex::new(None);

fn camera_config(state: &GameState) -> Option<yandere_config::settings::ViewmodelSettings> {
    let current = state
        .try_settings()
        .map(|settings| settings.visual.viewmodel.clone());
    let mut cached = VIEW_CONFIG.lock();
    if let Some(current) = current {
        *cached = Some(current);
    }
    cached.clone()
}

#[derive(Default)]
struct VisualCamera {
    pawn: usize,
    thirdperson: bool,
    at: Option<Instant>,
    angles: QAngle,
}
static VISUAL_CAMERA: Mutex<VisualCamera> = Mutex::new(VisualCamera {
    pawn: 0,
    thirdperson: false,
    at: None,
    angles: QAngle {
        pitch: 0.0,
        yaw: 0.0,
        roll: 0.0,
    },
});
static CAMERA_DISTANCE: Mutex<Option<(usize, f32, Instant)>> = Mutex::new(None);

fn ease_angles(previous: QAngle, target: QAngle, dt: f32, response: f32) -> QAngle {
    let blend = 1.0 - (-dt / response.clamp(0.01, 0.25)).exp();
    QAngle::new(
        previous.pitch + (target.pitch - previous.pitch) * blend,
        normalize_deg(previous.yaw + normalize_deg(target.yaw - previous.yaw) * blend),
        0.0,
    )
}

fn visual_camera_view(
    pawn: usize,
    target: QAngle,
    cfg: &yandere_config::settings::ViewmodelSettings,
) -> QAngle {
    let now = Instant::now();
    let mut previous = VISUAL_CAMERA.lock();
    let dt = previous
        .at
        .map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
    let smooth = cfg.camera_smoothing
        && cfg.camera_smoothing_seconds.is_finite()
        && previous.pawn == pawn
        && pawn != 0
        && previous.thirdperson == cfg.thirdperson
        && dt > 0.0
        && dt < CAMERA_MAX_GAP_SECONDS;
    let angles = if smooth {
        ease_angles(previous.angles, target, dt, cfg.camera_smoothing_seconds)
    } else {
        target
    };
    *previous = VisualCamera {
        pawn,
        thirdperson: cfg.thirdperson,
        at: Some(now),
        angles,
    };
    angles
}

fn recover_camera_distance(pawn: usize, target: f32) -> f32 {
    let now = Instant::now();
    let mut previous = CAMERA_DISTANCE.lock();
    let distance = match *previous {
        Some((owner, distance, at)) if owner == pawn && target > distance => {
            let dt = now.saturating_duration_since(at).as_secs_f32();
            if dt < CAMERA_MAX_GAP_SECONDS {
                distance
                    + (target - distance) * (1.0 - (-dt / CAMERA_COLLISION_RECOVER_SECONDS).exp())
            } else {
                target
            }
        }
        _ => target,
    };
    *previous = Some((pawn, distance, now));
    distance
}

pub fn real_view() -> Option<(usize, QAngle)> {
    let input = modules::csgo_input()?;
    if PRESERVE_REQUESTED.load(Ordering::Acquire) {
        if let Some(view) = MOUSE_VIEW.lock().for_input(input) {
            return Some((
                input + yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES,
                view,
            ));
        }
    }
    native_mouse_view()
}

/// Writes validated local view angles directly into `CCSGOInput::m_vecViewAngles`
/// (and syncs the cached mouse view) for smooth 64Hz direct legit aim.
pub fn write_real_view(angles: QAngle) -> bool {
    if !yandere_core::mutation::is_allowed() || modules::build_supported() != Some(true) {
        return false;
    }
    if ![angles.pitch, angles.yaw, angles.roll]
        .iter()
        .all(|v| v.is_finite())
    {
        return false;
    }
    let Some(input) = modules::csgo_input() else {
        return false;
    };
    let clamped = QAngle::new(angles.pitch.clamp(-89.0, 89.0), angles.yaw, 0.0).normalized();
    let Some(address) = input.checked_add(yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES)
    else {
        return false;
    };
    let ok = unsafe { memory::write(address, [clamped.pitch, clamped.yaw, 0.0f32]) };
    if ok {
        MOUSE_VIEW.lock().capture(input, clamped);
    }
    ok
}

/// Capture mouse input independently of the feature-modified command frame.
pub fn capture_input_view() {
    if modules::build_supported() != Some(true) {
        return;
    }
    if let (Some(input), Some((_, view))) = (
        modules::csgo_input(),
        modules::csgo_input().and_then(mouse_store_at),
    ) {
        MOUSE_VIEW.lock().capture(input, view);
        VIEW_CAPTURES.fetch_add(1, Ordering::Relaxed);
    }
}

fn native_mouse_view() -> Option<(usize, QAngle)> {
    if modules::build_supported() != Some(true) {
        return None;
    }
    let input = modules::csgo_input()?;
    let base = modules::module_base("client.dll")?;
    let get: GetAnglesFn = unsafe { std::mem::transmute(base + GET_VIEW_ANGLES_RVA) };
    mouse_store_at(input).or_else(|| selected_mouse_view(input, get))
}

fn selected_mouse_view(input: usize, get: GetAnglesFn) -> Option<(usize, QAngle)> {
    let address = unsafe { get(input, 0) };
    let raw = unsafe { memory::read::<[f32; 3]>(address)? };
    raw.iter()
        .all(|v| v.is_finite())
        .then_some((address, QAngle::new(raw[0], raw[1], raw[2])))
}

fn mouse_store_at(input: usize) -> Option<(usize, QAngle)> {
    // Build 14202 getter 0xB6BA70 selects B58[(B50-1)*0x440]+0x430
    // when a frame exists, and only otherwise falls back to this store.
    let address = input.checked_add(yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES)?;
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
        // Never feed a feature-modified active frame back as new mouse input.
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
            let get: GetAnglesFn = std::mem::transmute(base + GET_VIEW_ANGLES_RVA);
            if let Some(guard) = mutation::acquire() {
                if restore_mouse_view(&guard, input, slot, angles, get) {
                    MOUSE_VIEW.lock().capture(input, angles);
                    VIEW_RESTORES.fetch_add(1, Ordering::Relaxed);
                } else {
                    VIEW_RESTORE_FAILURES.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

unsafe fn restore_mouse_view(
    guard: &mutation::MutationGuard,
    input: usize,
    slot: i32,
    angles: QAngle,
    get: GetAnglesFn,
) -> bool {
    if !guard.write(
        input + CSGO_INPUT_LIVE_VIEW_ANGLES,
        [angles.pitch, angles.yaw, angles.roll],
    ) {
        return false;
    }
    let frame = get(input, slot);
    if memory::is_plausible_ptr(frame) {
        return guard.write(frame, [angles.pitch, angles.yaw, angles.roll]);
    }
    false
}

fn restore_thirdperson() {
    *CAMERA_DISTANCE.lock() = None;
    if let Some(saved) = THIRD_PERSON.lock().take() {
        // A saved override must be restored even after the runtime gate closes.
        unsafe {
            memory::write(saved.input + CSGO_INPUT_IN_THIRDPERSON, saved.flag);
            memory::write(saved.input + CSGO_INPUT_CAMERA_OFFSET, saved.orbit);
        }
    }
}

fn normalize_deg(angle: f32) -> f32 {
    let mut angle = angle % 360.0;
    if angle > 180.0 {
        angle -= 360.0;
    }
    if angle < -180.0 {
        angle += 360.0;
    }
    angle
}

fn angle_distance(a: QAngle, b: QAngle) -> f32 {
    let dp = a.pitch - b.pitch;
    let dy = normalize_deg(a.yaw - b.yaw);
    dp.hypot(dy)
}

// Camera orientation never depends on the AA/model orientation or which side
// of an interpolation midpoint the engine happened to render this frame.
fn isolated_camera_angles(view: QAngle, punch: QAngle) -> QAngle {
    QAngle::new(
        (view.pitch + punch.pitch).clamp(-89.0, 89.0),
        normalize_deg(view.yaw + punch.yaw),
        view.roll + punch.roll,
    )
}

fn native_view_punch() -> Option<QAngle> {
    // Use the camera services' view-punch angle directly. Model eye angles and
    // interpolated view-setup angles are not a source of camera orientation.
    let pawn = unsafe { Pawn::local() }.filter(|pawn| pawn.alive())?;
    let services_off = crate::combat::weapon::field("C_BasePlayerPawn", "m_pCameraServices")?;
    let punch_off =
        crate::combat::weapon::field("CPlayer_CameraServices", "m_vecCsViewPunchAngle")?;
    let raw = unsafe {
        let services = memory::read_ptr(pawn.address + services_off)?;
        memory::read::<[f32; 3]>(services + punch_off)?
    };
    raw.iter()
        .all(|v| v.is_finite())
        .then_some(QAngle::new(raw[0], raw[1], raw[2]))
}

unsafe extern "system" fn override_view(this: usize, setup: usize) {
    let original = VIEW_ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return;
    }
    // Use the active mouse frame consistently with AA and the surface crosshair.
    let input_view = real_view().map(|(_, angles)| angles);
    let preserve_camera = mutation::is_allowed() && PRESERVE_REQUESTED.load(Ordering::Acquire);
    // The menu holds the settings write lock while sliders/input update.
    // Contention is not a request to reset the camera to first-person.
    let cfg = camera_config(&yandere_core::state());
    let thirdperson_requested = cfg.as_ref().is_some_and(|cfg| cfg.thirdperson);
    // Observe actual model state before camera isolation touches any eye angles.
    // This is diagnostic only: never substitute a cosmetic pose for server state.
    if preserve_camera || thirdperson_requested {
        let read_angle = |address| {
            memory::read::<[f32; 3]>(address)
                .filter(|v| v.iter().all(|x| x.is_finite()))
                .map(|v| QAngle::new(v[0], v[1], v[2]))
        };
        let model = Pawn::local().map(|pawn| {
            let eye = crate::combat::weapon::field("C_CSPlayerPawn", "m_angEyeAngles")
                .and_then(|offset| read_angle(pawn.address + offset));
            let scene_rotation = memory::read_ptr(
                pawn.address + yandere_config::offsets::PAWN_SCENE_NODE,
            )
            .and_then(|node| {
                crate::combat::weapon::field("CGameSceneNode", "m_angAbsRotation")
                    .and_then(|offset| read_angle(node + offset))
            });
            ModelView {
                pawn: pawn.address,
                eye,
                scene_rotation,
                thirdperson: thirdperson_requested,
            }
        });
        if let Some(mut snapshot) = MODEL_VIEW.try_lock() {
            *snapshot = model;
        }
    }
    // engine `CameraHold::BeforeViewSetup` (camera_hold.cpp:248-282):
    // In first-person, temporarily align `pawn->m_angEyeAngles` with the mouse view
    // so `OverrideView` renders the camera from mouse angles while the model keeps AA angles.
    let in_map = yandere_core::engine::is_in_map();
    let mut saved_eye: Option<(usize, QAngle)> = None;
    if in_map && preserve_camera && !thirdperson_requested {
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
    // Sample the reticle once per camera preparation, alongside this view.
    // Network updates run at a different cadence from camera rendering.
    super::surface_crosshair::on_client_frame(&yandere_core::state());
    if !in_map {
        restore_thirdperson();
        return;
    }
    let Some(guard) = mutation::acquire() else {
        restore_thirdperson();
        return;
    };
    if !memory::is_plausible_ptr(setup) {
        restore_thirdperson();
        return;
    }
    let Some(cfg) = cfg else {
        return;
    };
    let camera_pawn = Pawn::local().map_or(0, |pawn| pawn.address);
    let real_angles = input_view
        .or_else(|| {
            memory::read::<[f32; 3]>(setup + VIEW_SETUP_VIEW_ANGLE)
                .filter(|angles| angles.iter().all(|v| v.is_finite()))
                .map(|angles| QAngle::new(angles[0], angles[1], angles[2]))
        })
        .map(|angles| visual_camera_view(camera_pawn, angles, &cfg));
    if cfg.thirdperson || cfg.camera_smoothing || cfg.no_visual_recoil || preserve_camera {
        if let Some(view) = real_angles {
            let punch = if cfg.no_visual_recoil || cfg.thirdperson {
                QAngle::default()
            } else {
                native_view_punch().unwrap_or_default()
            };
            let angles = isolated_camera_angles(view, punch);
            guard.write(
                setup + VIEW_SETUP_VIEW_ANGLE,
                [angles.pitch, angles.yaw, angles.roll],
            );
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
                        let radius = if cfg.tp_hull.is_finite() {
                            cfg.tp_hull.clamp(0.0, 24.0)
                        } else {
                            6.0
                        };
                        let hit = if radius > 0.0 {
                            trace::hull_trace_checked(
                                eye,
                                delta,
                                Vec3::new(-radius, -radius, -radius),
                                Vec3::new(radius, radius, radius),
                                pawn.address,
                                trace::MASK_SOLID,
                            )
                        } else {
                            trace::trace_checked(eye, delta, pawn.address, trace::MASK_SOLID)
                        };
                        if let Some(hit) = hit {
                            if hit.fraction < 1.0 {
                                fraction = if hit.all_solid {
                                    0.0
                                } else {
                                    (hit.fraction - CAMERA_MARGIN / dist).max(0.0)
                                };
                            }
                        }
                    }
                    let distance = recover_camera_distance(pawn.address, dist * fraction);
                    if guard.write(
                        setup + VIEW_SETUP_ORIGIN,
                        eye.add(delta.scale(distance / dist)),
                    ) {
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
                                    [view.pitch, view.yaw, distance],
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
    if !state.snapshot().valid {
        *MOUSE_VIEW.lock() = MouseViewSnapshot::default();
        PRESERVE_REQUESTED.store(false, Ordering::Release);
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
    *MOUSE_VIEW.lock() = MouseViewSnapshot::default();
    *VIEW_CONFIG.lock() = None;
    *VISUAL_CAMERA.lock() = VisualCamera::default();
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

    #[test]
    fn visual_easing_uses_short_yaw_arc_and_is_frame_rate_independent() {
        let target = QAngle::new(30.0, -179.0, 0.0);
        let initial = QAngle::new(0.0, 179.0, 0.0);
        let step = ease_angles(initial, target, 0.01, 0.06);
        assert!(normalize_deg(step.yaw - initial.yaw) > 0.0);
        assert!(normalize_deg(step.yaw - initial.yaw) < 2.0);
        let simulate = |fps: u32| {
            let mut view = initial;
            for _ in 0..fps {
                view = ease_angles(view, target, 1.0 / fps as f32, 0.2);
            }
            view
        };
        assert!(angle_distance(simulate(60), simulate(240)) < 0.001);
    }

    #[test]
    fn menu_settings_contention_keeps_last_camera_configuration() {
        let state = GameState::new();
        state.settings_mut().visual.viewmodel.thirdperson = true;
        assert!(camera_config(&state).unwrap().thirdperson);
        let mut editing = state.settings_mut();
        editing.visual.viewmodel.tp_dist = 140.0;
        assert!(camera_config(&state).unwrap().thirdperson);
        drop(editing);
        assert_eq!(camera_config(&state).unwrap().tp_dist, 140.0);
        state.settings_mut().visual.viewmodel.thirdperson = false;
        assert!(!camera_config(&state).unwrap().thirdperson);
    }
    use yandere_config::offsets::CSGO_INPUT_LIVE_VIEW_ANGLES;
    const ACTIVE_TEST_VIEW: usize = 0x430;
    #[test]
    fn mouse_source_ignores_active_aa_frame_and_keeps_new_mouse_input() {
        let mut input = [0u64; 400];
        let mut frames = [0u64; 0x440 / 8];
        let address = input.as_mut_ptr() as usize;
        unsafe {
            memory::write(address + 0xB50, 1i32);
            memory::write(address + 0xB58, frames.as_mut_ptr() as usize);
            memory::write(frames.as_mut_ptr() as usize + 0x430, [89.0f32, -150.0, 0.0]);
            memory::write(address + CSGO_INPUT_LIVE_VIEW_ANGLES, [12.0f32, 30.0, 0.0]);
            let (_, first) = mouse_store_at(address).unwrap();
            assert_eq!((first.pitch, first.yaw), (12.0, 30.0));
            // A newer mouse update must win over both the cached pre-CM view
            // and the predicted command frame.
            memory::write(address + CSGO_INPUT_LIVE_VIEW_ANGLES, [13.0f32, 32.0, 0.0]);
            memory::write(frames.as_mut_ptr() as usize + 0x430, [-89.0f32, 152.0, 0.0]);
            let (_, latest) = mouse_store_at(address).unwrap();
            assert_eq!((latest.pitch, latest.yaw), (13.0, 32.0));
            memory::write(address + CSGO_INPUT_LIVE_VIEW_ANGLES, [f32::NAN, 0.0, 0.0]);
            assert!(mouse_store_at(address).is_none());
        }
    }
    #[test]
    fn command_pose_cannot_replace_captured_mouse_view_during_the_same_frame() {
        let mut snapshot = MouseViewSnapshot::default();
        let mouse = QAngle::new(12.0, 30.0, 0.0);
        snapshot.capture(0x1000, mouse);
        // Native command processing may now expose AA instead of mouse input.
        let command_pose = QAngle::new(89.0, -150.0, 0.0);
        for _ in 0..100 {
            let saved = snapshot.for_input(0x1000).unwrap();
            assert_eq!((saved.pitch, saved.yaw), (12.0, 30.0));
            assert_ne!(saved.yaw, command_pose.yaw);
        }
        assert!(snapshot.for_input(0x2000).is_none());
        snapshot.capture(0x1000, QAngle::new(12.0, 31.0, 0.0));
        assert_eq!(snapshot.for_input(0x1000).unwrap().yaw, 31.0);
    }

    #[test]
    fn isolated_camera_uses_mouse_and_native_punch_without_model_midpoint_switch() {
        let view = QAngle::new(10.0, 0.0, 0.0);
        for _ in 0..100 {
            let camera = isolated_camera_angles(view, QAngle::default());
            assert_eq!((camera.pitch, camera.yaw), (10.0, 0.0));
        }
        let camera =
            isolated_camera_angles(QAngle::new(10.0, 179.0, 0.0), QAngle::new(2.0, 3.0, 1.0));
        assert_eq!((camera.pitch, camera.yaw, camera.roll), (12.0, -178.0, 1.0));
    }
    unsafe extern "system" fn get_frame(input: usize, _: i32) -> usize {
        input + ACTIVE_TEST_VIEW
    }
    unsafe extern "system" fn get_fallback(input: usize, _: i32) -> usize {
        input + CSGO_INPUT_LIVE_VIEW_ANGLES
    }
    #[test]
    fn resync_restores_mouse_and_selected_frame_without_touching_command_pose() {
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
            restore_mouse_view(&guard, address, 0, real, get_frame);
            assert_eq!(
                memory::read::<[f32; 3]>(address + ACTIVE_TEST_VIEW),
                Some([-12.0, 42.0, 0.0])
            );
            assert_eq!(
                memory::read::<[f32; 3]>(address + CSGO_INPUT_LIVE_VIEW_ANGLES),
                Some([-12.0, 42.0, 0.0])
            );
            let (_, selected) = selected_mouse_view(address, get_frame).unwrap();
            assert_eq!((selected.pitch, selected.yaw), (real.pitch, real.yaw));
            assert_eq!(
                memory::read::<[f32; 3]>(address + 0x100),
                Some(command_pose)
            );
            // With no active frame, the same contract selects the fallback.
            memory::write(address + ACTIVE_TEST_VIEW, command_pose);
            assert!(restore_mouse_view(&guard, address, 0, real, get_fallback));
            assert_eq!(
                memory::read::<[f32; 3]>(address + CSGO_INPUT_LIVE_VIEW_ANGLES),
                Some([-12.0, 42.0, 0.0])
            );
            assert_eq!(
                memory::read::<[f32; 3]>(address + ACTIVE_TEST_VIEW),
                Some(command_pose)
            );
        }
    }
}
