//! Compressor.T (kHs Compressor reference): stereo-linked feed-forward compressor.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-compressor/`
//! (48 kHz, 1 kHz sine, pedalboard VST3 host, zero latency):
//! - static curve: `gain_dB = slope * (level_dB - threshold)` above threshold,
//!   `slope = 1 / ratio - 1` (`Inf:1` -> slope `-1`), gain 0 dB below threshold;
//!   threshold snaps to the reference's 0.03 dB stream (e.g. -6 -> -6.01 dB);
//! - makeup: `makeup_dB = 0.01 * makeup_percent * slope * threshold_dB`
//!   (a feed-forward auto-makeup: 100 % at threshold -6 dB / ratio 2 gives +3 dB,
//!   and it attenuates below threshold when threshold is positive);
//! - stereo link: one detector on `max(|L|, |R|)`, identical gain on both channels;
//! - detectors (fitted to the DC step responses, gains in dB):
//!   * Peak — asymmetric one-pole envelope follower on `|x|` (attack 2.75 ms,
//!     release 72.24 ms) feeding a gain-dB portamento (attack `1.747 * attack`
//!     ms, release `0.555 + 1.244 * release` ms); the follower averages the
//!     rectified waveform over its ~72 ms release, so a steady sine reads an
//!     effective level of ~0.9255 (reference 0.9255, triangles 0.833/0.834);
//!   * Fast — the same follower with instant attack and a 72.4 ms release, but a
//!     power-law gain portamento (attack `1.208 * attack^1.099` ms, release
//!     `3.133 + 1.183 * release` ms); steady waves compress against their actual
//!     peak (~0.999 for a sine, 0.766 for `0.5 sin + 0.5 sin 3x`, peak 0.770);
//!   * RMS — true RMS detector on `max(|L|, |R|)^2`: one-pole exponential
//!     average with a fixed 71 ms window, one gain-dB portamento (attack
//!     `0.5 + 1.65 * attack` ms, release `1.25 + 1.26 * release` ms); steady
//!     RMS is exact (0.7071 sine, 0.5774 triangle, 1.0 square) and the 71 ms
//!     window keeps 20 Hz ripple out (reference 0.706 for a 20 Hz sine);
//! - bypass is dry passthrough; silent blocks skip the DSP loop and decay the
//!   detector/gain states toward unity.
//!
//! Fit quality against `dynamics.json` (DC 0.3 <-> 1.0 step, ratio 29.9):
//! max error 0.10 dB (Peak), 0.14 dB (Fast), 0.08 dB (RMS); waveform modes
//! <= 0.04 dB; bursts <= 0.05 dB. Known approximations: the reference's exact
//! detector law is not identified (the open-loop rate in Fast is slightly
//! non-exponential, fitted with the power-law attack above); extreme parameter
//! corners can be off by ~0.2-0.3 dB (documented in NOTES.md).

use aura::prelude::*;
use dsp_core::{db_to_lin, flush_denormal, lin_to_db};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use CompressorParamsParamId as P;

#[derive(Debug, ParamEnum)]
pub enum CompMode {
    #[name = "RMS"]
    Rms,
    Peak,
    Fast,
}

#[derive(Params)]
pub struct CompressorParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Attack",
        range = "linear(1, 500)",
        default = 23.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub attack: FloatParam,
    #[param(
        id = 3,
        name = "Release",
        range = "linear(1, 500)",
        default = 23.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub release: FloatParam,
    #[param(id = 4, name = "Mode", default = 1)]
    pub mode: EnumParam<CompMode>,
    #[param(
        id = 5,
        name = "Ratio",
        range = "linear(1, 30)",
        default = 2.0,
        unit = "none",
        smooth = "exp(20)"
    )]
    pub ratio: FloatParam,
    #[param(
        id = 6,
        name = "Threshold",
        range = "linear(-40, 6)",
        default = -6.0,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub threshold: FloatParam,
    #[param(
        id = 7,
        name = "Makeup",
        range = "linear(0, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub makeup: FloatParam,
}

pub struct Compressor;

// Detector and gain-portamento constants (ms), fitted to the reference.
const PEAK_DET_ATT_MS: f32 = 2.75;
const PEAK_DET_REL_MS: f32 = 72.24;
const PEAK_GAIN_ATT: f32 = 1.747;
const PEAK_GAIN_REL_OFFSET: f32 = 0.555;
const PEAK_GAIN_REL: f32 = 1.244;

