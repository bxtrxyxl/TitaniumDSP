//! Shaper.T (kHs Shaper reference): Hold / Mirror / Repeat wavefolder.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-shaper/`
//! (48 kHz, pedalboard VST3 host, raw parameter values):
//! - drive stage: `u = 10^(drive/20) * x` (continuous -6.02..+20 dB; the reference
//!   steps drive in 0.02602 dB rows, e.g. +12 dB renders as 11.99982 dB);
//! - wavefolder with period `P = 1.00125587` and hard clamp at `±Wc = ±(1 - B)/G0`:
//!   Hold = clamp(u), Mirror = triangle fold `clamp(mirror(u))`, Repeat = saw fold
//!   `clamp(mod(u + P, 2P) - P)`, where `B = 2^-13` and `G0 = 0.9987457424`;
//! - 4x oversampled shaping: 255-tap Kaiser-windowed sinc (beta 8, fc 0.1171875,
//!   stored as 256 taps h[4k + j]) on both upsample and downsample;
//! - wet linear path: causal 192-tap compensation FIR C (matches the reference's
//!   nonlinear transfer from 10 Hz to 21 kHz), followed by the output bias `-B`;
//! - dry path: 98-sample delay + 192-tap reference dry FIR;
//! - mix: `(1 - m) * dry + m * wet`; optional post-mix 30 Hz 2nd-order Butterworth
//!   high-pass (RBJ, Q = 0.7071);
//! - bypass passes the raw input; digital silence skips the DSP and zeroes states.
//!
//! Fit quality (`linear.json`, `nonlinear.json`, `static.json`, `filter.json`):
//! wet linear response 10 Hz..21 kHz within 0.010 dB / 0.32 deg (raw latency 101
//! samples, compensated in tests), dry path 0.0005 dB / 0.26 deg up to 23 kHz;
//! DC curves within 2e-4 (reference drive quantization); Hold/Mirror harmonics
//! within 0.004 abs and 7 deg; Repeat 100 Hz within 0.005 abs / 0.1 deg.
//! Known approximations: Repeat at 1 kHz exposes aliasing of the discontinuous
//! fold (0.04 abs / 3 deg tolerance), the wet path tapers above 21.5 kHz
//! (-1.3 dB at 22 kHz, -16.7 dB at 23 kHz) and the small pre-emphasis visible
//! above 3 kHz in the reference harmonics is not modelled (documented in NOTES.md).

use aura::prelude::*;
use dsp_core::{flush_denormal, Biquad};

#[allow(clippy::excessive_precision)]
mod coeffs;
use coeffs::{DRY_FIR, HQ_OS_TAPS, WET_FIR};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use ShaperParamsParamId as P;

#[derive(Debug, ParamEnum)]
pub enum ShaperMode {
    Hold,
    Mirror,
    Repeat,
}

#[derive(Params)]
pub struct ShaperParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Drive",
        range = "linear(-6.02, 20)",
        default = 0.0,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub drive: FloatParam,
    #[param(
        id = 3,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
    #[param(id = 4, name = "DC Filter", default = true)]
    pub dc_filter: BoolParam,
    #[param(id = 5, name = "Mode", default = 0)]
    pub loop_mode: EnumParam<ShaperMode>,
}

/// Shaper.T plugin logic marker type.
pub struct Shaper;

/// Output bias and folder geometry measured at DC.
const B: f32 = 1.220_703_1e-4; // 2^-13
/// Hard clip level `(1 - B) / G0`; `G0 = 0.99874574` is folded into `WET_FIR` (DC gain).
const WC: f32 = 1.001_133_6;
const FOLD_P: f32 = 1.001_255_9;
/// Post-mix 30 Hz high-pass damping as measured on the reference (0.7071, not 1/sqrt(2)).
#[allow(clippy::approx_constant)]
const HPF_Q: f32 = 0.7071;
/// Fixed processing latency of the FIR/oversampling chain (samples at 48 kHz).
const LATENCY: u32 = 101;
/// Samples kept in the dry compensation FIR (98-sample delay + 192 taps).
const DRY_TAPS: usize = 290;
const WET_TAPS: usize = 192;
const PHASE_TAPS: usize = 64;

#[inline]
fn shape_sample(u: f32, mode: ShaperMode) -> f32 {
    let v = match mode {
        ShaperMode::Hold => u,
        ShaperMode::Mirror => {
            let mut t = (u + FOLD_P).rem_euclid(4.0 * FOLD_P) - FOLD_P;
            if t > FOLD_P {
                t = 2.0 * FOLD_P - t;
            } else if t < -FOLD_P {
                t = -2.0 * FOLD_P - t;
            }
            t
        }
        ShaperMode::Repeat => (u + FOLD_P).rem_euclid(2.0 * FOLD_P) - FOLD_P,
    };
    v.clamp(-WC, WC)
}

