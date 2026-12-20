// Fullscreen D3D11 Post-Processing pass (NVIDIA-style Color Grading, Nightmode, Vignette, Sharpen).
use core::ffi::c_void;
use parking_lot::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use yandere_config::settings::PostProcessSettings;

const POSTPROCESS_VS_BC: &[u8] = include_bytes!("../shaders/postprocess_vs.cso");
const POSTPROCESS_PS_BC: &[u8] = include_bytes!("../shaders/postprocess_ps.cso");
const BLUR_SHUTTER_SECONDS: f32 = 1.0 / 120.0;
const BLUR_SMOOTH_SECONDS: f32 = 0.018;
const BLUR_MAX_PIXELS: f32 = 32.0;

// Work on the frame copy only. A disabled grade must not leak its preset
// when the scene requests only exposure compensation.
pub(crate) fn night_exposure(cfg: &mut PostProcessSettings, strength: f32) -> f32 {
    let strength = if strength.is_finite() {
        strength.clamp(0.0, 1.0)
    } else {
        0.72
    };
    if strength == 0.0 {
        return 0.0;
    }
    if !cfg.enabled {
        *cfg = PostProcessSettings {
            enabled: true,
            motion_blur: cfg.motion_blur,
            motion_blur_strength: cfg.motion_blur_strength,
            motion_blur_forward: cfg.motion_blur_forward,
            motion_blur_shutter: cfg.motion_blur_shutter,
            motion_blur_max_pixels: cfg.motion_blur_max_pixels,
            ..Default::default()
        };
    }
    if cfg.exposure == 0.0 {
        cfg.exposure = -0.5 * strength;
    }
    // Avoid stacking the older full-screen night curve on the scene tint.
    cfg.nightmode = 0.0;
    strength
}

// Combine the two shutter widths as independent soft filters in a single pass.
// The saved response used to be 0.06 s by default, now mapped to 6 ms.
pub(crate) fn smooth_motion(cfg: &mut PostProcessSettings, response: f32) {
    let seconds = if response.is_finite() {
        response.clamp(0.01, 0.16) * 0.1
    } else {
        0.006
    };
    let soft = seconds / BLUR_SHUTTER_SECONDS;
    let manual = if cfg.motion_blur
        && cfg.motion_blur_strength.is_finite()
        && cfg.motion_blur_shutter.is_finite()
    {
        cfg.motion_blur_strength.clamp(0.0, 1.0) * cfg.motion_blur_shutter.clamp(45.0, 360.0)
            / 180.0
    } else {
        0.0
    };
    if !cfg.motion_blur {
        cfg.motion_blur_forward = false;
        cfg.motion_blur_max_pixels = 16.0;
    }
    let exposure = soft.hypot(manual).min(2.0);
    cfg.motion_blur = true;
    cfg.motion_blur_strength = exposure.min(1.0);
    cfg.motion_blur_shutter = 180.0 * exposure.max(1.0);
}
const BLUR_MAX_GAP: Duration = Duration::from_millis(100);
const BLUR_TELEPORT_DISTANCE_SQ: f32 = 128.0 * 128.0;

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    p0: [f32; 4], // exposure, contrast, saturation, vibrance
    p1: [f32; 4], // temperature, tint, gamma, nightmode
    p2: [f32; 4], // vignette, sharpen, inv_w, inv_h
    p3: [f32; 4], // tint_color rgb + tint_intensity
    p4: [f32; 4], // camera blur UV xy, radial velocity blur, motion_blur_enabled
    p5: [f32; 4], // highlights, shadows, clarity, hdr_toning
    p6: [f32; 4], // bloom, grade_enabled, 0, 0
}

struct PostProcessState {
    timing: GpuTiming,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    copy_tex: Option<ID3D11Texture2D>,
    copy_srv: Option<ID3D11ShaderResourceView>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    motion: MotionHistory,
}

unsafe impl Send for PostProcessState {}

static STATE: Mutex<Option<PostProcessState>> = Mutex::new(None);