const FAST_DET_REL_MS: f32 = 72.4;
const FAST_GAIN_ATT: f32 = 1.208;
const FAST_GAIN_ATT_POW: f32 = 1.099;
const FAST_GAIN_REL_OFFSET: f32 = 3.133;
const FAST_GAIN_REL: f32 = 1.183;

const RMS_DET_MS: f32 = 71.0;
const RMS_GAIN_ATT_OFFSET: f32 = 0.5;
const RMS_GAIN_ATT: f32 = 1.65;
const RMS_GAIN_REL_OFFSET: f32 = 1.25;
const RMS_GAIN_REL: f32 = 1.26;

pub struct DspState {
    sample_rate: f32,
    /// Peak/Fast envelope follower on `|x|` (linear).
    det: f32,
    /// RMS detector: exponential average of `|x|^2`.
    rms_sq: f32,
    /// Gain portamento state in dB (negative = compression).
    g1: f32,
    silent_blocks: u32,
}

#[inline]
fn coef(tau_ms: f32, sr: f32) -> f32 {
    let tau_s = tau_ms.max(0.02) * 0.001;
    1.0 - (-1.0 / (tau_s * sr)).exp()
}

#[inline]
fn slope_for(ratio: f32) -> f32 {
    if ratio >= 29.95 {
        -1.0
    } else {
        1.0 / ratio.max(1.0) - 1.0
    }
}

impl DspState {
    fn new(sr: f32) -> Self {
        Self {
            sample_rate: sr,
            det: 0.0,
            rms_sq: 0.0,
            g1: 0.0,
            silent_blocks: 0,
        }
    }
}

impl PluginLogic for Compressor {
    type Params = CompressorParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Compressor.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-compressor",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-compressor";
        info.vst3_id = "com.bxtrxyxl.studio.khs-compressor";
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
        0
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