#[derive(Clone, Copy)]
struct ChannelState {
    /// Base-rate input history, `[0]` = current sample.
    x_hist: [f32; PHASE_TAPS],
    dry_hist: [f32; DRY_TAPS],
    /// Shaped 4x-rate phase histories, `s_hist[j][0]` = current phase sample.
    s_hist: [[f32; PHASE_TAPS]; 4],
    wet_hist: [f32; WET_TAPS],
    hpf: Biquad,
}

impl ChannelState {
    fn new(sr: f32) -> Self {
        Self {
            x_hist: [0.0; PHASE_TAPS],
            dry_hist: [0.0; DRY_TAPS],
            s_hist: [[0.0; PHASE_TAPS]; 4],
            wet_hist: [0.0; WET_TAPS],
            hpf: Biquad::highpass(sr, 30.0, HPF_Q),
        }
    }

    #[inline]
    fn process(
        &mut self,
        x: f32,
        drive_gain: f32,
        mix: f32,
        mode: ShaperMode,
        dc_filter: bool,
    ) -> f32 {
        self.x_hist.copy_within(0..PHASE_TAPS - 1, 1);
        self.x_hist[0] = x;
        self.dry_hist.copy_within(0..DRY_TAPS - 1, 1);
        self.dry_hist[0] = x;

        // 4x upsample (polyphase), shape at 4x, then polyphase downsample.
        let mut shaped = [0.0_f32; 4];
        for (j, slot) in shaped.iter_mut().enumerate() {
            let mut acc = 0.0_f32;
            for k in 0..PHASE_TAPS {
                acc += HQ_OS_TAPS[4 * k + j] * self.x_hist[k];
            }
            *slot = shape_sample(4.0 * drive_gain * acc, mode);
        }
        for (j, &v) in shaped.iter().enumerate() {
            self.s_hist[j].copy_within(0..PHASE_TAPS - 1, 1);
            self.s_hist[j][0] = v;
        }

        let mut y = 0.0_f32;
        for t in 0..PHASE_TAPS {
            y += HQ_OS_TAPS[4 * t] * self.s_hist[0][t];
        }
        for j in 1..4 {
            let sj = 4 - j;
            for t in 1..PHASE_TAPS {
                y += HQ_OS_TAPS[4 * (t - 1) + j] * self.s_hist[sj][t];
            }
        }

        // Wet linear compensator + output bias, dry FIR delay/compensation.
        self.wet_hist.copy_within(0..WET_TAPS - 1, 1);
        self.wet_hist[0] = y;
        let mut wet = 0.0_f32;
        for k in 0..WET_TAPS {
            wet += WET_FIR[k] * self.wet_hist[k];
        }
        wet -= B;

        let mut dry = 0.0_f32;
        for k in 0..DRY_TAPS {
            dry += DRY_FIR[k] * self.dry_hist[k];
        }

        let mut out = dry * (1.0 - mix) + wet * mix;
        if dc_filter {
            out = self.hpf.process(out);
        }
        out
    }
}

pub struct DspState {
    sample_rate: f32,
    channels: [ChannelState; 2],
}

impl DspState {
    fn new(sr: f32) -> Self {
        Self {
            sample_rate: sr,
            channels: [ChannelState::new(sr), ChannelState::new(sr)],
        }
    }
}

