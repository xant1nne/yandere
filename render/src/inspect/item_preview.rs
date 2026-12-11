// Native CS2 Panorama MapItemPreviewPanel driver for weapons, knives, gloves, and all finishes.
// Uses InventoryAPI.GetFauxItemIDFromDefAndPaintIndex — zero external .bin files required.
use std::sync::Mutex;
use std::time::{Duration, Instant};
use yandere_core::panorama::{PanelMode, Panorama};

const UPDATE_INTERVAL: Duration = Duration::from_millis(120);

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
        var host = $.CreatePanel('Panel', root, key + 'Host', { hittest: false, hittestchildren: false });
        host.style.backgroundColor = '#120c14';
        host.style.zIndex = 10000;
        var panel = $.CreatePanel('MapItemPreviewPanel', host, key + 'Model', {
            'require-composition-layer': 'true',
            'transparent-background': 'false',
            'disable-depth-of-field': 'true',
            'pin-fov': 'vertical',
            map: 'ui/acknowledge_item',
            camera: 'cam_default',
            mouse_rotate: 'true',
            panzoom_enabled: 'true'
        });
        panel.style.width = '100%';
        panel.style.height = '100%';
        state = { host: host, panel: panel, lastKey: '', dead: false };
        state.dispose = function () {
            state.dead = true;
            try { if (state.host && state.host.IsValid()) state.host.DeleteAsync(0); } catch (e) {}
            delete data[key];
        };
        data[key] = state;
    }
    if (!state.host.IsValid() || !state.panel.IsValid()) {
        delete data[key];
        return;
    }
    var sx = root.actualuiscale_x || 1.0;
    var sy = root.actualuiscale_y || 1.0;
    state.host.style.x = Math.round(a.x / sx) + 'px';
    state.host.style.y = Math.round(a.y / sy) + 'px';
    state.host.style.width = Math.round(a.w / sx) + 'px';
    state.host.style.height = Math.round(a.h / sy) + 'px';
    var itemKey = a.def + ':' + a.paint + ':' + a.seed + ':' + a.wear.toFixed(4);
    if (state.lastKey !== itemKey) {
        state.lastKey = itemKey;
        try {
            var faux = InventoryAPI.GetFauxItemIDFromDefAndPaintIndex(a.def, a.paint, a.seed, a.wear);
            if (faux) {
                state.panel.SetItemItemId(faux, '');
            }
        } catch (e) {}
    }
})
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemRequest {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub def_index: i16,
    pub paint_kit: u32,
    pub seed: i32,
    pub wear: f32,
}

struct State {
    request: Option<ItemRequest>,
    last_sent: Option<ItemRequest>,
    last_push: Option<Instant>,
    active_on_panorama: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    request: None,
    last_sent: None,
    last_push: None,
    active_on_panorama: false,
});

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
    let payload = {
        let Ok(mut s) = STATE.lock() else {
            return;
        };
        let now = Instant::now();
        match s.request {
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
                    "{SCRIPT}({{active:true,x:{:.1},y:{:.1},w:{:.1},h:{:.1},def:{},paint:{},seed:{},wear:{:.4}}});",
                    req.x,
                    req.y,
                    req.w,
                    req.h,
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
        }
    };
    let mode = if yandere_core::state().snapshot().valid {
        PanelMode::Hud
    } else {
        PanelMode::MainMenu
    };
    if let Ok(mut panorama) = Panorama::attach(mode) {
        let _ = panorama.run_script(&payload);
    }
}