        // Input peak for the silence auto-bypass (raw input).
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }

        let bypass = params.bypass.value();

        // Totient check first so we never index an absent channel.
        if peak < 1.0e-20 {
            for _ in 0..n {
                let _ = params.attack.raw_smoothed_next();
                let _ = params.release.raw_smoothed_next();
                let _ = params.ratio.raw_smoothed_next();
                let _ = params.threshold.raw_smoothed_next();
                let _ = params.makeup.raw_smoothed_next();
            }
            let sr = state.sample_rate;
            let nf = i32::try_from(n).unwrap_or(i32::MAX);
            let mode = params.mode.value();
            let rel = params.release.value();
            match mode {
                CompMode::Rms => {
                    let cdet = coef(RMS_DET_MS, sr);
                    state.rms_sq *= (1.0 - cdet).powi(nf);
                    let cr = coef(RMS_GAIN_REL_OFFSET + RMS_GAIN_REL * rel, sr);
                    state.g1 *= (1.0 - cr).powi(nf);
                    state.det = 0.0;
                }
                CompMode::Peak | CompMode::Fast => {
                    let fast = matches!(mode, CompMode::Fast);
                    let cr_det = coef(
                        if fast { FAST_DET_REL_MS } else { PEAK_DET_REL_MS },
                        sr,
                    );
                    state.det *= (1.0 - cr_det).powi(nf);
                    let tau_r = if fast {
                        FAST_GAIN_REL_OFFSET + FAST_GAIN_REL * rel
                    } else {
                        PEAK_GAIN_REL_OFFSET + PEAK_GAIN_REL * rel
                    };
                    let cr = coef(tau_r, sr);
                    state.g1 *= (1.0 - cr).powi(nf);
                    state.rms_sq = 0.0;
                }
            }
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            state.silent_blocks = state.silent_blocks.saturating_add(1);
            return ProcessStatus::Continue;
        }
        state.silent_blocks = 0;

        let stereo = inputs >= 2 && outputs >= 2;
        let mono = !stereo && inputs >= 1 && outputs >= 1;
        if !stereo && !mono {
            for _ in 0..n {
                let _ = params.attack.raw_smoothed_next();
                let _ = params.release.raw_smoothed_next();
                let _ = params.ratio.raw_smoothed_next();
                let _ = params.threshold.raw_smoothed_next();
                let _ = params.makeup.raw_smoothed_next();
            }
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        let sr = state.sample_rate;
        let mode = params.mode.value();
        for i in 0..n {
            let attack = params.attack.raw_smoothed_next();
            let release = params.release.raw_smoothed_next();
            let ratio = params.ratio.raw_smoothed_next();
            let thr = params.threshold.raw_smoothed_next();
            let makeup = params.makeup.raw_smoothed_next();
            let slope = slope_for(ratio);
            let makeup_db = 0.01 * makeup * slope * thr;

            let (raw_l, raw_r, mag) = if stereo {
                let l = buffer.input(0)[i];
                let r = buffer.input(1)[i];
                (l, r, l.abs().max(r.abs()))
            } else {
                let l = buffer.input(0)[i];
                (l, 0.0, l.abs())
            };

            let comp_db = match mode {
                CompMode::Rms => {
                    let cdet = coef(RMS_DET_MS, sr);
                    state.rms_sq += (mag * mag - state.rms_sq) * cdet;
                    let level_db = if state.rms_sq > 1.0e-24 {
                        10.0 * state.rms_sq.log10()
                    } else {
                        -240.0
                    };
                    let target = if level_db > thr {
                        slope * (level_db - thr)
                    } else {
                        0.0
                    };
                    let ca = coef(RMS_GAIN_ATT_OFFSET + RMS_GAIN_ATT * attack, sr);
                    let cr = coef(RMS_GAIN_REL_OFFSET + RMS_GAIN_REL * release, sr);
                    if target < state.g1 {
                        state.g1 += (target - state.g1) * ca;
                    } else {
                        state.g1 += (target - state.g1) * cr;
                    }
                    state.g1
                }
                CompMode::Peak | CompMode::Fast => {
                    let fast = matches!(mode, CompMode::Fast);
                    let ca_det = if fast { 1.0 } else { coef(PEAK_DET_ATT_MS, sr) };
                    let cr_det = coef(
                        if fast { FAST_DET_REL_MS } else { PEAK_DET_REL_MS },
                        sr,
                    );
                    if mag > state.det {
                        state.det += (mag - state.det) * ca_det;
                    } else {
                        state.det += (mag - state.det) * cr_det;
                    }
                    let level_db = lin_to_db(state.det);
                    let target = if level_db > thr {
                        slope * (level_db - thr)
                    } else {
                        0.0
                    };
                    let (tau_a, tau_r) = if fast {
                        (
                            FAST_GAIN_ATT * attack.max(0.01).powf(FAST_GAIN_ATT_POW),
                            FAST_GAIN_REL_OFFSET + FAST_GAIN_REL * release,
                        )
                    } else {
                        (
                            PEAK_GAIN_ATT * attack,
                            PEAK_GAIN_REL_OFFSET + PEAK_GAIN_REL * release,
                        )
                    };
                    let ca = coef(tau_a, sr);
                    let cr = coef(tau_r, sr);
                    if target < state.g1 {
                        state.g1 += (target - state.g1) * ca;
                    } else {
                        state.g1 += (target - state.g1) * cr;
                    }
                    state.g1
                }
            };

            let g = db_to_lin(comp_db + makeup_db);
            if stereo {
                let (ol, or) = if bypass {
                    (raw_l, raw_r)
                } else {
                    (raw_l * g, raw_r * g)
                };
                buffer.output(0)[i] = flush_denormal(ol);
                buffer.output(1)[i] = flush_denormal(or);
            } else {
                let o = if bypass { raw_l } else { raw_l * g };
                buffer.output(0)[i] = flush_denormal(o);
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
                    ui.on_attack_changed(move |v| p.set_plain(P::Attack.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_release_changed(move |v| p.set_plain(P::Release.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mode_changed(move |v| p.set_plain(P::Mode.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_ratio_changed(move |v| p.set_plain(P::Ratio.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_threshold_changed(move |v| p.set_plain(P::Threshold.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_makeup_changed(move |v| p.set_plain(P::Makeup.id(), f64::from(v)));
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
                    let attack = g(P::Attack.id()) as f32;
                    if (attack - ui.get_p_attack()).abs() > 1.0e-3 {
                        ui.set_p_attack(attack);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let release = g(P::Release.id()) as f32;
                    if (release - ui.get_p_release()).abs() > 1.0e-3 {
                        ui.set_p_release(release);
                    }
                    let mode = g(P::Mode.id()).round() as i32;
                    if ui.get_p_mode() != mode {
                        ui.set_p_mode(mode);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let ratio = g(P::Ratio.id()) as f32;
                    if (ratio - ui.get_p_ratio()).abs() > 1.0e-3 {
                        ui.set_p_ratio(ratio);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let thr = g(P::Threshold.id()) as f32;
                    if (thr - ui.get_p_threshold()).abs() > 1.0e-3 {
                        ui.set_p_threshold(thr);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let makeup = g(P::Makeup.id()) as f32;
                    if (makeup - ui.get_p_makeup()).abs() > 1.0e-3 {
                        ui.set_p_makeup(makeup);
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
    unsafe { aura::clap::get_factory::<Compressor>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const STATIC: &str = include_str!("../../../../tools/analyzer/references/khs-compressor/static.json");
    const MODES: &str = include_str!("../../../../tools/analyzer/references/khs-compressor/modes.json");
    const DYNAMICS: &str = include_str!("../../../../tools/analyzer/references/khs-compressor/dynamics.json");
    const BURSTS: &str = include_str!("../../../../tools/analyzer/references/khs-compressor/bursts.json");
    const THR: f32 = -6.0;
    const SR: f64 = 48_000.0;

    fn render_at(params: &CompressorParams, l: &[f32], r: &[f32], sr: f64) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        let n = l.len();
        let in_buf = vec![l.to_vec(), r.to_vec()];
        let mut out_buf = vec![vec![0.0_f32; n]; 2];
        let in_refs: Vec<&[f32]> = in_buf.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out_buf.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Compressor::init(params, sr);
        Compressor::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Compressor::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    fn render(params: &CompressorParams, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
        render_at(params, l, r, SR)
    }

    fn json_numbers(json: &str, key: &str) -> Vec<f32> {
        let pat = format!("\"{key}\"");
        let start = json.find(&pat).unwrap_or_else(|| panic!("key {key} missing"));
        let rest = &json[start + pat.len()..];
        let open = rest.find('[').unwrap_or_else(|| panic!("array for {key}"));
        let close = rest[open..].find(']').unwrap() + open;
        rest[open + 1..close]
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

    fn sine(n: usize, freq: f32, amp: f32, sr: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * PI * freq * i as f32 / sr).sin())
            .collect()
    }

    fn ls_gain_db(x: &[f32], y: &[f32], i0: usize, i1: usize) -> f32 {
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for i in i0..i1 {
            num += f64::from(y[i]) * f64::from(x[i]);
            den += f64::from(x[i]) * f64::from(x[i]);
        }
        (20.0 * (num / den).abs().max(1.0e-12).log10()) as f32
    }

    fn steady_sine_gain(p: &CompressorParams, amp: f32) -> f32 {
        let n = 57_600;
        let s = sine(n, 1000.0, amp, 48_000.0);
        let (l, _) = render(p, &s, &s);
        ls_gain_db(&s, &l, 38_400, n)
    }

    fn base_params(mode: CompMode, attack: f32, release: f32, ratio: f32, thr: f32) -> CompressorParams {
        let p = CompressorParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p.set_plain(P::Attack.id(), f64::from(attack));
        p.set_plain(P::Release.id(), f64::from(release));
        p.set_plain(P::Ratio.id(), f64::from(ratio));
        p.set_plain(P::Threshold.id(), f64::from(thr));
        p.set_plain(P::Makeup.id(), 0.0);
        let mode_idx = match mode {
            CompMode::Rms => 0.0,
            CompMode::Peak => 1.0,
            CompMode::Fast => 2.0,
        };
        p.set_plain(P::Mode.id(), mode_idx);
        p
    }

    /// Waveforms in the exact order of `modes.json` ("waveforms").
    fn waveform(idx: usize, n: usize) -> Vec<f32> {
        let sr = 48_000.0_f32;
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f32 / sr;
            let v = match idx {
                0 => (2.0 * PI * 1000.0 * t).sin(),
                1 => (2.0 * PI * 100.0 * t).sin(),
                2 => (2.0 * PI * 20.0 * t).sin(),
                3 => {
                    let ph = 2.0 * PI * 1000.0 * t;
                    (2.0 / PI) * ph.sin().asin()
                }
                4 => {
                    let ph = 2.0 * PI * 100.0 * t;
                    (2.0 / PI) * ph.sin().asin()
                }
                5 => {
                    let s = (2.0 * PI * 1000.0 * t).sin();
                    if s > 0.0 { 1.0 } else if s < 0.0 { -1.0 } else { 0.0 }
                }
                6 => 2.0 * ((1000.0 * t).fract()) - 1.0,
                7 => (2.0 * PI * 1000.0 * t).sin().max(0.0),
                8 => if (1000.0 * t).fract() < 0.1 { 1.0 } else { 0.0 },
                9 => if (1000.0 * t).fract() < 0.5 { 1.0 } else { 0.0 },
                10 => 0.3 + 0.7 * (2.0 * PI * 1000.0 * t).sin(),
                11 => {
                    let ph = 2.0 * PI * 1000.0 * t;
                    0.5 * ph.sin() + 0.5 * (1.5 * ph).sin()
                }
                12 => {
                    let ph = 2.0 * PI * 1000.0 * t;
                    0.5 * ph.sin() + 0.5 * (3.0 * ph).sin()
                }
                13 => {
                    let ph = 2.0 * PI * 1000.0 * t;
                    0.5 * ph.sin() + 0.5 * (1.25 * ph).sin()
                }
                _ => 0.0,
            };
            out.push(v);
        }
        out
    }

    #[test]
    fn info_and_latency() {
        let info = Compressor::info();
        assert_eq!(info.name, "Compressor.T");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-compressor");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-compressor");
        let p = CompressorParams::default();
        assert_eq!(Compressor::latency(&Compressor::init(&p, SR)), 0);
    }

    #[test]
    fn static_curves_match_reference() {
        let amps = json_numbers(STATIC, "amps");
        for (key, ratio) in [
            ("gain_r1_5", 1.5_f32),
            ("gain_r2", 2.0),
            ("gain_r4", 4.0),
            ("gain_r10", 10.0),
            ("gain_r_inf", 30.0),
        ] {
            let want = json_numbers(STATIC, key);
            for (k, &amp) in amps.iter().enumerate() {
                let p = base_params(CompMode::Peak, 23.0, 23.0, ratio, THR);
                let got = steady_sine_gain(&p, amp);
                assert!(
                    (got - want[k]).abs() < 0.08,
                    "{key} amp {amp}: got {got} want {}",
                    want[k]
                );
            }
        }
        // ratio scan at amp 1.0 (999 = Inf:1)
        let ratios = json_numbers(STATIC, "ratio_scan");
        let want = json_numbers(STATIC, "gain_ratio_scan");
        for (k, &r) in ratios.iter().enumerate() {
            let p = base_params(CompMode::Peak, 23.0, 23.0, r.min(30.0), THR);
            let got = steady_sine_gain(&p, 1.0);
            assert!(
                (got - want[k]).abs() < 0.10,
                "ratio {r}: got {got} want {}",
                want[k]
            );
        }
        // threshold scan, ratio 4, amp 1.0
        let thrs = json_numbers(STATIC, "threshold_scan");
        let want = json_numbers(STATIC, "gain_threshold_scan");
        for (k, &thr) in thrs.iter().enumerate() {
            let p = base_params(CompMode::Peak, 23.0, 23.0, 4.0, thr);
            let got = steady_sine_gain(&p, 1.0);
            assert!(
                (got - want[k]).abs() < 0.12,
                "thr {thr}: got {got} want {}",
                want[k]
            );
        }
        // makeup: above threshold (thr -6, ratio 4, amp 1.0)
        let mk = json_numbers(STATIC, "makeup_steps");
        let want = json_numbers(STATIC, "makeup_above");
        for (k, &m) in mk.iter().enumerate() {
            let p = base_params(CompMode::Peak, 23.0, 23.0, 4.0, THR);
            p.set_plain(P::Makeup.id(), f64::from(m));
            let got = steady_sine_gain(&p, 1.0);
            assert!(
                (got - want[k]).abs() < 0.08,
                "makeup above {m}: got {got} want {}",
                want[k]
            );
        }
        // makeup below threshold (thr +6, ratio 2, amp 0.1)
        let want = json_numbers(STATIC, "makeup_below");
        for (k, &m) in mk.iter().enumerate() {
            let p = base_params(CompMode::Peak, 23.0, 23.0, 2.0, 6.0);
            p.set_plain(P::Makeup.id(), f64::from(m));
            let got = steady_sine_gain(&p, 0.1);
            assert!(
                (got - want[k]).abs() < 0.08,
                "makeup below {m}: got {got} want {}",
                want[k]
            );
        }
        let ratios = json_numbers(STATIC, "makeup_ratio_scan");
        let want = json_numbers(STATIC, "makeup_below_scan");
        for (k, &r) in ratios.iter().enumerate() {
            let p = base_params(CompMode::Peak, 23.0, 23.0, r, 6.0);
            p.set_plain(P::Makeup.id(), 100.0);
            let got = steady_sine_gain(&p, 0.1);
            assert!(
                (got - want[k]).abs() < 0.08,
                "makeup below ratio {r}: got {got} want {}",
                want[k]
            );
        }
    }

    #[test]
    fn waveform_modes_match_reference() {
        let n = 48_000;
        let i0 = 28_800;
        let slope = -0.5_f32;
        for (mode, key, tol) in [
            (CompMode::Peak, "peak_L", 0.08_f32),
            (CompMode::Fast, "fast_L", 0.08),
            (CompMode::Rms, "rms_L", 0.08),
        ] {
            let want_l = json_numbers(MODES, key);
            for (w, &l_ref) in want_l.iter().enumerate() {
                let x = waveform(w, n);
                let p = base_params(mode, 23.0, 23.0, 2.0, THR);
                let (y, _) = render(&p, &x, &x);
                let got = ls_gain_db(&x, &y, i0, n);
                let want = slope * (20.0 * l_ref.max(1.0e-9).log10() - THR);
                assert!(
                    (got - want).abs() < tol,
                    "{key} waveform {w}: got {got:.3} dB want {want:.3} dB (L {l_ref})"
                );
            }
        }
    }

    #[test]
    fn dc_dynamics_match_reference() {
        let t_ms = json_numbers(DYNAMICS, "t_ms");
        let ratio = 29.9_f32;
        let pre = 0.5_f64;
        let dur = 1.4_f64;
        let n = ((pre + dur) * SR) as usize;
        let s = (pre * SR) as usize;
        let mut cases: Vec<(String, CompMode, f32, f32, f32, f32, f32)> = Vec::new();
        for a in [1.0_f32, 5.0, 23.0, 100.0] {
            cases.push((format!("peak_att_{}", a as i32), CompMode::Peak, a, 23.0, 0.3, 1.0, 0.2));
        }
        for r in [1.0_f32, 5.0, 23.0, 100.0] {
            cases.push((format!("peak_rel_{}", r as i32), CompMode::Peak, 23.0, r, 1.0, 0.3, 0.2));
        }
        for a in [1.0_f32, 23.0, 100.0] {
            cases.push((format!("rms_att_{}", a as i32), CompMode::Rms, a, 23.0, 0.3, 1.0, 0.2));
        }
        for r in [1.0_f32, 23.0, 100.0] {
            cases.push((format!("rms_rel_{}", r as i32), CompMode::Rms, 23.0, r, 1.0, 0.3, 0.2));
        }
        for a in [1.0_f32, 5.0, 23.0, 50.0] {
            cases.push((format!("fast_att_{}", a as i32), CompMode::Fast, a, 23.0, 0.3, 1.0, 0.3));
        }
        cases.push(("fast_rel_23".to_string(), CompMode::Fast, 23.0, 23.0, 1.0, 0.3, 0.3));

        for (key, mode, att, rel, lv0, lv1, tol) in cases {
            let want = json_numbers(DYNAMICS, &key);
            let p = base_params(mode, att, rel, ratio, THR);
            let mut x = vec![lv0; n];
            x[s..].fill(lv1);
            let (y, _) = render(&p, &x, &x);
            for (k, &t) in t_ms.iter().enumerate() {
                let i = s + (t * 0.001 * 48_000.0).round() as usize;
                let i = i.min(n - 1);
                let got = 20.0 * (y[i] / x[i]).abs().max(1.0e-12).log10();
                assert!(
                    (got - want[k]).abs() < tol,
                    "{key} at {t} ms: got {got:.3} dB want {:.3} dB",
                    want[k]
                );
            }
        }
    }

    #[test]
    fn bursts_match_reference() {
        let ms_list = json_numbers(BURSTS, "burst_ms");
        let pre = 0.5_f64;
        let n = ((pre + 0.2) * SR) as usize;
        let i0 = (pre * SR) as usize;
        for (mode, key, tol) in [
            (CompMode::Peak, "peak_db", 0.12_f32),
            (CompMode::Fast, "fast_db", 0.12),
            (CompMode::Rms, "rms_db", 0.12),
        ] {
            let want = json_numbers(BURSTS, key);
            for (k, &ms) in ms_list.iter().enumerate() {
                let mut x = vec![0.0_f32; n];
                let nb = (ms * 0.001 * 48_000.0).round() as usize;
                for j in 0..nb {
                    x[i0 + j] = (2.0 * PI * 1000.0 * j as f32 / 48_000.0).sin();
                }
                let p = base_params(mode, 23.0, 23.0, 2.0, THR);
                let (y, _) = render(&p, &x, &x);
                let got = ls_gain_db(&x, &y, i0, i0 + nb);
                assert!(
                    (got - want[k]).abs() < tol,
                    "{key} burst {ms} ms: got {got:.3} dB want {:.3} dB",
                    want[k]
                );
            }
        }
    }

    #[test]
    fn stereo_link_and_makeup() {
        let want_l = json_scalar(STATIC, "stereo_gain_l");
        let want_r = json_scalar(STATIC, "stereo_gain_r");
        let n = 57_600;
        let l = sine(n, 1000.0, 1.0, 48_000.0);
        let r = sine(n, 1000.0, 0.3, 48_000.0);
        let p = base_params(CompMode::Peak, 23.0, 23.0, 4.0, THR);
        let (yl, yr) = render(&p, &l, &r);
        let gl = ls_gain_db(&l, &yl, 38_400, n);
        let gr = ls_gain_db(&r, &yr, 38_400, n);
        assert!((gl - want_l).abs() < 0.08, "stereo L got {gl} want {want_l}");
        assert!((gr - want_r).abs() < 0.08, "stereo R got {gr} want {want_r}");
        assert!((gl - gr).abs() < 1.0e-4, "linked gains differ: {gl} vs {gr}");

        // L loud, R silent: gain follows max(|L|,|R|), R stays silent (no bleed).
        let silence = vec![0.0_f32; n];
        let (yl, yr) = render(&p, &l, &silence);
        let gl = ls_gain_db(&l, &yl, 38_400, n);
        assert!((gl - want_l).abs() < 0.08, "L-only gain {gl}");
        let r_peak = yr.iter().fold(0.0_f32, |a, &v| a.max(v.abs()));
        assert!(r_peak < 1.0e-6, "right channel bleed {r_peak}");
    }

    #[test]
    fn bypass_is_dry_and_silence_is_safe() {
        let n = 48_000;
        let x = sine(n, 1000.0, 0.8, 48_000.0);
        let p = base_params(CompMode::Peak, 23.0, 23.0, 4.0, THR);
        p.set_plain(P::Bypass.id(), 1.0);
        let (y, yr) = render(&p, &x, &x);
        for i in 0..n {
            assert!((y[i] - x[i]).abs() < 1.0e-6, "bypass sample {i}");
            assert!((yr[i] - x[i]).abs() < 1.0e-6);
        }

        // Silence in -> exact zeros, then a loud sine still compresses normally.
        p.set_plain(P::Bypass.id(), 0.0);
        let mut buf = vec![0.0_f32; 24_000];
        buf.extend_from_slice(&x);
        let (y, _) = render(&p, &buf, &buf);
        assert!(y[..24_000].iter().all(|&v| v == 0.0));
        let tail = &y[24_000..];
        let gl = ls_gain_db(&x, tail, 24_000, 48_000);
        assert!(gl < -1.0 && gl > -6.0, "post-silence gain {gl}");
        assert!(tail.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn sample_rate_independent_static_gain() {
        // Ratio 4 / thr -6 / amp 1.0 Peak: gain must not depend on sample rate.
        for sr in [44_100.0_f64, 96_000.0] {
            let p = base_params(CompMode::Peak, 23.0, 23.0, 4.0, THR);
            let n = (sr * 1.2) as usize;
            let s = sine(n, 1000.0, 1.0, sr as f32);
            let (y, _) = render_at(&p, &s, &s, sr);
            let i0 = (sr * 0.8) as usize;
            let got = ls_gain_db(&s, &y, i0, n);
            assert!((got - -3.9976).abs() < 0.12, "sr {sr}: gain {got}");
        }
    }
}