struct GpuSample {
    disjoint: ID3D11Query,
    start: ID3D11Query,
    end: ID3D11Query,
    pending: bool,
}
struct GpuTiming {
    samples: Vec<GpuSample>,
    cursor: usize,
    count: u32,
    total: f64,
    peak: f64,
}
impl GpuTiming {
    unsafe fn new(device: &ID3D11Device) -> Self {
        let query = |kind| {
            let mut result = None;
            device
                .CreateQuery(
                    &D3D11_QUERY_DESC {
                        Query: kind,
                        MiscFlags: 0,
                    },
                    Some(&mut result),
                )
                .ok()?;
            result
        };
        let mut samples = Vec::new();
        for _ in 0..4 {
            if let (Some(disjoint), Some(start), Some(end)) = (
                query(D3D11_QUERY_TIMESTAMP_DISJOINT),
                query(D3D11_QUERY_TIMESTAMP),
                query(D3D11_QUERY_TIMESTAMP),
            ) {
                samples.push(GpuSample {
                    disjoint,
                    start,
                    end,
                    pending: false,
                });
            }
        }
        Self {
            samples,
            cursor: 0,
            count: 0,
            total: 0.0,
            peak: 0.0,
        }
    }
    unsafe fn begin(&mut self, context: &ID3D11DeviceContext) -> Option<usize> {
        if self.samples.is_empty() {
            return None;
        }
        let index = self.cursor;
        self.cursor = (self.cursor + 1) % self.samples.len();
        let sample = &mut self.samples[index];
        if sample.pending {
            let mut disjoint = D3D11_QUERY_DATA_TIMESTAMP_DISJOINT::default();
            let mut start = 0u64;
            let mut end = 0u64;
            let _ = context.GetData(
                &sample.disjoint,
                Some((&mut disjoint as *mut D3D11_QUERY_DATA_TIMESTAMP_DISJOINT).cast()),
                std::mem::size_of_val(&disjoint) as u32,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            );
            let _ = context.GetData(
                &sample.start,
                Some((&mut start as *mut u64).cast()),
                8,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            );
            let _ = context.GetData(
                &sample.end,
                Some((&mut end as *mut u64).cast()),
                8,
                D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
            );
            if disjoint.Frequency == 0 || start == 0 || end == 0 {
                return None;
            }
            if !disjoint.Disjoint.as_bool() && end >= start {
                let ms = (end - start) as f64 * 1000.0 / disjoint.Frequency as f64;
                self.count += 1;
                self.total += ms;
                self.peak = self.peak.max(ms);
                if self.count >= 120 {
                    crate::trace(&format!(
                        "postprocess GPU: mean={:.3}ms peak={:.3}ms (nonblocking timestamps)",
                        self.total / self.count as f64,
                        self.peak
                    ));
                    self.count = 0;
                    self.total = 0.0;
                    self.peak = 0.0;
                }
            }
            sample.pending = false;
        }
        context.Begin(&sample.disjoint);
        context.End(&sample.start);
        Some(index)
    }
    unsafe fn end(&mut self, context: &ID3D11DeviceContext, index: usize) {
        let sample = &mut self.samples[index];
        context.End(&sample.end);
        context.End(&sample.disjoint);
        sample.pending = true;
    }
}

impl PostProcessState {
    unsafe fn create(device: &ID3D11Device) -> Option<Self> {
        let mut vs = None;
        device
            .CreateVertexShader(POSTPROCESS_VS_BC, None, Some(&mut vs))
            .ok()?;
        let mut ps = None;
        device
            .CreatePixelShader(POSTPROCESS_PS_BC, None, Some(&mut ps))
            .ok()?;

        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: core::mem::size_of::<Params>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cb = None;
        device.CreateBuffer(&cb_desc, None, Some(&mut cb)).ok()?;

        let samp_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        let mut sampler = None;
        device
            .CreateSamplerState(&samp_desc, Some(&mut sampler))
            .ok()?;

        let rs_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: false.into(),
            ..Default::default()
        };
        let mut rasterizer = None;
        device
            .CreateRasterizerState(&rs_desc, Some(&mut rasterizer))
            .ok()?;

