// Native CS2 Panorama MapItemPreviewPanel driver for weapons, knives, gloves, and all finishes.
// Uses InventoryAPI.GetFauxItemIDFromDefAndPaintIndex — zero external .bin files required.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use yandere_core::panorama::{PanelMode, Panorama};

const UPDATE_INTERVAL: Duration = Duration::from_millis(120);
const CAPTURE_GRACE_FRAMES: u64 = 30;
static CAPTURE_FRAME: AtomicU64 = AtomicU64::new(0);
static CAPTURE_LAST_OK: AtomicU64 = AtomicU64::new(0);

const SCRIPT: &str = r#"
(function (a) {
    var root = $.GetContextPanel();
    while (root.GetParent()) root = root.GetParent();
    var data = root.Data();
    var key = 'YandereItemPreview';
    var state = data[key];
    if (!a.active) {
        if (state) state.dispose();
        return;
    }
    if (!state) {
        var host = $.CreatePanel('Panel', root, key + 'Host', { hittest: true, hittestchildren: true });
        host.style.backgroundColor = '#120c14';
        host.style.zIndex = 10000;
        var panel = $.CreatePanel('MapItemPreviewPanel', host, key + 'Model', {
            'require-composition-layer': 'true',
            'composition-layer-texture-name': 'yandere_preview_layer',
            'transparent-background': 'false',
            'disable-depth-of-field': 'true',
            'hide_while_waiting_for_composite_materials': 'true',
            'pin-fov': 'vertical',
            player: 'true',
            map: 'ui/acknowledge_item',
            camera: 'cam_default',
            initial_entity: 'item',
            mouse_rotate: 'true',
            panzoom_enabled: 'true'
        });
        panel.style.width = '100%';
        panel.style.height = '100%';
        panel.hittest = true;
        var marker = $.CreatePanel('Panel', host, key + 'Marker', { hittest: false });
        marker.style.position = '0px 0px 0px';
        marker.style.horizontalAlign = 'left';
        marker.style.verticalAlign = 'top';
        marker.style.backgroundColor = '#ff00ff';
        marker.style.opacity = '1.0';
        marker.style.zIndex = 10003;
        state = { host: host, panel: panel, marker: marker, lastKey: '', heartbeat: Date.now(), dead: false };
        state.dispose = function () {
            if (state.dead) return;
            state.dead = true;
            try { if (state.host && state.host.IsValid()) state.host.DeleteAsync(0); } catch (e) {}
            if (data[key] === state) delete data[key];
        };
        var expire = function () {
            if (state.dead) return;
            if (Date.now() - state.heartbeat > 1000) { state.dispose(); return; }
            $.Schedule(0.25, expire);
        };
        $.Schedule(0.25, expire);
        data[key] = state;
    }
    state.heartbeat = Date.now();
    if (!state.host.IsValid() || !state.panel.IsValid()) {
        state.dispose();
        return;
    }
    var sx = root.actuallayoutwidth / a.sw, sy = root.actuallayoutheight / a.sh;
    if (!isFinite(sx) || sx <= 0) sx = 1;
    if (!isFinite(sy) || sy <= 0) sy = 1;
    state.host.style.x = (a.x * sx) + 'px';
    state.host.style.y = (a.y * sy) + 'px';
    state.host.style.width = (a.w * sx) + 'px';
    state.host.style.height = (a.h * sy) + 'px';
    state.host.style.visibility = 'visible';
    state.marker.style.width = (a.m * sx) + 'px';
    state.marker.style.height = (a.m * sy) + 'px';
    var itemKey = a.def + ':' + a.paint;
    if (state.lastKey !== itemKey) {
        state.lastKey = itemKey;
        try {
            var faux = InventoryAPI.GetFauxItemIDFromDefAndPaintIndex(a.def, a.paint);
            if (faux) {
                state.panel.SetActiveItem(0);
                if (state.panel.SetItemItemId(faux, '') === false) {
                    $.Msg('[yandere] item preview: SetItemItemId failed for ' + itemKey);
                }
                if (typeof state.panel.SetReadyForDisplay === 'function') {
                    state.panel.SetReadyForDisplay(true);
                }
            }
            if (typeof state.panel.TransitionToCamera === 'function') {
                state.panel.TransitionToCamera('cam_default', 0);
            }
        } catch (e) { $.Msg('[yandere] item preview: ' + e); }
    }
})
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRequest {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub screen_w: f32,
    pub screen_h: f32,
    pub def_index: i16,
    pub paint_kit: u32,
    pub seed: i32,
    pub wear: f32,
}

