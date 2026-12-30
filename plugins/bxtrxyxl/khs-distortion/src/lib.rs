//! kHs Distortion reference: six shaper types, drive, bias, spread, dynamics,
//! optional DC blocker, dry/wet mix. Nonlinear stages run 4x oversampled
//! (polyphase half-band FIR cascade from `dsp-core`) to keep aliasing down.
//!
//! Reference measurements (`tools/analyzer/references/khs-distortion/`, 48 kHz,
//! 1 kHz sine at amp 0.25, drive sweep, dynamics 50 %):
//! - Overdrive 1 kHz fundamental: −6 dB → 0.1239, 0 dB → 0.2401, +6 dB → 0.4313,
//!   +12 dB → 0.6415, +20 dB → 0.7630 (fits `tanh(1.62·x) / 1.62` with
//!   `x = in · 10^(drive/20)` within ~1.5 %);
//! - Saturate at +12 dB → 0.7617 ≈ `tanh(x)`;
//! - Hard Clip → bounded ±1; Quantize → 2-bit mid-tread quantizer (grid 0.5);
//!   the reference Quantize mode is sample-rate-reduction-like and is only
//!   approximated by this clean 2-bit model;
//! - bias adds even harmonics when the DC blocker is off; `mix` is dry/wet.

use aura::prelude::*;
use dsp_core::{
    DcBlocker, DelayLine, Oversampler, flush_denormal, foldback, hard_clip, quantize_bits,
    sine_shape,
};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use DistortionParamsParamId as P;

#[derive(Debug, ParamEnum)]
pub enum DistortionType {
    Overdrive,
    Saturate,
    Foldback,
    Sine,
    #[name = "Hard Clip"]
    HardClip,
    Quantize,
}

#[derive(Params)]
pub struct DistortionParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Drive",
        range = "linear(-6.02, 20)",
        default = 6.02,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub drive: FloatParam,
    #[param(
        id = 3,
        name = "Bias",
        range = "linear(-100, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub bias: FloatParam,
    #[param(
        id = 4,
        name = "Spread",
        range = "linear(0, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub spread: FloatParam,
    #[param(id = 5, name = "Type", default = 0)]
    pub kind: EnumParam<DistortionType>,
    #[param(
        id = 6,
        name = "Dynamics",
        range = "linear(0, 100)",
        default = 50.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub dynamics: FloatParam,
    #[param(
        id = 7,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
    #[param(id = 8, name = "DC Filter", default = true)]
    pub dc_filter: BoolParam,
}

pub struct KhsDistortion;

const OVERSAMPLE: u8 = 4;
/// Spread: maximum modulated-delay time at 100 % (seconds).
const SPREAD_MAX_DELAY_S: f32 = 0.0012;
/// Spread LFO rate (Hz).
const SPREAD_LFO_HZ: f32 = 0.35;

struct ChannelState {
    os: Oversampler,
    dc: DcBlocker,
    env: f32,
    delay: DelayLine,
}

impl ChannelState {
    fn new(sample_rate: f32) -> Self {
        let max_delay = ((sample_rate * (SPREAD_MAX_DELAY_S + 0.0005)).ceil() as usize).max(8);
        Self {
            os: Oversampler::new(OVERSAMPLE),
            dc: DcBlocker::new(sample_rate, 12.0),
            env: 0.0,
            delay: DelayLine::new(max_delay),
        }
    }

    fn reset(&mut self, sample_rate: f32) {
        *self = Self::new(sample_rate);
    }
}

pub struct DspState {
    sample_rate: f32,
    channels: [ChannelState; 2],
    attack_coeff: f32,
    release_coeff: f32,
    lfo_phase: f32,
    lfo_inc: f32,
}

#[inline]
fn shape(kind: DistortionType, x: f32) -> f32 {
    match kind {
        DistortionType::Overdrive => {
            // Scaled tanh fitted to the reference drive sweep (k ≈ 1.62):
            // within ~1.5 % across −6…+20 dB at 1 kHz / amp 0.25.
            const K: f32 = 1.62;
            (K * x).tanh() / K
        }
        DistortionType::Saturate => x.tanh(),
        DistortionType::Foldback => foldback(x),
        DistortionType::Sine => sine_shape(x),
        DistortionType::HardClip => hard_clip(x),
        DistortionType::Quantize => quantize_bits(x, 2.0),
    }
}