        Some(Self {
            timing: GpuTiming::new(device),
            vs: vs?,
            ps: ps?,
            cb: cb?,
            sampler: sampler?,
            rasterizer: rasterizer?,
            copy_tex: None,
            copy_srv: None,
            width: 0,
            height: 0,
            format: DXGI_FORMAT(0),
            motion: MotionHistory::default(),
        })
    }

    unsafe fn ensure_copy(&mut self, device: &ID3D11Device, backbuffer: &ID3D11Texture2D) -> bool {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        backbuffer.GetDesc(&mut desc);
        if self.copy_tex.is_some()
            && self.width == desc.Width
            && self.height == desc.Height
            && self.format == desc.Format
        {
            return true;
        }
        self.copy_tex = None;
        self.copy_srv = None;
        desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.CPUAccessFlags = 0;
        desc.MiscFlags = 0;
        let mut tex = None;
        if device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
            return false;
        }
        let Some(tex) = tex else {
            return false;
        };
        let mut srv = None;
        if device
            .CreateShaderResourceView(&tex, None, Some(&mut srv))
            .is_err()
        {
            return false;
        }
        let Some(srv) = srv else {
            return false;
        };
        self.copy_tex = Some(tex);
        self.copy_srv = Some(srv);
        self.width = desc.Width;
        self.height = desc.Height;
        self.format = desc.Format;
        true
    }
}