impl PluginLogic for Shaper {
    type Params = ShaperParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Shaper.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-shaper",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-shaper";
        info.vst3_id = "com.bxtrxyxl.studio.khs-shaper";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_params: &Self::Params, sample_rate: f64) -> Self::DspState {
        DspState::new(sample_rate as f32)
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, config: &AudioConfig) {
        *state = DspState::new(config.sample_rate as f32);
    }

    fn latency(_state: &Self::DspState) -> u32 {
        LATENCY
    }

    fn process(
        state: &mut Self::DspState,
        params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        _context: &mut ProcessContext,
    ) -> ProcessStatus {
        let n = buffer.num_samples();
        let inputs = buffer.num_inputs();
        let outputs = buffer.num_outputs();

        // Raw input peak for the silence auto-bypass.
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }

        let bypass = params.bypass.value();

        if peak < 1.0e-20 {
            // Digital silence: advance the smoothers, flush the FIR/filter states
            // and emit exact zeros (reference silence output is 0.0 in every mode).
            for _ in 0..n {
                let _ = params.drive.raw_smoothed_next();
                let _ = params.mix.raw_smoothed_next();
            }
            state.channels = [ChannelState::new(state.sample_rate); 2];
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        let stereo = inputs >= 2 && outputs >= 2;
        let mono = !stereo && inputs >= 1 && outputs >= 1;
        if !stereo && !mono {
            for _ in 0..n {
                let _ = params.drive.raw_smoothed_next();
                let _ = params.mix.raw_smoothed_next();
            }
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        let mode = params.loop_mode.value();
        let dc_filter = params.dc_filter.value();
        for i in 0..n {
            let drive_db = params.drive.raw_smoothed_next();
            let mix = params.mix.raw_smoothed_next() * 0.01;
            let gain = 10.0_f32.powf(drive_db / 20.0);

            if stereo {
                let l = buffer.input(0)[i];
                let r = buffer.input(1)[i];
                let pl = state.channels[0].process(l, gain, mix, mode, dc_filter);
                let pr = state.channels[1].process(r, gain, mix, mode, dc_filter);
                buffer.output(0)[i] = flush_denormal(if bypass { l } else { pl });
                buffer.output(1)[i] = flush_denormal(if bypass { r } else { pr });
            } else {
                let l = buffer.input(0)[i];
                let pl = state.channels[0].process(l, gain, mix, mode, dc_filter);
                buffer.output(0)[i] = flush_denormal(if bypass { l } else { pl });
            }
        }

        if stereo {
            for c in 2..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
        } else {
            for c in 1..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
        }
        ProcessStatus::Continue
    }

    #[cfg(feature = "backend-wgpu")]
    fn editor(params: std::sync::Arc<Self::Params>) -> Option<Box<dyn Editor>> {
        use aura_editor::typed::LxSlintEditor;
        use aura_editor::ui_zoom::{UiZoom, apply_ui_zoom};

        let zoom = UiZoom::new(620, 286);
        let build_zoom = zoom.clone();
        let sync_zoom = zoom.clone();
        Some(
            LxSlintEditor::new_with_zoom(
                params,
                zoom,
                move |ctx| {
                    let ui = AppWindow::new().expect("slint component");
                    let p = ctx.params.clone();
                    ui.on_drive_changed(move |v| p.set_plain(P::Drive.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_dc_changed(move |v| {
                        p.set_plain(P::DcFilter.id(), if v { 1.0 } else { 0.0 });
                    });
                    let p = ctx.params.clone();
                    ui.on_mode_changed(move |v| p.set_plain(P::LoopMode.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_bypass_changed(move |v| {
                        p.set_plain(P::Bypass.id(), if v { 1.0 } else { 0.0 });
                    });
                    let zoom = build_zoom.clone();
                    let ctx_scale = ctx.clone();
                    ui.on_scale_changed(move |percent| {
                        let percent = u32::try_from(percent).unwrap_or(100);
                        apply_ui_zoom(&zoom, |w, h| ctx_scale.request_resize(w, h), percent);
                    });
                    ui
                },
                move |ui, ctx| {
                    let bypass = ctx.params.get_plain(P::Bypass.id()).unwrap_or(0.0) > 0.5;
                    if ui.get_p_bypass() != bypass {
                        ui.set_p_bypass(bypass);
                    }
                    let scale_step = match sync_zoom.percent() {
                        75 => 0.0,
                        125 => 2.0,
                        _ => 1.0,
                    };
                    if (ui.get_p_scale_step() - scale_step).abs() > 0.001 {
                        ui.set_p_scale_step(scale_step);
                    }
                    let g = |id| ctx.params.get_plain(id).unwrap_or(0.0);
                    #[allow(clippy::cast_possible_truncation)]
                    let drive = g(P::Drive.id()) as f32;
                    if (drive - ui.get_p_drive()).abs() > 1.0e-3 {
                        ui.set_p_drive(drive);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let mix = g(P::Mix.id()) as f32;
                    if (mix - ui.get_p_mix()).abs() > 1.0e-3 {
                        ui.set_p_mix(mix);
                    }
                    let dc = g(P::DcFilter.id()) > 0.5;
                    if ui.get_p_dc() != dc {
                        ui.set_p_dc(dc);
                    }
                    let mode = g(P::LoopMode.id()).round() as i32;
                    if ui.get_p_mode() != mode {
                        ui.set_p_mode(mode);
                    }
                },
            )
            .into_editor(),
        )
    }
}

/// Pointer to AURA's single-plugin CLAP factory, aggregated by `bundle-entry`.
#[cfg(feature = "clap")]
pub fn clap_factory() -> *const std::ffi::c_void {
    unsafe { aura::clap::get_factory::<Shaper>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/khs-shaper/static.json");
    const LINEAR: &str =
        include_str!("../../../../tools/analyzer/references/khs-shaper/linear.json");
    const NONLINEAR: &str =
        include_str!("../../../../tools/analyzer/references/khs-shaper/nonlinear.json");
    const FILTER: &str =
        include_str!("../../../../tools/analyzer/references/khs-shaper/filter.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/khs-shaper/behavior.json");
    const SR: f64 = 48_000.0;

    fn render_mono_impl(params: &ShaperParams, x: &[f32], sr: f64, snap: bool) -> Vec<f32> {
        if snap {
            params.snap_smoothers();
        }
        let n = x.len();
        let in_buf = [x.to_vec()];
        let mut out_buf = [vec![0.0_f32; n]];
        let in_refs: [&[f32]; 1] = [in_buf[0].as_slice()];
        let mut out_refs: [&mut [f32]; 1] = [out_buf[0].as_mut_slice()];
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Shaper::init(params, sr);
        Shaper::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Shaper::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn render_mono_at(params: &ShaperParams, x: &[f32], sr: f64) -> Vec<f32> {
        render_mono_impl(params, x, sr, true)
    }

    fn render_stereo_at(
        params: &ShaperParams,
        l: &[f32],
        r: &[f32],
        sr: f64,
    ) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        let n = l.len();
        let in_buf = [l.to_vec(), r.to_vec()];
        let mut out_buf = [vec![0.0_f32; n], vec![0.0_f32; n]];
        let in_refs: Vec<&[f32]> = in_buf.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out_buf.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Shaper::init(params, sr);
        Shaper::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Shaper::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    fn sine_f64(n: usize, freq: f64, amp: f64, sr: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr).sin()) as f32)
            .collect()
    }

    fn json_array_body<'a>(json: &'a str, key: &str) -> &'a str {
        let pat = format!("\"{key}\"");
        let start = json.find(&pat).unwrap_or_else(|| panic!("key {key} missing"));
        let rest = &json[start + pat.len()..];
        let open = rest.find('[').unwrap_or_else(|| panic!("array for {key}"));
        let mut depth = 0_i32;
        for (i, b) in rest.bytes().enumerate().skip(open) {
            match b {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        return &rest[open + 1..i];
                    }
                }
                _ => {}
            }
        }
        panic!("unterminated array for {key}");
    }

    fn json_object_body<'a>(json: &'a str, key: &str) -> &'a str {
        let pat = format!("\"{key}\"");
        let start = json.find(&pat).unwrap_or_else(|| panic!("key {key} missing"));
        let rest = &json[start + pat.len()..];
        let open = rest.find('{').unwrap_or_else(|| panic!("object for {key}"));
        let mut depth = 0_i32;
        for (i, b) in rest.bytes().enumerate().skip(open) {
            match b {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &rest[open + 1..i];
                    }
                }
                _ => {}
            }
        }
        panic!("unterminated object for {key}");
    }

    fn json_numbers(json: &str, key: &str) -> Vec<f32> {
        json_array_body(json, key)
            .split(',')
            .map(|s| s.trim().parse::<f32>().unwrap_or(f32::NAN))
            .collect()
    }

    fn json_scalar(json: &str, key: &str) -> f32 {
        let pat = format!("\"{key}\"");
        let start = json.find(&pat).unwrap_or_else(|| panic!("key {key} missing"));
        let rest = &json[start + pat.len()..];
        let after = rest.trim_start();
        let after = after.strip_prefix(':').unwrap_or(after).trim_start();
        let end = after
            .find(|c: char| c == ',' || c == '}' || c == '\n' || c.is_whitespace())
            .unwrap_or(after.len());
        after[..end]
            .parse::<f32>()
            .unwrap_or_else(|_| panic!("scalar for {key}"))
    }

    fn json_rows(json: &str, key: &str) -> Vec<Vec<f32>> {
        let body = json_array_body(json, key);
        let bytes = body.as_bytes();
        let mut rows = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'[' {
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() && bytes[j] != b']' {
                    j += 1;
                }
                let row = body[start..j]
                    .split(',')
                    .map(|s| s.trim().parse::<f32>().unwrap_or(f32::NAN))
                    .collect();
                rows.push(row);
                i = j + 1;
            } else {
                i += 1;
            }
        }
        rows
    }

    fn complex_amp(y: &[f32], freq: f64, i0: usize, i1: usize, sr: f64) -> (f64, f64) {
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for (k, &v) in y[i0..i1].iter().enumerate() {
            let phase = 2.0 * PI * freq * (i0 + k) as f64 / sr;
            let (s, c) = phase.sin_cos();
            let val = f64::from(v);
            re += val * c;
            im -= val * s;
        }
        let scale = 2.0 / (i1 - i0) as f64;
        (re * scale, im * scale)
    }

    fn cdiv(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
        let den = b.0 * b.0 + b.1 * b.1;
        ((a.0 * b.0 + a.1 * b.1) / den, (a.1 * b.0 - a.0 * b.1) / den)
    }

    fn cexp_rot(c: (f64, f64), theta: f64) -> (f64, f64) {
        let (s, co) = theta.sin_cos();
        (c.0 * co - c.1 * s, c.0 * s + c.1 * co)
    }

    fn wrap_deg(deg: f64) -> f64 {
        (deg + 180.0).rem_euclid(360.0) - 180.0
    }

    /// Complex gain of the mono path for a steady sine, raw (latency not removed).
    fn measure_gain(params: &ShaperParams, freq: f64, amp: f64) -> (f64, f64) {
        let fi = freq.round() as i64;
        let mut a = fi;
        let mut b = 48_000_i64;
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        let window = (48_000 / a) as usize;
        let warmup = 2048_usize;
        let n = warmup + window;
        let x = sine_f64(n, freq, amp, SR);
        let y = render_mono_at(params, &x, SR);
        let cy = complex_amp(&y, freq, warmup, n, SR);
        let cx = complex_amp(&x, freq, warmup, n, SR);
        cdiv(cy, cx)
    }

    fn base_params(mode: ShaperMode, drive: f32, mix: f32) -> ShaperParams {
        let p = ShaperParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p.set_plain(P::Drive.id(), f64::from(drive));
        p.set_plain(P::Mix.id(), f64::from(mix));
        p.set_plain(P::DcFilter.id(), 0.0);
        let m = match mode {
            ShaperMode::Hold => 0.0,
            ShaperMode::Mirror => 1.0,
            ShaperMode::Repeat => 2.0,
        };
        p.set_plain(P::LoopMode.id(), m);
        p
    }

    #[test]
    fn info_latency_and_defaults() {
        let info = Shaper::info();
        assert_eq!(info.name, "Shaper.T");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-shaper");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-shaper");
        let p = ShaperParams::default();
        assert_eq!(Shaper::latency(&Shaper::init(&p, SR)), LATENCY);
        assert!(p.drive.value().abs() < 1.0e-6);
        assert!((p.mix.value() - 100.0).abs() < 1.0e-6);
        assert!(p.dc_filter.value());
        assert!(!p.bypass.value());
        assert!(matches!(p.loop_mode.value(), ShaperMode::Hold));
    }

    #[test]
    fn static_dc_curves_match_reference() {
        let g_eff = f64::from(json_scalar(STATIC, "12_effective_ratio"));
        let drive12 = (20.0 * g_eff.log10()) as f32;
        for (key, mode, tol) in [
            ("Hold_d0", ShaperMode::Hold, 2.0e-5_f64),
            ("Hold_d12", ShaperMode::Hold, 5.0e-5),
            ("Mirror_d0", ShaperMode::Mirror, 2.0e-5),
            ("Mirror_d12", ShaperMode::Mirror, 2.0e-4),
            ("Repeat_d0", ShaperMode::Repeat, 2.0e-5),
            ("Repeat_d12", ShaperMode::Repeat, 2.0e-4),
        ] {
            let g = if key.ends_with("d0") { 1.0_f64 } else { g_eff };
            let drive = if key.ends_with("d0") { 0.0 } else { drive12 };
            let p = base_params(mode, drive, 100.0);
            let rows = json_rows(STATIC, key);
            assert!(!rows.is_empty(), "no rows for {key}");
            let n = 640_usize;
            for row in rows {
                let u = f64::from(row[0]);
                let y_ref = f64::from(row[1]);
                let x_val = (u / g) as f32;
                let x = vec![x_val; n];
                let y = render_mono_at(&p, &x, SR);
                let mean = y[512..608].iter().map(|&v| f64::from(v)).sum::<f64>() / 96.0;
                assert!(
                    (mean - y_ref).abs() < tol,
                    "{key} u={u}: model {mean:.8} ref {y_ref:.8} (tol {tol:e})"
                );
            }
        }
    }

    #[test]
    fn linear_response_matches_reference() {
        let rows = json_rows(LINEAR, "rows");
        let mut worst_wet_db = 0.0_f64;
        let mut worst_wet_deg = 0.0_f64;
        let mut worst_dry_db = 0.0_f64;
        let mut worst_dry_deg = 0.0_f64;
        let p_wet = base_params(ShaperMode::Hold, 0.0, 100.0);
        let p_dry = base_params(ShaperMode::Hold, 0.0, 0.0);
        for row in rows {
            let f = f64::from(row[0]);
            let wg = f64::from(row[1]);
            let wp = f64::from(row[2]);
            let dg = f64::from(row[3]);
            let dp = f64::from(row[4]);
            let theta = 2.0 * PI * f * f64::from(LATENCY) / SR;
            if f <= 21_000.0 {
                let (re, im) = measure_gain(&p_wet, f, 0.05);
                let rot = cexp_rot((re, im), theta);
                let gain_err = 20.0 * (rot.0.hypot(rot.1) / wg).log10();
                let phase = rot.1.atan2(rot.0).to_degrees();
                let phase_err = wrap_deg(phase - wp);
                worst_wet_db = worst_wet_db.max(gain_err.abs());
                worst_wet_deg = worst_wet_deg.max(phase_err.abs());
                assert!(
                    gain_err.abs() < 0.03 && phase_err.abs() < 0.6,
                    "wet {f} Hz: {gain_err:+.4} dB, {phase_err:+.3} deg"
                );
            }
            let (re, im) = measure_gain(&p_dry, f, 0.05);
            let rot = cexp_rot((re, im), theta);
            let gain_err = 20.0 * (rot.0.hypot(rot.1) / dg).log10();
            let phase = rot.1.atan2(rot.0).to_degrees();
            let phase_err = wrap_deg(phase - dp);
            worst_dry_db = worst_dry_db.max(gain_err.abs());
            worst_dry_deg = worst_dry_deg.max(phase_err.abs());
            assert!(
                gain_err.abs() < 0.02 && phase_err.abs() < 0.5,
                "dry {f} Hz: {gain_err:+.4} dB, {phase_err:+.3} deg"
            );
        }
        assert!(worst_wet_db > 0.0 && worst_wet_db < 0.02);
        assert!(worst_dry_db > 0.0 && worst_dry_db < 0.01);
        assert!(worst_wet_deg > 0.0 && worst_dry_deg > 0.0);
    }

    #[test]
    fn nonlinear_harmonics_match_reference() {
        let cases = json_object_body(NONLINEAR, "cases");
        let n_pre = 4096_usize;
        let n_seg = 12_000_usize;
        let n = n_pre + n_seg;
        for (cid, mag_tol, phase_tol, phase_split) in [
            ("hold_100_d12", 0.001_f64, 0.5_f64, 0_usize),
            ("hold_1k_d12", 0.004, 1.5, 5),
            ("mirror_100_d12", 0.001, 0.5, 0),
            ("mirror_1k_d12", 0.004, 1.5, 5),
            ("repeat_100_d12", 0.005, 0.5, 0),
            ("repeat_1k_d12", 0.04, 4.0, 0),
            ("hold_1k_d0_a05", 0.001, 0.5, 0),
        ] {
            let body = json_object_body(cases, cid);
            let mode_s = {
                let key = "\"mode\"";
                let start = body.find(key).unwrap_or_else(|| panic!("mode in {cid}"));
                let rest = &body[start + key.len()..];
                let q1 = rest.find('"').unwrap();
                let after = &rest[q1 + 1..];
                let q2 = after.find('"').unwrap();
                after[..q2].to_string()
            };
            let mode = match mode_s.as_str() {
                "Hold" => ShaperMode::Hold,
                "Mirror" => ShaperMode::Mirror,
                "Repeat" => ShaperMode::Repeat,
                other => panic!("unknown mode {other}"),
            };
            let f = f64::from(json_scalar(body, "f"));
            let amp = f64::from(json_scalar(body, "amp"));
            let drive = json_scalar(body, "drive");
            let p = base_params(mode, drive, 100.0);
            let x = sine_f64(n, f, amp, SR);
            let y = render_mono_at(&p, &x, SR);
            let h_body = json_object_body(body, "h");
            for k in 1..=9 {
                let key = k.to_string();
                let pat = format!("\"{key}\"");
                let Some(start) = h_body.find(&pat) else {
                    continue;
                };
                let rest = &h_body[start + pat.len()..];
                let open = rest.find('[').unwrap();
                let close = rest[open..].find(']').unwrap() + open;
                let nums: Vec<f64> = rest[open + 1..close]
                    .split(',')
                    .map(|s| s.trim().parse::<f64>().unwrap())
                    .collect();
                let (ref_re, ref_im) = (nums[0], nums[1]);
                let ref_amp = ref_re.hypot(ref_im);
                let cy = complex_amp(&y, k as f64 * f, n_pre, n, SR);
                let theta = 2.0 * PI * k as f64 * f * f64::from(LATENCY) / SR;
                let rot = cexp_rot(cy, theta);
                let our_amp = rot.0.hypot(rot.1);
                let mag_err = (our_amp - ref_amp).abs();
                assert!(
                    mag_err < mag_tol,
                    "{cid} h{k}: |model| {our_amp:.5} ref {ref_amp:.5} diff {mag_err:.5} (tol {mag_tol})"
                );
                if ref_amp >= 0.005 {
                    let our_phase = rot.1.atan2(rot.0).to_degrees();
                    let ref_phase = ref_im.atan2(ref_re).to_degrees();
                    let phase_err = wrap_deg(our_phase - ref_phase);
                    let tol = if phase_split > 0 && k > phase_split {
                        7.0
                    } else {
                        phase_tol
                    };
                    assert!(
                        phase_err.abs() < tol,
                        "{cid} h{k}: phase model {our_phase:+.2} ref {ref_phase:+.2} err {phase_err:+.2} deg (tol {tol})"
                    );
                }
            }
        }
    }

    #[test]
    fn dc_filter_matches_reference() {
        let rows = json_rows(FILTER, "rows");
        let p = base_params(ShaperMode::Hold, 0.0, 0.0);
        p.set_plain(P::DcFilter.id(), 1.0);
        for row in rows {
            let f = f64::from(row[0]);
            let g_on = f64::from(row[3]);
            let p_on = f64::from(row[4]);
            let (re, im) = measure_gain(&p, f, 0.05);
            let rot = cexp_rot((re, im), 2.0 * PI * f * f64::from(LATENCY) / SR);
            let gain = rot.0.hypot(rot.1);
            let phase = rot.1.atan2(rot.0).to_degrees();
            let gain_err = 20.0 * (gain / g_on).log10();
            let phase_err = wrap_deg(phase - p_on);
            assert!(
                gain_err.abs() < 0.03 && phase_err.abs() < 0.6,
                "dc_filter {f} Hz: model {gain:.6} ({phase:+.2} deg) ref {g_on:.6} ({p_on:+.2} deg)"
            );
        }
        // dc_filter applies to the post-mix output (wet path, mix 100, 20 Hz).
        let m = json_numbers(FILTER, "mix100_20hz");
        let p = base_params(ShaperMode::Hold, 0.0, 100.0);
        p.set_plain(P::DcFilter.id(), 1.0);
        let (re, im) = measure_gain(&p, 20.0, 0.05);
        let rot = cexp_rot((re, im), 2.0 * PI * 20.0 * f64::from(LATENCY) / SR);
        let gain = rot.0.hypot(rot.1);
        let phase = rot.1.atan2(rot.0).to_degrees();
        let gain_err = 20.0 * (gain / f64::from(m[0])).log10();
        let phase_err = wrap_deg(phase - f64::from(m[1]));
        assert!(
            gain_err.abs() < 0.03 && phase_err.abs() < 0.6,
            "mix100 20 Hz: model {gain:.6} ({phase:+.2}) ref {:.6} ({:+.2})",
            m[0],
            m[1]
        );
    }

    #[test]
    fn bypass_silence_and_mix_match_reference() {
        let want_bypass = json_scalar(BEHAVIOR, "bypass_max_diff");
        assert!(want_bypass < 1.0e-6);
        let n = 4800_usize;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / 48_000.0;
                (0.31 * (2.0 * PI * 997.0 * t).sin() + 0.12 * (2.0 * PI * 311.0 * t).sin())
                    as f32
            })
            .collect();
        let p = base_params(ShaperMode::Hold, 12.0, 100.0);
        p.set_plain(P::DcFilter.id(), 1.0);
        p.set_plain(P::Bypass.id(), 1.0);
        let y = render_mono_at(&p, &x, SR);
        let max_diff = y
            .iter()
            .zip(&x)
            .map(|(&a, &b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_diff < 1.0e-6, "bypass max diff {max_diff}");

        let silence = json_object_body(BEHAVIOR, "silence");
        for (mode, key) in [
            (ShaperMode::Hold, "Hold"),
            (ShaperMode::Mirror, "Mirror"),
            (ShaperMode::Repeat, "Repeat"),
        ] {
            let want = json_scalar(silence, key);
            assert!(want.abs() < 1.0e-6);
            let p = base_params(mode, 12.0, 100.0);
            let zeros = vec![0.0_f32; n];
            let y = render_mono_at(&p, &zeros, SR);
            let peak = y.iter().fold(0.0_f32, |m, &v| m.max(v.abs()));
            assert!(peak < 1.0e-6, "{key} silence output peak {peak}");
        }

        // Mix linearity on DC (amp 0.5, dc_filter off), drive 0 and 12 dB.
        let mixes = [0.0_f32, 25.0, 50.0, 75.0, 100.0];
        for (drive, key) in [(0.0_f32, "mix_dc_drive0"), (12.0_f32, "mix_dc_drive12")] {
            let want = json_numbers(BEHAVIOR, key);
            for (&k, &mix) in want.iter().zip(mixes.iter()) {
                let p = base_params(ShaperMode::Hold, drive, mix);
                let x = vec![0.5_f32; 640];
                let y = render_mono_at(&p, &x, SR);
                let mean = y[512..608].iter().map(|&v| f64::from(v)).sum::<f64>() / 96.0;
                assert!(
                    (mean - f64::from(k)).abs() < 1.0e-5,
                    "{key} mix {mix}: model {mean:.8} ref {k:.8}"
                );
            }
        }
    }

    #[test]
    fn stereo_channels_are_independent() {
        let n = 24_000_usize;
        let t = |i: usize| i as f64 / SR;
        let l: Vec<f32> = (0..n)
            .map(|i| (0.3 * (2.0 * PI * 1000.0 * t(i)).sin()) as f32)
            .collect();
        let zeros = vec![0.0_f32; n];
        let p = base_params(ShaperMode::Hold, 0.0, 100.0);
        let (yl, yr) = render_stereo_at(&p, &l, &zeros, SR);
        let mono = render_mono_at(&p, &l, SR);
        let right_peak = yr.iter().fold(0.0_f32, |m, &v| m.max(v.abs()));
        let left_diff = yl
            .iter()
            .zip(&mono)
            .map(|(&a, &b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        // Idle right channel only carries the static output bias through the wet path.
        assert!(right_peak < 2.0e-4, "right channel bleed {right_peak}");
        assert!(right_peak > 0.5 * B, "right channel should carry -B bias");
        assert!(left_diff < 1.0e-6, "stereo left vs mono {left_diff}");

        // Channel swap symmetry (Mirror, drive 12 dB).
        let a: Vec<f32> = (0..n)
            .map(|i| (0.4 * (2.0 * PI * 220.0 * t(i)).sin()) as f32)
            .collect();
        let b: Vec<f32> = (0..n)
            .map(|i| (0.25 * (2.0 * PI * 770.0 * t(i) + 0.4).sin()) as f32)
            .collect();
        let p = base_params(ShaperMode::Mirror, 12.0, 100.0);
        let (ab0, ab1) = render_stereo_at(&p, &a, &b, SR);
        let (ba0, ba1) = render_stereo_at(&p, &b, &a, SR);
        let swap = ab0
            .iter()
            .zip(&ba1)
            .map(|(&x, &y)| (x - y).abs())
            .chain(ab1.iter().zip(&ba0).map(|(&x, &y)| (x - y).abs()))
            .fold(0.0_f32, f32::max);
        assert!(swap < 1.0e-6, "channel swap diff {swap}");
    }

    #[test]
    fn gain_and_mix_smooth() {
        // Without snap_smoothers, a drive jump ramps instead of stepping.
        let p = ShaperParams::default();
        p.set_plain(P::Drive.id(), 0.0);
        p.snap_smoothers();
        p.set_plain(P::Drive.id(), 12.0);
        let n = 9600_usize;
        let x = sine_f64(n, 1000.0, 0.05, SR);
        let y = render_mono_impl(&p, &x, SR, false);
        let rms = |slice: &[f32]| -> f64 {
            (slice.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / slice.len() as f64)
                .sqrt()
        };
        let early = rms(&y[300..700]);
        let late = rms(&y[n - 1200..n - 200]);
        // Reference for the settled drive value.
        let ps = base_params(ShaperMode::Hold, 12.0, 100.0);
        let ys = render_mono_at(&ps, &x, SR);
        let settled = rms(&ys[n - 1200..n - 200]);
        // 0 dB drive: amp 0.05 -> rms 0.0354; +12 dB drive: peak 0.199 -> rms 0.141.
        assert!(
            early < 0.7 * settled,
            "early rms {early} should still be near 0 dB drive (settled {settled})"
        );
        assert!(late > 0.95 * settled, "late rms {late} should have ramped up");
        assert!(
            (late / settled - 1.0).abs() < 0.05,
            "late rms {late} vs settled {settled}"
        );

        // Mix ramps from dry to wet without stepping (drive 12 dB, amp 0.5 folds).
        let p = ShaperParams::default();
        p.set_plain(P::Drive.id(), 12.0);
        p.set_plain(P::Mix.id(), 0.0);
        p.set_plain(P::DcFilter.id(), 0.0);
        p.snap_smoothers();
        p.set_plain(P::Mix.id(), 100.0);
        let x = sine_f64(n, 1000.0, 0.5, SR);
        let y = render_mono_impl(&p, &x, SR, false);
        let y_dry = render_mono_at(&base_params(ShaperMode::Hold, 12.0, 0.0), &x, SR);
        let y_wet = render_mono_at(&base_params(ShaperMode::Hold, 12.0, 100.0), &x, SR);
        let diff_rms = |a: &[f32], b: &[f32]| -> f64 {
            (a.iter()
                .zip(b)
                .map(|(&u, &v)| f64::from(u - v).powi(2))
                .sum::<f64>()
                / a.len() as f64)
                .sqrt()
        };
        let early_dry = diff_rms(&y[110..210], &y_dry[110..210]);
        let early_wet = diff_rms(&y[110..210], &y_wet[110..210]);
        let late_wet = diff_rms(&y[n - 1200..n - 200], &y_wet[n - 1200..n - 200]);
        assert!(
            early_wet > 0.1 && early_dry < 0.5 * early_wet,
            "mix should start near dry: dry diff {early_dry}, wet diff {early_wet}"
        );
        assert!(late_wet < 0.01, "mix should converge to wet: diff {late_wet}");
    }
}
