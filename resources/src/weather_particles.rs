// Config: CP1 tint, CP2 density, CP3 speed, CP4 gravity scale.
const MAX_DENSITY: f32 = 10_000.0;
const MAX_SPEED: f32 = 4.0;
const RAIN_RATE_SCALE: f32 = 1.25;
const RAIN_SPEED_SCALE: f32 = 1.2;
const STAR_RATE_SCALE: f32 = 0.18;
const STAR_SPEED_SCALE: f32 = 0.25;
const STAR_PULSE_RATE: f32 = 1.7;
const RAIN_GUST_RATE: f32 = 0.65;
pub const RAIN_VPCF: &[u8] = include_bytes!("particles/weather_rain.vpcf_c");
pub const SNOW_VPCF: &[u8] = include_bytes!("particles/weather_snow.vpcf_c");
pub const STARS_VPCF: &[u8] = include_bytes!("particles/weather_stars.vpcf_c");

/// Values for the existing native particle control points; no resource rewriting.
#[derive(Clone, Copy, Debug)]
pub struct WeatherControls {
    pub tint: [f32; 3],
    pub density: f32,
    pub speed: f32,
    pub wind: f32,
}

pub fn controls(
    mode: usize,
    color: [u8; 4],
    density: f32,
    speed: f32,
    wind: f32,
    seconds: f32,
) -> WeatherControls {
    let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let seconds = finite(seconds, 0.0);
    let mut result = WeatherControls {
        tint: [color[0] as f32, color[1] as f32, color[2] as f32],
        density: finite(density, 1000.0).clamp(0.0, MAX_DENSITY),
        speed: finite(speed, 1.0).clamp(0.1, MAX_SPEED),
        wind: finite(wind, 0.0).clamp(-2.0, 2.0),
    };
    match mode {
        1 => {
            result.density = (result.density * RAIN_RATE_SCALE).min(MAX_DENSITY);
            result.speed = (result.speed * RAIN_SPEED_SCALE).min(MAX_SPEED);
            result.tint[0] *= 0.85;
            result.tint[1] *= 0.94;
            result.wind *= 0.85 + 0.15 * (seconds * RAIN_GUST_RATE).sin();
        }
        2 => {
            result.density *= STAR_RATE_SCALE;
            result.speed = (result.speed * STAR_SPEED_SCALE).max(0.1);
            // Slow envelope complements the resource's per-particle oscillators.
            let pulse = 0.85 + 0.15 * (seconds * STAR_PULSE_RATE).sin();
            result.tint = result.tint.map(|v| v * pulse);
            result.wind = 0.0;
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_bound_invalid_inputs_and_keep_zero_density() {
        for mode in 0..3 {
            let c = controls(mode, [255; 4], f32::NAN, f32::INFINITY, f32::NAN, f32::NAN);
            assert!((0.0..=MAX_DENSITY).contains(&c.density));
            assert!((0.1..=MAX_SPEED).contains(&c.speed));
            assert!(c
                .tint
                .iter()
                .all(|v| v.is_finite() && (0.0..=255.0).contains(v)));
            assert_eq!(controls(mode, [255; 4], 0.0, 1.0, 0.0, 0.0).density, 0.0);
        }
    }

    #[test]
    fn stars_pulse_and_rain_preserves_wind_direction() {
        let a = controls(2, [255; 4], 1000.0, 1.0, 1.0, 0.0);
        let b = controls(2, [255; 4], 1000.0, 1.0, 1.0, 0.8);
        assert_ne!(a.tint, b.tint);
        assert!(a.density < 1000.0 && a.speed < 1.0);
        assert_eq!(a.wind, 0.0);
        assert!(controls(1, [255; 4], 1000.0, 1.0, -2.0, 4.0).wind < 0.0);
    }
}
