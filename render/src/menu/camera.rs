// Config: camera/projection on the left, weapon viewmodel/materials on the right.
// No game offsets; this panel edits typed settings only.
use crate::{
    ui::{Style, Ui, POPUP_W},
    DrawList,
};
use yandere_config::settings::{ChamsPreset, VisualSettings};
const GAP: f32 = 12.0;
const OFFSET_RANGE: [f32; 2] = [-10.0, 10.0];
const CAMERA_FOV: [f32; 2] = [60.0, 150.0];
const VIEWMODEL_FOV: [f32; 2] = [54.0, 90.0];

pub(super) fn chams_controls(
    ui: &mut Ui,
    dl: &mut DrawList,
    preset: &mut ChamsPreset,
    id: &str,
    s: &Style,
) {
    ui.checkbox(dl, &format!("Enable##{id}"), &mut preset.enabled, s);
    if !preset.enabled {
        return;
    }
    for (label, id_suffix, layer) in [
        ("Visible (Primary)", "Primary", &mut preset.primary),
        ("Behind walls (XQZ)", "Secondary", &mut preset.secondary),
        ("Overlay", "Overlay", &mut preset.overlay),
    ] {
        ui.checkbox(dl, &format!("{label}##{id}"), &mut layer.enabled, s);
        ui.popup(
            dl,
            &format!("##{id}_{id_suffix}"),
            POPUP_W,
            100.0,
            s,
            |ui, dl| {
                ui.combo(
                    dl,
                    &format!("Material##{id}_{id_suffix}"),
                    &mut layer.material,
                    &yandere_resources::CHAM_MATERIALS,
                    s,
                );
                ui.color_picker(dl, &format!("Color##{id}_{id_suffix}"), &mut layer.color, s);
            },
        );
    }
}

pub(super) fn draw(
    ui: &mut Ui,
    dl: &mut DrawList,
    visual: &mut VisualSettings,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: &Style,
) {
    let col = (w - GAP) * 0.5;
    let vm = &mut visual.viewmodel;
    ui.child(dl, x, y, col, h, true, s, |ui, dl| {
        ui.heading(dl, "Camera", s);
        ui.checkbox(dl, "Third person", &mut vm.thirdperson, s);
        if vm.thirdperson {
            ui.slider_f32(
                dl,
                "Distance##camera",
                &mut vm.tp_dist,
                35.0,
                200.0,
                0,
                "",
                s,
            );
            ui.slider_f32(dl, "Collision radius", &mut vm.tp_hull, 0.0, 20.0, 1, "", s);
        }
        ui.separator(dl, s);
        ui.heading(dl, "Projection", s);
        ui.checkbox(dl, "Override camera FOV", &mut vm.fov_override, s);
        if vm.fov_override {
            ui.slider_f32(
                dl,
                "Camera FOV",
                &mut vm.fov_value,
                CAMERA_FOV[0],
                CAMERA_FOV[1],
                0,
                "",
                s,
            );
            ui.checkbox(dl, "Override scoped FOV", &mut vm.scoped_fov_override, s);
            if vm.scoped_fov_override {
                ui.slider_f32(dl, "Scoped FOV", &mut vm.scoped_fov, 10.0, 90.0, 0, "", s);
            }
        }
        ui.checkbox(dl, "Custom aspect ratio", &mut vm.aspect_enabled, s);
        if vm.aspect_enabled {
            ui.slider_f32(dl, "Aspect ratio", &mut vm.aspect_value, 1.0, 2.5, 2, "", s);
        }
        ui.separator(dl, s);
        ui.heading(dl, "Local cosmetics", s);
        ui.checkbox(dl, "China hat", &mut vm.china_hat, s);
        if vm.china_hat {
            ui.checkbox(dl, "Rainbow##hat", &mut vm.china_hat_rainbow, s);
            if !vm.china_hat_rainbow {
                ui.color_picker(dl, "Hat color", &mut vm.china_hat_color, s);
            }
            ui.slider_f32(
                dl,
                "Hat radius",
                &mut vm.china_hat_radius,
                10.0,
                30.0,
                1,
                " u",
                s,
            );
        }
        ui.checkbox(dl, "Angel wings", &mut vm.angel_wings, s);
        if vm.angel_wings {
            ui.checkbox(dl, "Rainbow##wings", &mut vm.angel_wings_rainbow, s);
            if !vm.angel_wings_rainbow {
                ui.color_picker(dl, "Wings color", &mut vm.angel_wings_color, s);
            }
            ui.slider_f32(
                dl,
                "Wings scale",
                &mut vm.angel_wings_scale,
                0.6,
                1.8,
                2,
                "x",
                s,
            );
        }
    });
    let chams = &mut visual.chams;
    ui.child(dl, x + col + GAP, y, col, h, true, s, |ui, dl| {
        ui.heading(dl, "Weapon viewmodel", s);
        ui.checkbox(dl, "Adjust viewmodel", &mut vm.adjust, s);
        if vm.adjust {
            for (i, label) in ["Horizontal offset", "Forward offset", "Vertical offset"]
                .into_iter()
                .enumerate()
            {
                ui.slider_f32(
                    dl,
                    label,
                    &mut vm.offset[i],
                    OFFSET_RANGE[0],
                    OFFSET_RANGE[1],
                    1,
                    "",
                    s,
                );
            }
            ui.slider_f32(
                dl,
                "Viewmodel FOV",
                &mut vm.offset[3],
                VIEWMODEL_FOV[0],
                VIEWMODEL_FOV[1],
                0,
                "",
                s,
            );
        }
        ui.separator(dl, s);
        ui.heading(dl, "Weapon material", s);
        chams_controls(ui, dl, &mut chams.weapon, "viewmodel_weapon", s);
        ui.separator(dl, s);
        ui.heading(dl, "Arm material", s);
        chams_controls(ui, dl, &mut chams.arms, "viewmodel_arms", s);
    });
}
