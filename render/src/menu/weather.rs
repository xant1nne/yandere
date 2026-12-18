// Config: precipitation on the left, rain lighting/audio on the right.
// No game offsets; controls map directly to AmbienceSettings.
use crate::{
    ui::{Style, Ui},
    DrawList,
};
use yandere_config::settings::AmbienceSettings;
const GAP: f32 = 12.0;
const TYPES: [&str; 3] = ["Snow", "Rain", "Stars"];
const SNOW_STRENGTHS: [&str; 4] = ["Dusting", "Light", "Medium", "Ankle-deep"];
// (drift height, ground depth, drift mounds): from a thin dusting to knee/ankle snow.
const SNOW_PRESETS: [(f32, f32, f32); 4] = [
    (1.5, 0.35, 0.25),
    (4.0, 1.2, 0.45),
    (8.0, 2.4, 0.65),
    (13.0, 4.2, 0.85),
];

fn snow_strength(a: &AmbienceSettings) -> usize {
    let mut best = 0usize;
    let mut best_score = f32::MAX;
    for (index, &(depth, ground, drifts)) in SNOW_PRESETS.iter().enumerate() {
        let score = (a.deep_snow_depth - depth).abs() / 12.0
            + (a.deep_snow_ground - ground).abs() / 4.0
            + (a.deep_snow_drifts - drifts).abs() * 4.0;
        if score < best_score {
            best_score = score;
            best = index;
        }
    }
    best
}

pub(super) fn draw(
    ui: &mut Ui,
    dl: &mut DrawList,
    a: &mut AmbienceSettings,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: &Style,
) {
    let col = (w - GAP) * 0.5;
    ui.child(dl, x, y, col, h, true, s, |ui, dl| {
        ui.heading(dl, "Precipitation", s);
        ui.checkbox(dl, "Enable weather", &mut a.weather_on, s);
        ui.combo(dl, "Weather type", &mut a.weather, &TYPES, s);
        ui.color_picker(dl, "Particle color", &mut a.weather_color, s);
        ui.slider_f32(
            dl,
            "Density",
            &mut a.weather_density,
            0.0,
            10000.0,
            0,
            " /s",
            s,
        );
        ui.slider_f32(dl, "Fall speed", &mut a.weather_speed, 0.1, 4.0, 2, "x", s);
        ui.slider_f32(
            dl,
            "Wind direction / strength",
            &mut a.weather_wind,
            -2.0,
            2.0,
            2,
            "",
            s,
        );
        if a.weather == 1 {
            ui.separator(dl, s);
            ui.heading(dl, "Wet surfaces", s);
            ui.checkbox(dl, "Enable wet surfaces", &mut a.wet_world, s);
            if a.wet_world {
                ui.slider_f32(dl, "Wetness", &mut a.wet_world_density, 0.0, 4.0, 2, "", s);
                ui.slider_f32(
                    dl,
                    "Ripple speed",
                    &mut a.wet_world_speed,
                    0.0,
                    4.0,
                    2,
                    "",
                    s,
                );
            }
        }
    });
    ui.child(dl, x + col + GAP, y, col, h, true, s, |ui, dl| {
        ui.heading(dl, "3D Ground Snow", s);
        ui.checkbox(dl, "Enable 3D ground snow", &mut a.deep_snow, s);
        if a.deep_snow {
            ui.text(dl, &crate::deep_snow::diag_summary(), s.text_dim, 0.80);
            let mut strength = snow_strength(a);
            if ui.combo(dl, "Snow strength", &mut strength, &SNOW_STRENGTHS, s) {
                let (depth, ground, drifts) = SNOW_PRESETS[strength.min(SNOW_PRESETS.len() - 1)];
                a.deep_snow_depth = depth;
                a.deep_snow_ground = ground;
                a.deep_snow_drifts = drifts;
            }
            ui.color_picker(dl, "Snow tint", &mut a.deep_snow_color, s);
            ui.slider_f32(
                dl,
                "Drift height",
                &mut a.deep_snow_depth,
                1.0,
                20.0,
                1,
                " u",
                s,
            );
            ui.slider_f32(
                dl,
                "Ground depth",
                &mut a.deep_snow_ground,
                0.0,
                6.0,
                1,
                " u",
                s,
            );
            ui.slider_f32(
                dl,
                "Drift mounds",
                &mut a.deep_snow_drifts,
                0.0,
                1.0,
                2,
                "",
                s,
            );
            ui.slider_f32(dl, "Sparkle", &mut a.deep_snow_sparkle, 0.0, 1.0, 2, "", s);
            ui.slider_f32(
                dl,
                "Snow radius",
                &mut a.deep_snow_distance,
                1024.0,
                5120.0,
                0,
                " u",
                s,
            );
        }
        ui.separator(dl, s);
        ui.heading(dl, "Thunderstorm", s);
        if a.weather != 1 {
            ui.text(
                dl,
                "Select Rain to configure thunderstorms.",
                s.text_dim,
                0.85,
            );
            return;
        }
        ui.checkbox(dl, "Enable lightning", &mut a.rain_lightning, s);
        ui.color_picker(dl, "Bolt color", &mut a.rain_lightning_color, s);
        ui.slider_f32(
            dl,
            "Interval",
            &mut a.rain_lightning_interval,
            1.0,
            60.0,
            1,
            " s",
            s,
        );
        ui.slider_f32(
            dl,
            "Duration",
            &mut a.rain_lightning_duration,
            0.15,
            0.8,
            2,
            " s",
            s,
        );
        ui.slider_f32(
            dl,
            "Width",
            &mut a.rain_lightning_width,
            0.25,
            8.0,
            2,
            "",
            s,
        );
        ui.slider_f32(
            dl,
            "Height",
            &mut a.rain_lightning_height,
            300.0,
            4000.0,
            0,
            "",
            s,
        );
        ui.slider_f32(
            dl,
            "Distance",
            &mut a.rain_lightning_distance,
            250.0,
            3000.0,
            0,
            "",
            s,
        );
        ui.slider_i32(dl, "Branches", &mut a.rain_lightning_branches, 0, 5, "", s);
        ui.separator(dl, s);
        ui.heading(dl, "Light & sound", s);
        ui.checkbox(dl, "Sky flash", &mut a.rain_lightning_flash, s);
        ui.checkbox(dl, "Thunder sound", &mut a.rain_lightning_sound, s);
        if a.rain_lightning_sound {
            ui.slider_f32(
                dl,
                "Thunder volume",
                &mut a.rain_lightning_volume,
                0.0,
                1.0,
                2,
                "",
                s,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snow_presets_roundtrip_through_nearest_strength() {
        for (index, &(depth, ground, drifts)) in SNOW_PRESETS.iter().enumerate() {
            let mut a = AmbienceSettings::default();
            a.deep_snow_depth = depth;
            a.deep_snow_ground = ground;
            a.deep_snow_drifts = drifts;
            assert_eq!(snow_strength(&a), index);
        }
    }
}