struct State {
    panorama: Option<Panorama>,
    last_mode: Option<PanelMode>,
    last_try: Option<Instant>,
    request: Option<ItemRequest>,
    last_sent: Option<ItemRequest>,
    last_push: Option<Instant>,
    active_on_panorama: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    panorama: None,
    last_mode: None,
    last_try: None,
    request: None,
    last_sent: None,
    last_push: None,
    active_on_panorama: false,
});

pub fn report_capture(ok: bool) {
    let frame = CAPTURE_FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    if ok {
        CAPTURE_LAST_OK.store(frame, Ordering::Relaxed);
    }
}

pub fn available() -> bool {
    let active = STATE
        .lock()
        .ok()
        .is_some_and(|s| s.request.is_some() && s.active_on_panorama);
    if !active {
        return false;
    }
    let last_ok = CAPTURE_LAST_OK.load(Ordering::Relaxed);
    last_ok > 0
        && CAPTURE_FRAME
            .load(Ordering::Relaxed)
            .saturating_sub(last_ok)
            <= CAPTURE_GRACE_FRAMES
}

pub fn set_request(req: ItemRequest) {
    if let Ok(mut s) = STATE.lock() {
        s.request = Some(req);
    }
}

pub fn clear_request() {
    if let Ok(mut s) = STATE.lock() {
        s.request = None;
    }
}

pub fn last_rect() -> Option<(f32, f32, f32, f32)> {
    STATE
        .lock()
        .ok()
        .and_then(|s| s.request.map(|r| (r.x, r.y, r.w, r.h)))
}

pub fn wants_menu_tick() -> bool {
    STATE
        .lock()
        .ok()
        .is_some_and(|s| s.request.is_some() || s.active_on_panorama)
}

pub fn tick() {
    let Ok(mut s) = STATE.lock() else {
        return;
    };
    let now = Instant::now();
    let preferred = if yandere_core::state().snapshot().valid {
        PanelMode::Hud
    } else {
        PanelMode::MainMenu
    };
    if s.panorama.is_none()
        && s.last_try
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1))
    {
        s.last_try = Some(now);
        if let Ok(p) = Panorama::attach(preferred) {
            s.panorama = Some(p);
        }
    }
    if let Some(p) = s.panorama.as_mut() {
        p.set_preferred(preferred);
    }
    let payload = match s.request {
        Some(req) => {
            let changed = s.last_sent != Some(req);
            let due = s
                .last_push
                .is_none_or(|t| now.saturating_duration_since(t) >= UPDATE_INTERVAL);
            if !changed && !due {
                return;
            }
            s.last_sent = Some(req);
            s.last_push = Some(now);
            s.active_on_panorama = true;
            format!(
                "{SCRIPT}({{active:true,x:{:.1},y:{:.1},w:{:.1},h:{:.1},sw:{:.1},sh:{:.1},m:{},def:{},paint:{},seed:{},wear:{:.4}}});",
                req.x,
                req.y,
                req.w,
                req.h,
                req.screen_w.max(1.0),
                req.screen_h.max(1.0),
                crate::dx11::MARKER_PX,
                req.def_index,
                req.paint_kit,
                req.seed,
                req.wear.clamp(0.0, 1.0)
            )
        }
        None => {
            if !s.active_on_panorama {
                return;
            }
            s.active_on_panorama = false;
            s.last_sent = None;
            s.last_push = Some(now);
            format!("{SCRIPT}({{active:false}});")
        }
    };
    let live_mode = s
        .panorama
        .as_ref()
        .and_then(|p| p.live_root())
        .map(|(m, _)| m);
    let last_mode = s.last_mode;
    let Some(panorama) = s.panorama.as_mut() else {
        return;
    };
    if let Some(mode) = live_mode {
        if last_mode.is_some() && last_mode != Some(mode) {
            let dispose = format!("{SCRIPT}({{active:false}});");
            let _ = panorama.run_script(&dispose);
        }
    }
    if let Ok(res) = panorama.run_script(&payload) {
        s.last_mode = Some(res.mode);
    }
}