fn normalize3(v: [f32; 3]) -> Option<[f32; 3]> {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if !len_sq.is_finite() || len_sq < 1e-8 {
        return None;
    }
    let inv = len_sq.sqrt().recip();
    Some([v[0] * inv, v[1] * inv, v[2] * inv])
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[derive(Clone, Copy)]
struct MotionFrame {
    forward: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    focal: [f32; 2],
    velocity: [f32; 3],
    origin: [f32; 3],
    viewport: [u32; 2],
    pawn: usize,
    time: Instant,
}
#[derive(Default)]
struct MotionHistory {
    previous: Option<MotionFrame>,
    smooth: [f32; 3],
}
impl MotionHistory {
    #[cfg(test)]
    fn sample(&mut self, frame: MotionFrame, strength: f32, radial: bool) -> [f32; 4] {
        self.sample_ex(frame, strength, radial, 180.0, BLUR_MAX_PIXELS)
    }

    fn sample_ex(
        &mut self,
        frame: MotionFrame,
        strength: f32,
        radial: bool,
        shutter_angle: f32,
        max_pixels: f32,
    ) -> [f32; 4] {
        let previous = self.previous.replace(frame);
        let Some(previous) = previous else {
            self.smooth = [0.0; 3];
            return [0.0; 4];
        };
        let gap = frame.time.saturating_duration_since(previous.time);
        let moved_sq = frame
            .origin
            .iter()
            .zip(previous.origin)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>();
        let zoom_changed = frame.focal.iter().zip(previous.focal).any(|(a, b)| {
            !a.is_finite() || !b.is_finite() || b <= 0.0 || (a / b - 1.0).abs() > 0.1
        });
        if gap.is_zero()
            || gap > BLUR_MAX_GAP
            || frame.pawn != previous.pawn
            || frame.viewport != previous.viewport
            || !moved_sq.is_finite()
            || moved_sq > BLUR_TELEPORT_DISTANCE_SQ
            || dot3(frame.forward, previous.forward) < 0.7
            || zoom_changed
        {
            self.smooth = [0.0; 3];
            return [0.0; 4];
        }
        let dt = gap.as_secs_f32().max(0.0001);
        let angle = if shutter_angle.is_finite() {
            shutter_angle.clamp(45.0, 360.0)
        } else {
            180.0
        };
        let max_pixels = if max_pixels.is_finite() {
            max_pixels.clamp(4.0, 96.0)
        } else {
            BLUR_MAX_PIXELS
        };
        let shutter = BLUR_SHUTTER_SECONDS * (angle / 180.0) * strength.clamp(0.0, 1.0) / dt;
        let depth = dot3(previous.forward, frame.forward).max(0.1);
        let mut target = [
            dot3(previous.forward, frame.right) / depth * frame.focal[0] * 0.5 * shutter,
            -dot3(previous.forward, frame.up) / depth * frame.focal[1] * 0.5 * shutter,
            0.0,
        ];
        let width = frame.viewport[0].max(1) as f32;
        let height = frame.viewport[1].max(1) as f32;
        let length_px = (target[0] * width).hypot(target[1] * height);
        if length_px > max_pixels {
            let scale = max_pixels / length_px;
            target[0] *= scale;
            target[1] *= scale;
        }
        if radial {
            let speed = dot3(frame.velocity, frame.forward).abs();
            target[2] = (((speed - 210.0) / 400.0).clamp(0.0, 1.0)
                * 0.012
                * strength.clamp(0.0, 1.0)
                * angle
                / 180.0)
                .min(max_pixels / (width.max(height) * 0.5));
        }
        if target.iter().any(|v| !v.is_finite()) {
            self.smooth = [0.0; 3];
            return [0.0; 4];
        }
        // Never drag the previous exposure through a change of direction.
        let alignment = self.smooth[0] * target[0] + self.smooth[1] * target[1];
        if alignment < 0.0 {
            self.smooth[..2].fill(0.0);
        }
        let attack = 1.0 - (-dt / BLUR_SMOOTH_SECONDS).exp();
        let release = 1.0 - (-dt / 0.006).exp();
        for (smooth, target) in self.smooth.iter_mut().zip(target) {
            let blend = if target.abs() < smooth.abs() {
                release
            } else {
                attack
            };
            *smooth += (target - *smooth) * blend;
        }
        let extent = (self.smooth[0] * width).hypot(self.smooth[1] * height)
            + self.smooth[2].abs() * width.hypot(height) * 0.5;
        if extent > max_pixels {
            for v in &mut self.smooth {
                *v *= max_pixels / extent;
            }
        }
        let magnitude_px = (self.smooth[0] * width).hypot(self.smooth[1] * height)
            + self.smooth[2].abs() * width.max(height) * 0.5;
        if magnitude_px < 0.15 {
            return [0.0; 4];
        }
        [self.smooth[0], self.smooth[1], self.smooth[2], 1.0]
    }
}

fn compute_motion_blur(st: &mut PostProcessState, cfg: &PostProcessSettings) -> [f32; 4] {
    if !cfg.motion_blur
        || !cfg.motion_blur_strength.is_finite()
        || cfg.motion_blur_strength <= 0.001
    {
        st.motion = MotionHistory::default();
        return [0.0; 4];
    }
    let state = yandere_core::state();
    let snap = state.snapshot();
    if !snap.valid || !snap.local_alive || snap.local_address == 0 {
        st.motion = MotionHistory::default();
        return [0.0; 4];
    }
    let m = snap.view_matrix;
    let (Some(right), Some(up), Some(forward)) = (
        normalize3([m[0], m[1], m[2]]),
        normalize3([m[4], m[5], m[6]]),
        normalize3([m[12], m[13], m[14]]),
    ) else {
        st.motion = MotionHistory::default();
        return [0.0; 4];
    };
    let frame = MotionFrame {
        forward,
        right,
        up,
        focal: [
            (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt(),
            (m[4] * m[4] + m[5] * m[5] + m[6] * m[6]).sqrt(),
        ],
        velocity: [
            snap.local_velocity.x,
            snap.local_velocity.y,
            snap.local_velocity.z,
        ],
        origin: [
            snap.local_origin.x,
            snap.local_origin.y,
            snap.local_origin.z,
        ],
        viewport: [st.width, st.height],
        pawn: snap.local_address,
        time: Instant::now(),
    };
    st.motion.sample_ex(
        frame,
        cfg.motion_blur_strength,
        cfg.motion_blur_forward,
        cfg.motion_blur_shutter,
        cfg.motion_blur_max_pixels,
    )
}

/// Applies fullscreen color grading / post-processing to the swapchain backbuffer.
/// Must be called inside Present before drawing the menu and ESP overlay.
pub unsafe fn apply(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    backbuffer: &ID3D11Texture2D,
    rtv: &ID3D11RenderTargetView,
    cfg: &PostProcessSettings,
) {
    if !cfg.enabled && !cfg.motion_blur {
        return;
    }
    let mut guard = STATE.lock();
    if guard.is_none() {
        *guard = PostProcessState::create(device);
    }
    let Some(st) = guard.as_mut() else {
        return;
    };
    if !st.ensure_copy(device, backbuffer) {
        return;
    }
    let p4 = compute_motion_blur(st, cfg);
    if !cfg.enabled && p4[3] < 0.5 {
        return;
    }
    let (Some(copy_tex), Some(copy_srv)) = (st.copy_tex.as_ref(), st.copy_srv.as_ref()) else {
        return;
    };

    let gpu_sample = st.timing.begin(context);
    context.CopyResource(copy_tex, backbuffer);
    let neutral = PostProcessSettings::default();
    let active_cfg = if cfg.enabled { cfg } else { &neutral };

    let params = Params {
        p0: [
            active_cfg.exposure,
            active_cfg.contrast,
            active_cfg.saturation,
            active_cfg.vibrance,
        ],
        p1: [
            active_cfg.temperature,
            active_cfg.tint,
            active_cfg.gamma,
            active_cfg.nightmode,
        ],
        p2: [
            active_cfg.vignette,
            active_cfg.sharpen,
            1.0 / st.width.max(1) as f32,
            1.0 / st.height.max(1) as f32,
        ],
        p3: [
            active_cfg.world_tint[0] as f32 / 255.0,
            active_cfg.world_tint[1] as f32 / 255.0,
            active_cfg.world_tint[2] as f32 / 255.0,
            active_cfg.world_tint_strength,
        ],
        p4,
        p5: [
            active_cfg.highlights,
            active_cfg.shadows,
            active_cfg.clarity,
            active_cfg.hdr_toning,
        ],
        p6: [
            active_cfg.bloom,
            if cfg.enabled { 1.0 } else { 0.0 },
            0.0,
            0.0,
        ],
    };
    context.UpdateSubresource(
        &st.cb,
        0,
        None,
        &params as *const Params as *const c_void,
        core::mem::size_of::<Params>() as u32,
        0,
    );

    let vp = D3D11_VIEWPORT {
        TopLeftX: 0.0,
        TopLeftY: 0.0,
        Width: st.width as f32,
        Height: st.height as f32,
        MinDepth: 0.0,
        MaxDepth: 1.0,
    };
    let targets = [Some(rtv.clone())];
    context.OMSetRenderTargets(Some(&targets), None);
    context.RSSetViewports(Some(&[vp]));
    context.RSSetState(&st.rasterizer);
    context.OMSetBlendState(None, None, u32::MAX);
    context.OMSetDepthStencilState(None, 0);
    context.IASetInputLayout(None);
    context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context.VSSetShader(&st.vs, None);
    context.PSSetShader(&st.ps, None);
    let cbs = [Some(st.cb.clone())];
    context.PSSetConstantBuffers(0, Some(&cbs));
    let srvs = [Some(copy_srv.clone())];
    context.PSSetShaderResources(0, Some(&srvs));
    let samps = [Some(st.sampler.clone())];
    context.PSSetSamplers(0, Some(&samps));

    context.Draw(3, 0);

    // Unbind SRV to avoid D3D11 hazard on next CopyResource
    let null_srvs: [Option<ID3D11ShaderResourceView>; 1] = [None];
    context.PSSetShaderResources(0, Some(&null_srvs));
    if let Some(index) = gpu_sample {
        st.timing.end(context, index);
    }
}

pub fn reset() {
    *STATE.lock() = None;
}

#[cfg(test)]
mod motion_tests {
    use super::*;

    #[test]
    fn scene_night_preserves_manual_exposure_and_motion() {
        let mut cfg = PostProcessSettings {
            contrast: 1.8,
            motion_blur: true,
            motion_blur_max_pixels: 18.0,
            ..Default::default()
        };
        let before = cfg;
        night_exposure(&mut cfg, 0.0);
        assert_eq!(cfg, before);
        night_exposure(&mut cfg, 1.0);
        assert_eq!(cfg.exposure, -0.5);
        assert_eq!(cfg.contrast, 1.0);
        assert!(cfg.motion_blur && cfg.enabled);
        assert_eq!(cfg.motion_blur_max_pixels, 18.0);
        cfg.exposure = 0.3;
        cfg.nightmode = 0.6;
        night_exposure(&mut cfg, 0.8);
        assert_eq!(cfg.exposure, 0.3);
        assert_eq!(cfg.nightmode, 0.0);
    }

    #[test]
    fn soft_shutter_is_independent_and_blur_reverses_without_drag() {
        let mut cfg = PostProcessSettings::default();
        smooth_motion(&mut cfg, 0.06);
        assert!(cfg.motion_blur && !cfg.motion_blur_forward);
        assert!((cfg.motion_blur_strength * BLUR_SHUTTER_SECONDS - 0.006).abs() < 1e-6);
        let mut history = MotionHistory::default();
        let start = Instant::now();
        let mut at =
            |ms, yaw| history.sample(frame(start + Duration::from_millis(ms), yaw), 1.0, false);
        at(0, 0.0);
        let left = at(10, 0.03);
        let right = at(20, 0.0);
        assert!(left[0] * right[0] < 0.0);
        assert_eq!(at(60, 0.0), [0.0; 4]);
    }

    #[test]
    fn shutter_angle_controls_exposure_and_pixel_budget_is_bounded() {
        let start = Instant::now();
        let simulate = |angle: f32, cap: f32| {
            let mut history = MotionHistory::default();
            let mut result = [0.0; 4];
            for index in 0..=120 {
                let seconds = index as f32 / 120.0;
                result = history.sample_ex(
                    frame(start + Duration::from_secs_f32(seconds), seconds * 0.05),
                    1.0,
                    false,
                    angle,
                    cap,
                );
            }
            result[0].abs()
        };
        assert!((simulate(360.0, 96.0) / simulate(90.0, 96.0) - 4.0).abs() < 0.001);
        assert!(simulate(360.0, 4.0) * 1920.0 <= 4.001);
    }
    fn frame(time: Instant, yaw: f32) -> MotionFrame {
        MotionFrame {
            forward: [yaw.cos(), yaw.sin(), 0.0],
            right: [-yaw.sin(), yaw.cos(), 0.0],
            up: [0.0, 0.0, 1.0],
            focal: [1.0; 2],
            velocity: [0.0; 3],
            origin: [0.0; 3],
            viewport: [1920, 1080],
            pawn: 1,
            time,
        }
    }
    #[test]
    fn blur_exposure_is_consistent_across_frame_rates_and_stops_at_rest() {
        let start = Instant::now();
        let simulate = |fps: u32| {
            let mut history = MotionHistory::default();
            let mut result = [0.0; 4];
            for i in 0..=fps {
                let seconds = i as f32 / fps as f32;
                result = history.sample(
                    frame(start + Duration::from_secs_f32(seconds), seconds * 0.2),
                    1.0,
                    false,
                );
            }
            assert!(result[0].abs() * 1920.0 <= BLUR_MAX_PIXELS);
            for i in 1..=fps {
                result = history.sample(
                    frame(
                        start + Duration::from_secs_f32(1.0 + i as f32 / fps as f32),
                        0.2,
                    ),
                    1.0,
                    false,
                );
            }
            assert_eq!(result, [0.0; 4]);
            let mut history = MotionHistory::default();
            for i in 0..=fps {
                let seconds = i as f32 / fps as f32;
                result = history.sample(
                    frame(start + Duration::from_secs_f32(seconds), seconds * 0.2),
                    1.0,
                    false,
                );
            }
            result[0]
        };
        assert!((simulate(100) - simulate(200)).abs() < 0.00001);
    }
    #[test]
    fn blur_discards_zoom_respawn_teleport_and_long_frame_history() {
        let start = Instant::now();
        for kind in 0..4 {
            let mut history = MotionHistory::default();
            history.sample(frame(start, 0.0), 1.0, false);
            let mut next = frame(start + Duration::from_millis(10), 0.1);
            match kind {
                0 => next.focal = [2.0; 2],
                1 => next.pawn = 2,
                2 => next.origin = [200.0, 0.0, 0.0],
                _ => next.time = start + Duration::from_secs(1),
            }
            assert_eq!(history.sample(next, 1.0, false), [0.0; 4]);
        }
    }
}