impl PluginLogic for KhsDistortion {
    type Params = DistortionParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Distortion.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-distortion",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-distortion";
        info.vst3_id = "com.bxtrxyxl.studio.khs-distortion";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_params: &Self::Params, sample_rate: f64) -> Self::DspState {
        let sr = sample_rate as f32;
        Self::DspState {
            sample_rate: sr,
            channels: [ChannelState::new(sr), ChannelState::new(sr)],
            attack_coeff: 1.0 - (-1.0 / (sr * 0.005)).exp(),
            release_coeff: 1.0 - (-1.0 / (sr * 0.080)).exp(),
            lfo_phase: 0.0,
            lfo_inc: SPREAD_LFO_HZ / sr.max(1.0),
        }
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, config: &AudioConfig) {
        let sr = config.sample_rate as f32;
        state.sample_rate = sr;
        for ch in &mut state.channels {
            ch.reset(sr);
        }
        state.attack_coeff = 1.0 - (-1.0 / (sr * 0.005)).exp();
        state.release_coeff = 1.0 - (-1.0 / (sr * 0.080)).exp();
        state.lfo_phase = 0.0;
        state.lfo_inc = SPREAD_LFO_HZ / sr.max(1.0);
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
        let bypass = params.bypass.value();
        let kind = params.kind.value();
        let dc_on = params.dc_filter.value();

        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }
        let bias_now = params.bias.raw_smoothed_current();
        let env_peak = state.channels[0].env.max(state.channels[1].env);
        // Silence auto-bypass: with no input, no bias and a decayed envelope the
        // shaper output is zero; skip the oversampled path.
        if bypass || inputs == 0 || (peak < 1.0e-20 && bias_now.abs() < 1.0e-4 && env_peak < 1.0e-5) {
            for _ in 0..n {
                let _ = params.drive.raw_smoothed_next();
                let _ = params.bias.raw_smoothed_next();
                let _ = params.spread.raw_smoothed_next();
                let _ = params.dynamics.raw_smoothed_next();
                let _ = params.mix.raw_smoothed_next();
            }
            if peak < 1.0e-20 {
                for ch in &mut state.channels {
                    ch.env = 0.0;
                    ch.dc.reset();
                    ch.os.reset();
                }
            }
            for c in 0..outputs {
                if c < inputs {
                    for i in 0..n {
                        let x = buffer.input(c)[i];
                        buffer.output(c)[i] = x;
                    }
                } else {
                    buffer.output(c)[..n].fill(0.0);
                }
            }
            return ProcessStatus::Continue;
        }

        let active_in = inputs.min(2);
        let active_out = outputs.min(2);
        let lfo_inc = state.lfo_inc;
        let att = state.attack_coeff;
        let rel = state.release_coeff;
        let sr = state.sample_rate.max(1.0);

        for i in 0..n {
            let drive_db = params.drive.raw_smoothed_next();
            let bias = params.bias.raw_smoothed_next() * 0.01; // -1..1
            let spread = (params.spread.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);
            let dynamics = params.dynamics.raw_smoothed_next() * 0.01;
            let mix = (params.mix.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);
            let drive_gain = 10.0_f32.powf(drive_db / 20.0);
            let dyn_bias = (dynamics - 0.5) * 2.0; // 0 at the default 50 %

            let lfo_phase = state.lfo_phase;
            state.lfo_phase += lfo_inc;
            if state.lfo_phase >= 1.0 {
                state.lfo_phase -= 1.0;
            }
            let lfo_l = (std::f32::consts::TAU * lfo_phase).sin();
            let lfo_r = -lfo_l;
            let delay_l = spread * SPREAD_MAX_DELAY_S * (0.5 + 0.5 * lfo_l) * sr;
            let delay_r = spread * SPREAD_MAX_DELAY_S * (0.5 + 0.5 * lfo_r) * sr;

            let mut outs = [0.0_f32; 2];
            for c in 0..active_in.min(active_out) {
                let x = buffer.input(c)[i];
                let ch = &mut state.channels[c];

                // Envelope follower (5 ms attack / 80 ms release) for dynamics.
                let level = x.abs();
                let coeff = if level > ch.env { att } else { rel };
                ch.env += (level - ch.env) * coeff;
                if ch.env.abs() < 1.0e-25 {
                    ch.env = 0.0;
                }
                let env_norm = ch.env / (1.0 + ch.env);
                // Max drive is +20 dB = 10x; allow the full range (dynamics may
                // trim up to 35 % around the neutral 50 % setting).
                let drive_eff = (drive_gain * (1.0 - 0.35 * dyn_bias * env_norm)).clamp(0.25, 10.0);

                // Pre-drive + bias, 4x oversampled shaper.
                let pre = x * drive_eff + bias * 0.5;
                let mut wet = ch.os.process_sample(pre, |v| shape(kind, v));

                if dc_on {
                    wet = ch.dc.process(wet);
                } else {
                    ch.dc.reset();
                }

                let mut y = x + (wet - x) * mix;
                if spread > 0.0 {
                    ch.delay.push(y);
                    let d = if c == 0 { delay_l } else { delay_r };
                    y = ch.delay.read_linear(d);
                }
                outs[c] = flush_denormal(y);
            }

            for c in 0..active_in.min(active_out) {
                buffer.output(c)[i] = outs[c];
            }
        }
        // Mono in / stereo out: duplicate the processed channel.
        if active_in.min(active_out) == 1 && outputs >= 2 {
            for i in 0..n {
                let y = buffer.output(0)[i];
                buffer.output(1)[i] = y;
            }
        }
        // Outputs beyond the modelled stereo pair stay silent.
        for c in active_out..outputs {
            buffer.output(c)[..n].fill(0.0);
        }
        ProcessStatus::Continue
    }

    #[cfg(feature = "backend-wgpu")]
    fn editor(params: std::sync::Arc<Self::Params>) -> Option<Box<dyn Editor>> {
        use aura_editor::typed::LxSlintEditor;
        use aura_editor::ui_zoom::{UiZoom, apply_ui_zoom};

        let zoom = UiZoom::new(720, 298);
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
                    ui.on_bias_changed(move |v| p.set_plain(P::Bias.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_spread_changed(move |v| p.set_plain(P::Spread.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_dynamics_changed(move |v| p.set_plain(P::Dynamics.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_dc_changed(move |v| p.set_plain(P::DcFilter.id(), if v { 1.0 } else { 0.0 }));
                    let p = ctx.params.clone();
                    ui.on_type_changed(move |v| p.set_plain(P::Kind.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_bypass_changed(move |v| p.set_plain(P::Bypass.id(), if v { 1.0 } else { 0.0 }));
                    let zoom = build_zoom.clone();
                    let ctx_scale = ctx.clone();
                    ui.on_scale_changed(move |percent| {
                        let percent = u32::try_from(percent).unwrap_or(100);
                        apply_ui_zoom(&zoom, |w, h| ctx_scale.request_resize(w, h), percent);
                    });
                    ui
                },
                move |ui, ctx| {
                    let g = |id| ctx.params.get_plain(id).unwrap_or(0.0);
                    let bypass = g(P::Bypass.id()) > 0.5;
                    if ui.get_p_bypass() != bypass {
                        ui.set_p_bypass(bypass);
                    }
                    let dc = g(P::DcFilter.id()) > 0.5;
                    if ui.get_p_dc() != dc {
                        ui.set_p_dc(dc);
                    }
                    let scale_step = match sync_zoom.percent() {
                        75 => 0.0,
                        125 => 2.0,
                        _ => 1.0,
                    };
                    if (ui.get_p_scale_step() - scale_step).abs() > 0.001 {
                        ui.set_p_scale_step(scale_step);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let set = |cur: f32, v: f64, eps: f32, setter: &dyn Fn(f32)| {
                        let v = v as f32;
                        if (v - cur).abs() > eps {
                            setter(v);
                        }
                    };
                    set(ui.get_p_drive(), g(P::Drive.id()), 0.005, &|v| ui.set_p_drive(v));
                    set(ui.get_p_bias(), g(P::Bias.id()), 0.05, &|v| ui.set_p_bias(v));
                    set(ui.get_p_spread(), g(P::Spread.id()), 0.05, &|v| ui.set_p_spread(v));
                    set(ui.get_p_dynamics(), g(P::Dynamics.id()), 0.05, &|v| ui.set_p_dynamics(v));
                    set(ui.get_p_mix(), g(P::Mix.id()), 0.05, &|v| ui.set_p_mix(v));
                    let kind = g(P::Kind.id()).round() as i32;
                    if ui.get_p_type() != kind {
                        ui.set_p_type(kind);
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
    unsafe { aura::clap::get_factory::<KhsDistortion>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(params: &DistortionParams, input: &[f32]) -> Vec<f32> {
        let n = input.len();
        let in_buf = vec![input.to_vec(), input.to_vec()];
        let mut out_buf = vec![vec![0.0_f32; n]; 2];
        let in_refs: Vec<&[f32]> = in_buf.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out_buf.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(48_000.0, n);
        let mut state = KhsDistortion::init(params, 48_000.0);
        KhsDistortion::reset(&mut state, params, &AudioConfig::new(48_000.0, n));
        let _ = KhsDistortion::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn sine(n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin())
            .collect()
    }

    fn fundamental(x: &[f32]) -> f32 {
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &v) in x.iter().enumerate() {
            let ph = 2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48_000.0;
            re += f64::from(v) * ph.cos();
            im -= f64::from(v) * ph.sin();
        }
        2.0 * ((re * re + im * im).sqrt() / x.len() as f64) as f32
    }

    #[test]
    fn overdrive_drive_sweep_matches_reference() {
        // Reference: drive −6 → 0.1239, 0 → 0.2401, +6 → 0.4313, +12 → 0.6415, +20 → 0.7630.
        let s = sine(24_000, 0.25);
        for (drive, want) in [(-6.02, 0.1239), (0.0, 0.2401), (6.02, 0.4313), (12.0, 0.6415), (20.0, 0.7630)] {
            let p = DistortionParams::default();
            p.set_plain(2, drive);
            p.snap_smoothers();
            let out = render(&p, &s);
            let got = fundamental(&out[16_000..]);
            assert!(
                (got - want).abs() < want * 0.10 + 0.01,
                "drive {drive} dB: got {got}, want {want}"
            );
        }
    }

    #[test]
    fn shaper_types_behave() {
        let s = sine(24_000, 0.25);
        // Hard clip: bounded ±1.
        let p = DistortionParams::default();
        p.set_plain(5, 4.0);
        p.set_plain(2, 20.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        assert!(out[16_000..].iter().all(|v| v.abs() <= 1.02), "hard clip leaked");
        // Saturate at +12 dB ≈ tanh → reference 0.7617.
        p.set_plain(5, 1.0);
        p.set_plain(2, 12.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        let got = fundamental(&out[16_000..]);
        assert!((got - 0.7617).abs() < 0.08, "saturate got {got}");
        // Quantize at +6.02 dB drive (2x): the ±0.5 sine crosses the 2-bit grid
        // threshold, so the ±0.5 output is a square-ish wave → fundamental ≈ 0.6.
        p.set_plain(5, 5.0);
        p.set_plain(2, 6.02);
        p.snap_smoothers();
        let out = render(&p, &s);
        let steady = &out[16_000..];
        let got = fundamental(steady);
        assert!(got > 0.45 && got < 0.75, "quantize fundamental {got}");
        let peak = steady.iter().fold(0.0_f32, |m, v| m.max(v.abs()));
        // 4x oversampling + half-band decimation rings slightly on the steps.
        assert!((peak - 0.5).abs() < 0.06, "quantize peak {peak}");
    }

    #[test]
    fn bypass_and_mix_zero_are_dry() {
        let s = sine(4800, 0.4);
        let p = DistortionParams::default();
        p.set_plain(7, 0.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        for i in 0..4800 {
            assert!((out[i] - s[i]).abs() < 1.0e-6, "mix 0 not dry at {i}");
        }
        p.set_plain(7, 100.0);
        p.set_plain(1, 1.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        for i in 0..4800 {
            assert!((out[i] - s[i]).abs() < 1.0e-6, "bypass not dry at {i}");
        }
    }

    #[test]
    fn dc_filter_removes_bias_offset() {
        // Silence with +50 % bias: without DC filter the output has a DC offset,
        // with DC filter it settles to ~0.
        let z = vec![0.0_f32; 24_000];
        let p = DistortionParams::default();
        p.set_plain(3, 50.0);
        p.set_plain(8, 0.0);
        p.snap_smoothers();
        let out = render(&p, &z);
        let mean_off: f32 = out[16_000..].iter().sum::<f32>() / 8000.0;
        assert!(mean_off.abs() > 0.05, "expected DC offset, got {mean_off}");
        p.set_plain(8, 1.0);
        p.snap_smoothers();
        let out = render(&p, &z);
        let mean_on: f32 = out[16_000..].iter().sum::<f32>() / 8000.0;
        assert!(mean_on.abs() < 0.01, "DC filter left offset {mean_on}");
    }

    #[test]
    fn bias_creates_even_harmonics_when_dc_filter_off() {
        let s = sine(24_000, 0.25);
        let p = DistortionParams::default();
        p.set_plain(3, 50.0);
        p.set_plain(8, 0.0);
        p.set_plain(2, 6.02);
        p.snap_smoothers();
        let out = render(&p, &s);
        let steady = &out[16_000..];
        let h2 = {
            let (mut re, mut im) = (0.0_f64, 0.0_f64);
            for (i, &v) in steady.iter().enumerate() {
                let ph = 2.0 * std::f64::consts::PI * 2000.0 * i as f64 / 48_000.0;
                re += f64::from(v) * ph.cos();
                im -= f64::from(v) * ph.sin();
            }
            2.0 * ((re * re + im * im).sqrt() / steady.len() as f64) as f32
        };
        assert!(h2 > 0.005, "2 kHz harmonic too small: {h2}");
    }
}
