//! Air.T (Slate Digital Fresh Air reference): two-band dynamic "air" EQ.
//!
//! Black-box model recovered from `tools/analyzer/references/fresh-air/`
//! (`tools/analyzer/freshair_refs.py`, 48 kHz pedalboard VST3 host, raw
//! parameters):
//! - Controls: Mid Air and High Air 0..100 % (raw 0..1 knob), Trim -12..0 dB
//!   (reference raw 0..1 mapped linearly to dB by `12 * (raw - 1)`), Bypass
//!   (true bit-exact bypass). Reported latency 0.
//! - Each band is a 64-tap zero-sum FIR kernel
//!   `k_b(knob) = G0_b(knob) * delta + a_b(knob) * E1_b`, where `G0_b` and
//!   `a_b` are tabulated on a 17-point knob grid (`kernels.rs`, Catmull-Rom
//!   interpolation) and `E1_b` is a fixed 64-tap air shape (rank-1 fit
//!   residual < 2e-7). With `base = G0_m + G0_h - G0_BASE` the static path is
//!   `y = G_trim * (base * x + g_m * a_m * E1_m(x) + g_h * a_h * E1_h(x))`.
//! - Detector: per channel `d_b = E1_b(x) / |H_E1_b(12 kHz)|`; stereo link is
//!   a per-sample MAX over channels. Mid uses a peak follower on `|d|`
//!   (attack 5.6953125e-6 s, release 0.07 s), calibrated by `CN_MID`, and
//!   compresses above -29.46 dB with ratio 0.7521 (dB-domain smoothing:
//!   attack 5.6953125e-6 s, release 0.0468 s). High uses a one-pole RMS
//!   square filter (`tau = 0.008858`), `cn = 1/sqrt(2)`, threshold -37.85 dB
//!   ratio 0.75 plus a second slope 0.188 above `T2(knob)` (knob-dependent
//!   breakpoint from -8.05 dB at knob <= 0.125 down to -44 dB at knob 1),
//!   dB smoothing attack 0.003277 s / release 0.118104 s. Gain is
//!   `2^(-rs * ln(10)/20/ln(2))`.
//! - Other sample rates: host-rate kernels are fitted offline (LS) to the
//!   48 kHz E1 DTFT (`SR_KERNELS`); unknown rates use the nearest table rate.
//! - Bypass copies the input bit-exactly, advances the parameter smoothers by
//!   the block length and leaves the filter history and detectors untouched.
//! - Silence fast path: when the raw input peak is below 1e-20 the first
//!   `taps` samples still run the full DSP (FIR tail flush); the remaining
//!   samples skip both FIRs and the static table lookups and run only the
//!   detector dynamics (so release trajectories stay exact) with zero output.
//!
//! Approximations (see NOTES.md): AURA `exp(20)` parameter smoothing replaces
//! the reference's one-block linear parameter ramp; the detector sidechain
//! uses `E1 / |H_E1(12 kHz)|` which crosses the high-band knee slightly
//! earlier around 3 kHz than the reference; unknown host sample rates fall
//! back to the nearest tabulated kernel.

use aura::prelude::*;
use dsp_core::flush_denormal;

mod kernels;
use kernels::*;

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use AirParamsParamId as P;

/// Output gain with both knobs at 0 and trim at 0 dB (reference 1.002375).
const G0_BASE: f64 = 1.002_374_920_062_720_8;
/// Magnitude of the 48 kHz E1 shapes at the detector reference frequency 12 kHz.
const HMAG_MID: f64 = 3.637_062_783_712_049;
const HMAG_HIGH: f64 = 11.300_834_747_278_943;
/// Mid peak detector calibration (steady peak follower of a 12 kHz sine).
const CN_MID: f64 = 0.955_233_120_945_764_3;
/// High RMS detector calibration (`1/sqrt(2)`, sine RMS).
const CN_HIGH: f64 = std::f64::consts::FRAC_1_SQRT_2;
/// `20 / ln(2)`: log2 -> dB.
const LN2DB: f64 = 6.020_599_913_279_624;
/// `ln(10) / 20 / ln(2)`: dB -> exponent base 2.
const DB_PER_NEPER: f64 = 0.166_096_404_744_368_12;

const TAU_MID_FAST: f64 = 5.695_312_5e-6;
const TAU_MID_REL: f64 = 0.07;
const TAU_MID_DB_REL: f64 = 0.0468;
const TAU_HIGH_ENV: f64 = 0.008_858;
const TAU_HIGH_DB_ATT: f64 = 0.003_277;
const TAU_HIGH_DB_REL: f64 = 0.118_104;

const MID_S: f64 = 0.752_105_901_353_786_3;
const MID_T: f64 = -29.46;
const HIGH_S1: f64 = 0.75;
const HIGH_T1: f64 = -37.85;
const HIGH_S2: f64 = 0.188;

/// High-band second-knee breakpoint: `(knob, dB)` piecewise linear.
const T2_KNEES: [(f64, f64); 8] = [
    (0.125, -8.05),
    (0.25, -8.05),
    (0.375, -13.75),
    (0.5, -20.85),
    (0.625, -27.25),
    (0.75, -33.2),
    (0.875, -38.75),
    (1.0, -44.0),
];

/// One-pole smoothing coefficient for time constant `tau` (seconds) at `sr`.
#[inline]
fn coeff(tau: f64, sr: f64) -> f64 {
    if tau < 1.0e-9 {
        1.0
    } else {
        1.0 - (-1.0 / (tau * sr)).exp()
    }
}

/// Piecewise-linear high-band breakpoint `T2(knob)` in dB.
fn t2_db(knob: f64) -> f64 {
    let k = knob.clamp(0.0, 1.0);
    if k <= T2_KNEES[0].0 {
        return T2_KNEES[0].1;
    }
    for pair in T2_KNEES.windows(2) {
        let (k0, v0) = pair[0];
        let (k1, v1) = pair[1];
        if k <= k1 {
            return v0 + (v1 - v0) * (k - k0) / (k1 - k0);
        }
    }
    T2_KNEES[7].1
}

/// Catmull-Rom interpolation of a 17-point table on the uniform knob grid
/// `0, 1/16, ..., 1` (end points clamped).
fn interp17(tab: &[f64; 17], k: f64) -> f64 {
    let x = k.clamp(0.0, 1.0) * 16.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let i = x.floor() as usize;
    if i >= 16 {
        return tab[16];
    }
    let t = x - i as f64;
    let p0 = tab[i.saturating_sub(1)];
    let p1 = tab[i];
    let p2 = tab[i + 1];
    let p3 = tab[(i + 2).min(16)];
    0.5 * (2.0 * p1
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t)
}

/// Band kernels for a host sample rate: exact 48 kHz E1 shapes or the
/// nearest tabulated host-rate fit.
fn kernels_for(sr: f64) -> (Vec<f64>, Vec<f64>) {
    if (sr - 48_000.0).abs() < 1.0 {
        return (E1_MID.to_vec(), E1_HIGH.to_vec());
    }
    let mut best = 0usize;
    let mut best_d = f64::INFINITY;
    for (i, (rate, _, _)) in SR_KERNELS.iter().enumerate() {
        let d = (sr - *rate).abs();
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    if (sr - 48_000.0).abs() < best_d {
        return (E1_MID.to_vec(), E1_HIGH.to_vec());
    }
    let (_, km, kh) = SR_KERNELS[best];
    (km.to_vec(), kh.to_vec())
}

#[derive(Params)]
pub struct AirParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Mid Air",
        range = "linear(0, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mid_air: FloatParam,
    #[param(
        id = 3,
        name = "High Air",
        range = "linear(0, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub high_air: FloatParam,
    #[param(
        id = 4,
        name = "Trim",
        range = "linear(-12, 0)",
        default = 0.0,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub trim: FloatParam,
}

/// Air.T plugin logic marker type.
pub struct Air;

pub struct DspState {
    km: Vec<f64>,
    kh: Vec<f64>,
    ring_mask: usize,
    write: usize,
    flush_samples: usize,
    hist: [Vec<f64>; 2],
    ca_m: f64,
    cr_m: f64,
    ga_m: f64,
    gr_m: f64,
    ca_h: f64,
    ga_h: f64,
    gr_h: f64,
    env_m: f64,
    rs_m: f64,
    env_h: f64,
    rs_h: f64,
}

impl DspState {
    fn new(sr: f64) -> Self {
        let sr = sr.max(1.0);
        let (km, kh) = kernels_for(sr);
        let taps = km.len().max(kh.len()).max(1);
        let ring_len = taps.next_power_of_two().max(2);
        Self {
            km,
            kh,
            ring_mask: ring_len - 1,
            write: 0,
            flush_samples: taps,
            hist: [vec![0.0; ring_len], vec![0.0; ring_len]],
            ca_m: coeff(TAU_MID_FAST, sr),
            cr_m: coeff(TAU_MID_REL, sr),
            ga_m: coeff(TAU_MID_FAST, sr),
            gr_m: coeff(TAU_MID_DB_REL, sr),
            ca_h: coeff(TAU_HIGH_ENV, sr),
            ga_h: coeff(TAU_HIGH_DB_ATT, sr),
            gr_h: coeff(TAU_HIGH_DB_REL, sr),
            env_m: 0.0,
            rs_m: 0.0,
            env_h: 0.0,
            rs_h: 0.0,
        }
    }

    /// Direct-form FIR over the input ring (`hist[write]` is the newest sample).
    #[inline]
    fn fir(h: &[f64], hist: &[f64], write: usize, mask: usize) -> f64 {
        let mut acc = 0.0;
        let mut idx = write;
        for &c in h {
            acc += c * hist[idx];
            idx = idx.wrapping_sub(1) & mask;
        }
        acc
    }

    /// Detector dynamics for one sample; returns mid/high gains.
    #[inline]
    fn dynamics(&mut self, um: f64, uh: f64, knob_h: f64) -> (f64, f64) {
        if um > self.env_m {
            self.env_m += (um - self.env_m) * self.ca_m;
        } else {
            self.env_m += (um - self.env_m) * self.cr_m;
        }
        let lev_m = (self.env_m / CN_MID).max(1.0e-9);
        let l_m = lev_m.log2() * LN2DB;
        let rt_m = (MID_S * (l_m - MID_T)).max(0.0);
        self.rs_m += (rt_m - self.rs_m) * if rt_m > self.rs_m { self.ga_m } else { self.gr_m };
        let g_m = (-self.rs_m * DB_PER_NEPER).exp2();

        let sq = uh * uh;
        self.env_h += (sq - self.env_h) * self.ca_h;
        let lev_h = self.env_h.max(0.0).sqrt();
        let l_h = (lev_h / CN_HIGH).max(1.0e-9).log2() * LN2DB;
        let mut rt_h = (HIGH_S1 * (l_h - HIGH_T1)).max(0.0);
        let t2 = t2_db(knob_h);
        if l_h > t2 {
            rt_h += HIGH_S2 * (l_h - t2);
        }
        self.rs_h += (rt_h - self.rs_h) * if rt_h > self.rs_h { self.ga_h } else { self.gr_h };
        let g_h = (-self.rs_h * DB_PER_NEPER).exp2();
        (g_m, g_h)
    }

    #[allow(clippy::too_many_arguments, clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn step(&mut self, xl: f64, xr: f64, stereo: bool, knob_m: f64, knob_h: f64, trim_db: f64) -> [f64; 2] {
        let w = self.write;
        self.hist[0][w] = xl;
        if stereo {
            self.hist[1][w] = xr;
        }
        let mask = self.ring_mask;
        let em_l = Self::fir(&self.km, &self.hist[0], w, mask);
        let eh_l = Self::fir(&self.kh, &self.hist[0], w, mask);
        let (em_r, eh_r) = if stereo {
            (
                Self::fir(&self.km, &self.hist[1], w, mask),
                Self::fir(&self.kh, &self.hist[1], w, mask),
            )
        } else {
            (0.0, 0.0)
        };
        self.write = (w + 1) & mask;

        let dm_l = em_l / HMAG_MID;
        let um = if stereo {
            dm_l.abs().max((em_r / HMAG_MID).abs())
        } else {
            dm_l.abs()
        };
        let dh_l = eh_l / HMAG_HIGH;
        let uh = if stereo {
            dh_l.abs().max((eh_r / HMAG_HIGH).abs())
        } else {
            dh_l.abs()
        };
        let (g_m, g_h) = self.dynamics(um, uh, knob_h);

        let g0_m = interp17(&G0_MID, knob_m);
        let a_m = interp17(&A_MID, knob_m);
        let g0_h = interp17(&G0_HIGH, knob_h);
        let a_h = interp17(&A_HIGH, knob_h);
        let base = g0_m + g0_h - G0_BASE;
        let g_trim = (trim_db / 20.0 * std::f64::consts::LN_10).exp();

        let yl = g_trim * (base * xl + g_m * a_m * em_l + g_h * a_h * eh_l);
        let yr = if stereo {
            g_trim * (base * xr + g_m * a_m * em_r + g_h * a_h * eh_r)
        } else {
            0.0
        };
        [yl, yr]
    }

    fn step_sample(&mut self, params: &AirParams, xl: f64, xr: f64, stereo: bool) -> [f64; 2] {
        // AURA's smoothed values are plain units: % for the air knobs, dB for Trim.
        let knob_m = f64::from(params.mid_air.raw_smoothed_next()) / 100.0;
        let knob_h = f64::from(params.high_air.raw_smoothed_next()) / 100.0;
        let trim_db = f64::from(params.trim.raw_smoothed_next());
        self.step(xl, xr, stereo, knob_m, knob_h, trim_db)
    }

    /// Detector-only step for silent samples (zero input, FIR tail already
    /// flushed): keeps the release trajectory exact while skipping FIRs and
    /// table lookups.
    fn silent_step(&mut self, knob_h: f64) {
        let _ = self.dynamics(0.0, 0.0, knob_h);
    }
}

impl PluginLogic for Air {
    type Params = AirParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Air.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-air",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-air";
        info.vst3_id = "com.bxtrxyxl.studio.khs-air";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_params: &Self::Params, sample_rate: f64) -> Self::DspState {
        DspState::new(sample_rate)
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, config: &AudioConfig) {
        *state = DspState::new(config.sample_rate);
    }

    fn latency(_state: &Self::DspState) -> u32 {
        0
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::too_many_lines)]
    fn process(
        state: &mut Self::DspState,
        params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        _context: &mut ProcessContext,
    ) -> ProcessStatus {
        let n = buffer.num_samples();
        let inputs = buffer.num_inputs();
        let outputs = buffer.num_outputs();

        let stereo = inputs >= 2 && outputs >= 2;
        let mono = !stereo && inputs >= 1 && outputs >= 1;
        if !stereo && !mono {
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }
        let used = if stereo { 2 } else { 1 };

        if params.bypass.value() {
            // Bit-exact passthrough; smoothers keep time, state is untouched.
            let _ = params.mid_air.raw_smoothed_next_after(n);
            let _ = params.high_air.raw_smoothed_next_after(n);
            let _ = params.trim.raw_smoothed_next_after(n);
            for i in 0..n {
                if stereo {
                    let l = buffer.input(0)[i];
                    let r = buffer.input(1)[i];
                    buffer.output(0)[i] = l;
                    buffer.output(1)[i] = r;
                } else {
                    buffer.output(0)[i] = buffer.input(0)[i];
                }
            }
            for c in used..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        let mut peak = 0.0_f32;
        for c in 0..used {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }
        let silent = peak < 1.0e-20;

        if silent && n > state.flush_samples {
            // Flush the FIR tail normally, then run detector-only samples.
            let m = state.flush_samples;
            for i in 0..m {
                let (xl, xr) = if stereo {
                    (f64::from(buffer.input(0)[i]), f64::from(buffer.input(1)[i]))
                } else {
                    (f64::from(buffer.input(0)[i]), 0.0)
                };
                let y = state.step_sample(params, xl, xr, stereo);
                buffer.output(0)[i] = flush_denormal(y[0] as f32);
                if stereo {
                    buffer.output(1)[i] = flush_denormal(y[1] as f32);
                }
            }
            for _ in m..n {
                let _ = params.mid_air.raw_smoothed_next();
                let kh = f64::from(params.high_air.raw_smoothed_next()) / 100.0;
                let _ = params.trim.raw_smoothed_next();
                state.silent_step(kh);
            }
            buffer.output(0)[m..n].fill(0.0);
            if stereo {
                buffer.output(1)[m..n].fill(0.0);
            }
        } else {
            for i in 0..n {
                let (xl, xr) = if stereo {
                    (f64::from(buffer.input(0)[i]), f64::from(buffer.input(1)[i]))
                } else {
                    (f64::from(buffer.input(0)[i]), 0.0)
                };
                let y = state.step_sample(params, xl, xr, stereo);
                buffer.output(0)[i] = flush_denormal(y[0] as f32);
                if stereo {
                    buffer.output(1)[i] = flush_denormal(y[1] as f32);
                }
            }
        }

        for c in used..outputs {
            buffer.output(c)[..n].fill(0.0);
        }
        ProcessStatus::Continue
    }

    #[cfg(feature = "backend-wgpu")]
    #[allow(clippy::too_many_lines)]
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
                    ui.on_mid_changed(move |v| p.set_plain(P::MidAir.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_high_changed(move |v| p.set_plain(P::HighAir.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_trim_changed(move |v| p.set_plain(P::Trim.id(), f64::from(v)));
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
                    let mid = g(P::MidAir.id()) as f32;
                    if (mid - ui.get_p_mid()).abs() > 1.0e-3 {
                        ui.set_p_mid(mid);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let high = g(P::HighAir.id()) as f32;
                    if (high - ui.get_p_high()).abs() > 1.0e-3 {
                        ui.set_p_high(high);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let trim = g(P::Trim.id()) as f32;
                    if (trim - ui.get_p_trim()).abs() > 1.0e-3 {
                        ui.set_p_trim(trim);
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
    unsafe { aura::clap::get_factory::<Air>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]
mod tests {
    use super::*;

    const PARAMS: &str =
        include_str!("../../../../tools/analyzer/references/fresh-air/params.json");
    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/fresh-air/static.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/fresh-air/behavior.json");
    const SR: f64 = 48_000.0;

    // --- minimal JSON helpers for the reference snapshots -----------------------

    /// Start of the value for a JSON object key `"key": value`, skipping
    /// string occurrences like `"id": "trim"` that are not followed by a colon.
    fn field_start(json: &str, key: &str) -> usize {
        let pat = format!("\"{key}\"");
        let mut from = 0usize;
        let start = loop {
            let rel = json[from..]
                .find(&pat)
                .unwrap_or_else(|| panic!("key {key} missing"));
            let s = from + rel;
            let after = &json[s + pat.len()..];
            let ws = after
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(after.len());
            if after[ws..].starts_with(':') {
                break s;
            }
            from = s + pat.len();
        };
        let rest = &json[start + pat.len()..];
        let colon = rest
            .find(':')
            .unwrap_or_else(|| panic!("no colon after {key}"));
        let tail = &rest[colon + 1..];
        let ws = tail
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(tail.len());
        start + pat.len() + colon + 1 + ws
    }

    fn field_value<'a>(json: &'a str, key: &str) -> &'a str {
        &json[field_start(json, key)..]
    }

    fn enclosed(s: &str, open: usize, ob: u8, cb: u8) -> &str {
        let b = s.as_bytes();
        let mut depth = 0_i32;
        let mut in_str = false;
        let mut esc = false;
        for (i, &ch) in b.iter().enumerate().skip(open) {
            if in_str {
                if esc {
                    esc = false;
                } else if ch == b'\\' {
                    esc = true;
                } else if ch == b'"' {
                    in_str = false;
                }
            } else if ch == b'"' {
                in_str = true;
            } else if ch == ob {
                depth += 1;
            } else if ch == cb {
                depth -= 1;
                if depth == 0 {
                    return &s[open + 1..i];
                }
            }
        }
        panic!("unterminated {:?}", ob as char);
    }

    fn object_inner<'a>(json: &'a str, key: &str) -> &'a str {
        let rest = field_value(json, key);
        let open = rest.find('{').unwrap_or_else(|| panic!("object {key}"));
        enclosed(rest, open, b'{', b'}')
    }

    fn array_inner<'a>(json: &'a str, key: &str) -> &'a str {
        let rest = field_value(json, key);
        let open = rest.find('[').unwrap_or_else(|| panic!("array {key}"));
        enclosed(rest, open, b'[', b']')
    }

    fn sub_objects(arr: &str) -> Vec<&str> {
        let b = arr.as_bytes();
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < b.len() {
            if b[i] == b'{' {
                let body = enclosed(arr, i, b'{', b'}');
                out.push(body);
                i += body.len() + 2;
            } else {
                i += 1;
            }
        }
        out
    }

    fn parse_num(tok: &str) -> f64 {
        tok.trim()
            .trim_end_matches(',')
            .parse::<f64>()
            .unwrap_or_else(|_| panic!("number {tok}"))
    }

    fn f64_list(json: &str, key: &str) -> Vec<f64> {
        array_inner(json, key).split(',').map(parse_num).collect()
    }

    fn scalar(json: &str, key: &str) -> f64 {
        let rest = field_value(json, key);
        let end = rest
            .find(|c: char| c == ',' || c == '}' || c == '\n' || c.is_whitespace())
            .unwrap_or(rest.len());
        parse_num(&rest[..end])
    }

    // --- render helpers ---------------------------------------------------------

    fn params(mid_pct: f64, high_pct: f64, trim_db: f64) -> AirParams {
        let p = AirParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p.set_plain(P::MidAir.id(), mid_pct);
        p.set_plain(P::HighAir.id(), high_pct);
        p.set_plain(P::Trim.id(), trim_db);
        p
    }

    fn render_blocks_mono(params: &AirParams, x: &[f32], block: usize) -> Vec<f32> {
        let mut st = Air::init(params, SR);
        let mut out = vec![0.0_f32; x.len()];
        let mut pos = 0usize;
        while pos < x.len() {
            let blk = block.min(x.len() - pos);
            let mut y = vec![0.0_f32; blk];
            let mut ctx = ProcessContext::new(SR, blk);
            let inp: [&[f32]; 1] = [&x[pos..pos + blk]];
            let mut outp: [&mut [f32]; 1] = [y.as_mut_slice()];
            let mut buffer = AudioBuffer::from_slices_checked(&inp, &mut outp, blk);
            let _ = Air::process(&mut st, params, &mut buffer, &mut ctx);
            out[pos..pos + blk].copy_from_slice(&y);
            pos += blk;
        }
        out
    }

    fn render_mono(params: &AirParams, x: &[f32]) -> Vec<f32> {
        params.snap_smoothers();
        render_blocks_mono(params, x, 4096)
    }

    fn render_stereo(params: &AirParams, xl: &[f32], xr: &[f32]) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        let mut st = Air::init(params, SR);
        let n = xl.len();
        let mut out_l = vec![0.0_f32; n];
        let mut out_r = vec![0.0_f32; n];
        let block = 4096usize;
        let mut pos = 0usize;
        while pos < n {
            let blk = block.min(n - pos);
            let mut yl = vec![0.0_f32; blk];
            let mut yr = vec![0.0_f32; blk];
            let mut ctx = ProcessContext::new(SR, blk);
            let inp: [&[f32]; 2] = [&xl[pos..pos + blk], &xr[pos..pos + blk]];
            let mut outp: [&mut [f32]; 2] = [yl.as_mut_slice(), yr.as_mut_slice()];
            let mut buffer = AudioBuffer::from_slices_checked(&inp, &mut outp, blk);
            let _ = Air::process(&mut st, params, &mut buffer, &mut ctx);
            out_l[pos..pos + blk].copy_from_slice(&yl);
            out_r[pos..pos + blk].copy_from_slice(&yr);
            pos += blk;
        }
        (out_l, out_r)
    }

    fn to_f64(v: &[f32]) -> Vec<f64> {
        v.iter().map(|&x| f64::from(x)).collect()
    }

    fn sine(n: usize, freq: f64, amp: f64, phase: f64, sr: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / sr + phase).sin()) as f32)
            .collect()
    }

    /// Reference kernel `h = G0 * delta + a * E1` from the snapshot grid.
    fn snapshot_kernel(band: &str, key: &str) -> Vec<f64> {
        let kg = object_inner(STATIC, "kgrid9");
        let b = object_inner(kg, band);
        f64_list(b, key)
    }

    /// Causal FIR `sum_j h[j] x[n-j]` for `n in start..end` (zero outside x).
    fn conv_range(h: &[f64], x: &[f64], start: usize, end: usize) -> Vec<f64> {
        let mut out = vec![0.0; end - start];
        for (idx, n) in (start..end).enumerate() {
            let mut s = 0.0;
            for (j, &c) in h.iter().enumerate() {
                if n >= j && n - j < x.len() {
                    s += c * x[n - j];
                }
            }
            out[idx] = s;
        }
        out
    }

    /// Projection gain of the air part over `[k, k + win)`.
    fn proj_window(h: &[f64], x: &[f64], y: &[f64], k: usize, win: usize) -> f64 {
        let g0: f64 = h.iter().sum();
        let e = conv_range(h, x, k, k + win);
        let mut num = 0.0;
        let mut den = 0.0;
        for (idx, n) in (k..k + win).enumerate() {
            let ea = e[idx] - g0 * x[n];
            let r = y[n] - g0 * x[n];
            num += r * ea;
            den += ea * ea;
        }
        num / den
    }

    fn rms(v: &[f32]) -> f64 {
        (v.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / v.len().max(1) as f64).sqrt()
    }

    fn kernel_mag(h: &[f64], f: f64, sr: f64) -> f64 {
        let mut re = 0.0;
        let mut im = 0.0;
        for (n, &c) in h.iter().enumerate() {
            let ang = -2.0 * std::f64::consts::PI * f * n as f64 / sr;
            re += c * ang.cos();
            im += c * ang.sin();
        }
        (re * re + im * im).sqrt()
    }

    // --- static model -----------------------------------------------------------

    #[test]
    fn static_tables_match_snapshot() {
        let e1 = object_inner(STATIC, "e1");
        for (band, table) in [("mid", &E1_MID), ("high", &E1_HIGH)] {
            let r = f64_list(e1, band);
            assert_eq!(r.len(), 64);
            for i in 0..64 {
                assert!((r[i] - table[i]).abs() < 2.0e-6, "E1 {band}[{i}]");
            }
        }
        let g0 = object_inner(STATIC, "g0");
        let a = object_inner(STATIC, "a");
        for (band, g0t, at) in [
            ("mid", &G0_MID, &A_MID),
            ("high", &G0_HIGH, &A_HIGH),
        ] {
            let rg0 = f64_list(g0, band);
            let ra = f64_list(a, band);
            for i in 0..17 {
                assert!((rg0[i] - g0t[i]).abs() < 2.0e-6, "g0 {band}[{i}]");
                assert!((ra[i] - at[i]).abs() < 2.0e-6, "a {band}[{i}]");
            }
        }
        assert!((G0_MID[0] - G0_BASE).abs() < 1.0e-8);
        assert!((G0_HIGH[0] - G0_BASE).abs() < 1.0e-8);
        let cb = object_inner(STATIC, "cross_band");
        assert!((scalar(cb, "g0_zero") - G0_BASE).abs() < 1.0e-6);
    }

    #[test]
    fn kgrid9_kernels_match_reference() {
        let keys = [
            ("0.000", 0.0),
            ("0.125", 0.125),
            ("0.250", 0.25),
            ("0.375", 0.375),
            ("0.500", 0.5),
            ("0.625", 0.625),
            ("0.750", 0.75),
            ("0.875", 0.875),
            ("1.000", 1.0),
        ];
        for (band, e1, g0t, at) in [
            ("mid", &E1_MID, &G0_MID, &A_MID),
            ("high", &E1_HIGH, &G0_HIGH, &A_HIGH),
        ] {
            for (key, knob) in keys {
                let r = snapshot_kernel(band, key);
                let g0 = interp17(g0t, knob);
                let a = interp17(at, knob);
                for j in 0..64 {
                    let mut k = a * e1[j];
                    if j == 0 {
                        k += g0;
                    }
                    let d = (k - r[j]).abs();
                    assert!(d < 2.0e-6, "kernel {band} knob {knob} tap {j}: {k} vs {}", r[j]);
                }
            }
        }
    }

    #[test]
    fn static_curves_match_snapshot() {
        let c = object_inner(STATIC, "static_curves");
        assert!((scalar(c, "s_mid") - MID_S).abs() < 1.0e-5);
        assert!((scalar(c, "t_mid_db") - MID_T).abs() < 1.0e-9);
        assert!((scalar(c, "s_high1") - HIGH_S1).abs() < 1.0e-9);
        assert!((scalar(c, "t_high1_db") - HIGH_T1).abs() < 1.0e-9);
        assert!((scalar(c, "s_high2") - HIGH_S2).abs() < 1.0e-9);
        let t2 = object_inner(c, "t_high2_db");
        for (key, knob) in [
            ("0.125", 0.125),
            ("0.25", 0.25),
            ("0.375", 0.375),
            ("0.5", 0.5),
            ("0.625", 0.625),
            ("0.75", 0.75),
            ("0.875", 0.875),
            ("1.0", 1.0),
        ] {
            assert!((t2_db(knob) - scalar(t2, key)).abs() < 1.0e-9, "T2 knob {knob}");
        }
        assert!((t2_db(0.0) - (-8.05)).abs() < 1.0e-9);
        // Flat below knob 0.25, then linear between the measured knots.
        assert!((t2_db(0.2) - (-8.05)).abs() < 1.0e-9);
        assert!((t2_db(0.3125) - (-10.9)).abs() < 1.0e-9);
        assert!((t2_db(1.0) - (-44.0)).abs() < 1.0e-9);
    }

    #[test]
    fn other_sr_kernels_match_snapshot() {
        let st = object_inner(STATIC, "sr_other");
        let freqs = f64_list(STATIC, "sr_mag_freqs");
        for (tag, sr) in [("44100", 44_100.0), ("96000", 96_000.0)] {
            let so = object_inner(st, tag);
            let (km, kh) = kernels_for(sr);
            for (band, h, tol_mag) in [("mid", &km, 0.08), ("high", &kh, 0.60)] {
                let sb = object_inner(so, band);
                let g0_ref = scalar(sb, "g0");
                let h0_ref = scalar(sb, "h0");
                // The snapshot stores the full reference kernel (DC gain `g0`,
                // first tap `h0`); our `h` is the zero-sum air part, so its
                // first tap should match `h0 - g0` and its sum should be ~0.
                let sum: f64 = h.iter().sum();
                assert!(sum.abs() < 1.0e-6, "{band} {tag} air sum {sum}");
                // The reference's own filter design at each rate has a
                // different tap distribution (`h0 - g0`), so only the response
                // magnitudes are compared (the LS fit matches those).
                assert!(h0_ref > g0_ref, "{band} {tag} snapshot h0 > g0");
                let mag_ref = f64_list(sb, "mag");
                for (f, &mr) in freqs.iter().zip(&mag_ref) {
                    let v = kernel_mag(h, *f, sr);
                    assert!(
                        (v - mr).abs() < tol_mag,
                        "{band} {tag} {f} Hz: model {v} vs measured {mr}"
                    );
                }
            }
        }
    }

    #[test]
    fn trim_table_matches_reference() {
        let trim = object_inner(PARAMS, "trim");
        let table = array_inner(trim, "table");
        let rows = sub_objects(table);
        assert_eq!(rows.len(), 7);
        let n = (0.15 * SR) as usize;
        let x = sine(n, 1000.0, 0.5, 0.0, SR);
        let xr = rms(&x);
        for row in rows {
            let raw = scalar(row, "raw");
            let db_ref = scalar(row, "db");
            // Reference raw 0..1 maps linearly to -12..0 dB.
            let p = params(0.0, 0.0, 12.0 * raw - 12.0);
            let y = render_mono(&p, &x);
            let gain_db = 20.0 * (rms(&y[n - 2400..]) / xr).log10();
            assert!(
                (gain_db - db_ref).abs() < 0.05,
                "trim raw {raw}: model {gain_db:.4} dB vs {db_ref:.4} dB"
            );
        }
    }

    #[test]
    fn bypass_is_bit_exact_and_matches_reference() {
        let n = 4096;
        let xl = sine(n, 12_000.0, 0.3, 0.1, SR);
        let xr = sine(n, 8000.0, 0.25, 0.3, SR);
        let p = params(100.0, 100.0, -3.0);
        p.set_plain(P::Bypass.id(), 1.0);
        let (yl, yr) = render_stereo(&p, &xl, &xr);
        for i in 0..n {
            assert_eq!(yl[i].to_bits(), xl[i].to_bits(), "stereo L {i}");
            assert_eq!(yr[i].to_bits(), xr[i].to_bits(), "stereo R {i}");
        }
        let ym = render_mono(&p, &xl);
        for i in 0..n {
            assert_eq!(ym[i].to_bits(), xl[i].to_bits(), "mono {i}");
        }
        // Sanity: active processing is not a passthrough.
        p.set_plain(P::Bypass.id(), 0.0);
        let ya = render_mono(&p, &xl);
        let diff = ya.iter().zip(&xl).map(|(a, b)| (a - b).abs()).fold(0.0_f32, f32::max);
        assert!(diff > 0.1, "active process should change the signal, diff {diff}");
    }

    // --- dynamics against behavior.json -----------------------------------------

    #[test]
    fn steady_curves_match_reference() {
        let st = object_inner(BEHAVIOR, "steady");
        let amps = f64_list(st, "amps");
        let mid_ref = f64_list(st, "mid");
        let high_ref = f64_list(st, "high");
        let hm = snapshot_kernel("mid", "1.000");
        let hh = snapshot_kernel("high", "1.000");
        let n = (1.3 * SR) as usize;
        let a0 = (0.8 * SR) as usize;
        let a1 = (1.25 * SR) as usize;
        let pm = params(100.0, 0.0, 0.0);
        let ph = params(0.0, 100.0, 0.0);
        for (j, &amp) in amps.iter().enumerate() {
            let x = sine(n, 12_000.0, amp, 0.0, SR);
            let xf = to_f64(&x);
            let ym = to_f64(&render_mono(&pm, &x));
            let gm = proj_window(&hm, &xf, &ym, a0, a1 - a0);
            let dm = (gm - mid_ref[j]).abs();
            assert!(
                dm < 0.012,
                "steady mid amp {amp}: model {gm:.5} ref {:.5} diff {dm:.5}",
                mid_ref[j]
            );
            let yh = to_f64(&render_mono(&ph, &x));
            let gh = proj_window(&hh, &xf, &yh, a0, a1 - a0);
            let dh = (gh - high_ref[j]).abs();
            assert!(
                dh < 0.05,
                "steady high amp {amp}: model {gh:.5} ref {:.5} diff {dh:.5}",
                high_ref[j]
            );
        }
    }

    #[test]
    fn knob_half_curves_match_reference() {
        let kc = object_inner(BEHAVIOR, "knob_curves");
        let amps = f64_list(kc, "amps");
        let mid_ref = f64_list(kc, "mid_0.5");
        let high_ref = f64_list(kc, "high_0.5");
        let hm = snapshot_kernel("mid", "0.500");
        let hh = snapshot_kernel("high", "0.500");
        let n = (1.3 * SR) as usize;
        let a0 = (0.8 * SR) as usize;
        let a1 = (1.25 * SR) as usize;
        let pm = params(50.0, 0.0, 0.0);
        let ph = params(0.0, 50.0, 0.0);
        for (j, &amp) in amps.iter().enumerate() {
            let x = sine(n, 12_000.0, amp, 0.0, SR);
            let xf = to_f64(&x);
            let ym = to_f64(&render_mono(&pm, &x));
            let gm = proj_window(&hm, &xf, &ym, a0, a1 - a0);
            assert!(
                (gm - mid_ref[j]).abs() < 0.012,
                "knob 0.5 mid amp {amp}: model {gm:.5} ref {:.5}",
                mid_ref[j]
            );
            let yh = to_f64(&render_mono(&ph, &x));
            let gh = proj_window(&hh, &xf, &yh, a0, a1 - a0);
            assert!(
                (gh - high_ref[j]).abs() < 0.012,
                "knob 0.5 high amp {amp}: model {gh:.5} ref {:.5}",
                high_ref[j]
            );
        }
    }

    #[test]
    fn step_trajectories_match_reference() {
        let steps = object_inner(BEHAVIOR, "steps");
        let n = (1.6 * SR) as usize;
        let t: Vec<f64> = (0..n).map(|i| i as f64 / SR).collect();
        let cases = [
            ("mid_big", true, 0.3),
            ("mid_small", true, 0.1),
            ("high_big", false, 0.3),
            ("high_small", false, 0.1),
        ];
        for (name, is_mid, hi) in cases {
            let x: Vec<f32> = (0..n)
                .map(|i| {
                    let ti = t[i];
                    let amp = if ti < 0.4 {
                        0.003
                    } else if ti < 1.0 {
                        hi
                    } else {
                        0.003
                    };
                    (amp * (2.0 * std::f64::consts::PI * 12_000.0 * ti).sin()) as f32
                })
                .collect();
            let xf = to_f64(&x);
            let h = snapshot_kernel(if is_mid { "mid" } else { "high" }, "1.000");
            let p = if is_mid {
                params(100.0, 0.0, 0.0)
            } else {
                params(0.0, 100.0, 0.0)
            };
            let y = to_f64(&render_mono(&p, &x));
            let sc = object_inner(steps, name);
            let ks = f64_list(sc, "ks");
            let g_ref = f64_list(sc, "g");
            let mut max_d = 0.0_f64;
            let mut sq = 0.0_f64;
            for (&kf, &gr) in ks.iter().zip(&g_ref) {
                let k = kf as usize;
                let gv = proj_window(&h, &xf, &y, k, 64);
                let d = gv - gr;
                max_d = max_d.max(d.abs());
                sq += d * d;
            }
            let rms_d = (sq / ks.len() as f64).sqrt();
            assert!(max_d < 0.10, "steps {name}: max diff {max_d:.4}");
            assert!(rms_d < 0.06, "steps {name}: rms diff {rms_d:.4}");
        }
    }

    #[test]
    fn probe28_matches_reference() {
        let pr = object_inner(BEHAVIOR, "probe28");
        let win = scalar(pr, "win") as usize;
        let times = f64_list(pr, "times");
        let mid_ref = f64_list(pr, "mid");
        let high_ref = f64_list(pr, "high");
        let n = (2.0 * SR) as usize;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let ti = i as f64 / SR;
                let amp = if ti < 0.3 {
                    0.003
                } else if ti < 0.8 {
                    0.3
                } else {
                    0.003
                };
                (amp * (2.0 * std::f64::consts::PI * 12_000.0 * ti).sin()) as f32
            })
            .collect();
        let xf = to_f64(&x);
        let hm = snapshot_kernel("mid", "1.000");
        let hh = snapshot_kernel("high", "1.000");
        let ym = to_f64(&render_mono(&params(100.0, 0.0, 0.0), &x));
        let yh = to_f64(&render_mono(&params(0.0, 100.0, 0.0), &x));
        for (band, h, y, refs) in [
            ("mid", &hm, &ym, &mid_ref),
            ("high", &hh, &yh, &high_ref),
        ] {
            let mut max_d = 0.0_f64;
            let mut sq = 0.0_f64;
            for (&tc, &gr) in times.iter().zip(refs) {
                let k = (tc * SR) as usize;
                let gv = proj_window(h, &xf, y, k, win);
                let d = gv - gr;
                max_d = max_d.max(d.abs());
                sq += d * d;
            }
            let rms_d = (sq / times.len() as f64).sqrt();
            assert!(max_d < 0.09, "probe28 {band}: max diff {max_d:.4}");
            assert!(rms_d < 0.04, "probe28 {band}: rms diff {rms_d:.4}");
        }
    }

    #[test]
    fn stereo_link_matches_reference() {
        let sl = object_inner(BEHAVIOR, "stereo_link");
        let n = (1.25 * SR) as usize;
        let a0 = (0.7 * SR) as usize;
        let a1 = (1.2 * SR) as usize;
        let hm = snapshot_kernel("mid", "1.000");
        let xp: Vec<f64> = (0..n)
            .map(|i| 0.0008 * (2.0 * std::f64::consts::PI * 12_000.0 * i as f64 / SR).sin())
            .collect();
        let probe = |y: &[f32]| -> f64 {
            let g0: f64 = hm.iter().sum();
            let e_raw = conv_range(&hm, &xp, a0, a1);
            let mut num = 0.0;
            let mut den = 0.0;
            for (idx, i) in (a0..a1).enumerate() {
                let e = e_raw[idx] - g0 * xp[i];
                let r = f64::from(y[i]) - g0 * xp[i];
                num += r * e;
                den += e * e;
            }
            num / den
        };
        let p = params(100.0, 0.0, 0.0);
        // L-only masker 11.7 kHz.
        let xl: Vec<f32> = (0..n)
            .map(|i| (0.05 * (2.0 * std::f64::consts::PI * 11_700.0 * i as f64 / SR).sin()) as f32)
            .collect();
        let xr_probe: Vec<f32> = xp.iter().map(|&v| v as f32).collect();
        let (_, y_r) = render_stereo(&p, &xl, &xr_probe);
        let g_l = probe(&y_r);
        let r_l = scalar(sl, "L_mask_0.05_11700");
        assert!((g_l - r_l).abs() < 0.01, "L_mask: model {g_l:.5} ref {r_l:.5}");

        // R-only masker 11.9 kHz.
        let xr: Vec<f32> = (0..n)
            .map(|i| {
                let v = 0.05 * (2.0 * std::f64::consts::PI * 11_900.0 * i as f64 / SR).sin() + xp[i];
                v as f32
            })
            .collect();
        let zeros = vec![0.0_f32; n];
        let (_, y_r2) = render_stereo(&p, &zeros, &xr);
        let g_r = probe(&y_r2);
        let r_r = scalar(sl, "R_mask_0.05_11900");
        assert!((g_r - r_r).abs() < 0.01, "R_mask: model {g_r:.5} ref {r_r:.5}");

        // Both channels masked.
        let (_, y_b) = render_stereo(&p, &xl, &xr);
        let g_b = probe(&y_b);
        let r_b = scalar(sl, "both_mask_0.05");
        assert!((g_b - r_b).abs() < 0.01, "both: model {g_b:.5} ref {r_b:.5}");

        // Mono masker 0.1 reference for a single channel.
        let xm = sine(n, 12_000.0, 0.1, 0.0, SR);
        let xmf = to_f64(&xm);
        let ym = to_f64(&render_mono(&p, &xm));
        let g_m = proj_window(&hm, &xmf, &ym, a0, a1 - a0);
        let r_m = scalar(sl, "mono_mask_0.1_12000");
        assert!((g_m - r_m).abs() < 0.01, "mono mask: model {g_m:.5} ref {r_m:.5}");
    }

    #[test]
    fn w_sweep_matches_reference() {
        let ws = object_inner(BEHAVIOR, "w_sweep");
        let freqs = f64_list(ws, "freqs");
        let mid_ref = f64_list(ws, "mid");
        let high_ref = f64_list(ws, "high");
        let n = (1.25 * SR) as usize;
        let a0 = (0.7 * SR) as usize;
        let a1 = (1.2 * SR) as usize;
        let xp: Vec<f64> = (0..n)
            .map(|i| 0.0005 * (2.0 * std::f64::consts::PI * 12_000.0 * i as f64 / SR).sin())
            .collect();
        let hm = snapshot_kernel("mid", "1.000");
        let hh = snapshot_kernel("high", "1.000");
        let pm = params(100.0, 0.0, 0.0);
        let ph = params(0.0, 100.0, 0.0);
        for (idx, &f) in freqs.iter().enumerate() {
            let x: Vec<f32> = (0..n)
                .map(|i| {
                    (xp[i] + 0.1 * (2.0 * std::f64::consts::PI * f * i as f64 / SR).sin()) as f32
                })
                .collect();
            let xf = to_f64(&x);
            let ym = to_f64(&render_mono(&pm, &x));
            let gm = proj_window(&hm, &xf, &ym, a0, a1 - a0);
            assert!(
                (gm - mid_ref[idx]).abs() < 0.012,
                "w_sweep mid {f} Hz: model {gm:.5} ref {:.5}",
                mid_ref[idx]
            );
            let yh = to_f64(&render_mono(&ph, &x));
            let gh = proj_window(&hh, &xf, &yh, a0, a1 - a0);
            // High band: the model sidechain crosses the knee at 3 kHz earlier
            // than the reference (diff 0.077); documented in NOTES.md.
            assert!(
                (gh - high_ref[idx]).abs() < 0.12,
                "w_sweep high {f} Hz: model {gh:.5} ref {:.5}",
                high_ref[idx]
            );
        }
    }

    #[test]
    fn silence_tail_matches_reference() {
        let sl = object_inner(BEHAVIOR, "silence");
        let n = (0.55 * SR) as usize;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let ti = i as f64 / SR;
                if ti < 0.5 {
                    (0.3 * (2.0 * std::f64::consts::PI * 12_000.0 * ti).sin()) as f32
                } else {
                    0.0
                }
            })
            .collect();
        let y = render_mono(&params(100.0, 0.0, 0.0), &x);
        let k0 = (0.5 * SR) as usize;
        let tail: Vec<f64> = y[k0..].iter().map(|&v| f64::from(v).abs()).collect();
        let last = tail
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > 1.0e-8)
            .map(|(i, _)| i)
            .next_back();
        let nz = last.map_or(0, |i| i + 1);
        let max_after_64 = tail[64..].iter().fold(0.0_f64, |a, &b| a.max(b));
        let peak = tail.iter().fold(0.0_f64, |a, &b| a.max(b));
        let ref_nz = scalar(sl, "nonzero_tail_samples");
        let ref_after = scalar(sl, "max_after_64");
        let ref_peak = scalar(sl, "tail_peak");
        assert!(nz <= 64, "tail nonzero samples {nz} > 64 taps");
        // The reference's last taps differ slightly from our LS/rank-1 shape,
        // which moves the 1e-8 threshold crossing by a few samples.
        assert!((nz as f64 - ref_nz).abs() <= 12.0, "tail length {nz} vs ref {ref_nz}");
        assert!(max_after_64 < 1.0e-7, "tail after 64 taps {max_after_64:e} vs ref {ref_after:e}");
        assert!(ref_after < 1.0e-7);
        assert!((peak - ref_peak).abs() < 0.002, "tail peak {peak:.5} vs ref {ref_peak:.5}");
    }

    #[test]
    fn silence_fast_path_matches_full_processing() {
        // 0.25 s tone, 0.1 s silence, 0.1 s tone; 1000-sample blocks so some
        // blocks are fully silent (fast path) while others straddle edges.
        let n = (0.45 * SR) as usize;
        let mut xa = vec![0.0_f32; n];
        for (i, v) in xa.iter_mut().enumerate() {
            let ti = i as f64 / SR;
            if ti < 0.25 {
                *v = (0.3 * (2.0 * std::f64::consts::PI * 12_000.0 * ti).sin()) as f32;
            } else if ti >= 0.35 {
                *v = (0.1 * (2.0 * std::f64::consts::PI * 12_000.0 * ti).sin()) as f32;
            }
        }
        // Same signal with a 1e-18 dither in the silent span so no block is
        // classified as silent and every sample uses the full DSP path.
        let xb: Vec<f32> = xa
            .iter()
            .map(|&v| if v == 0.0 { 1.0e-18 } else { v })
            .collect();
        let p = params(100.0, 0.0, 0.0);
        p.snap_smoothers();
        let ya = render_blocks_mono(&p, &xa, 1000);
        let p2 = params(100.0, 0.0, 0.0);
        p2.snap_smoothers();
        let yb = render_blocks_mono(&p2, &xb, 1000);
        let mut max_d = 0.0_f32;
        for i in 0..n {
            max_d = max_d.max((ya[i] - yb[i]).abs());
        }
        assert!(max_d < 1.0e-9, "fast path vs full DSP max diff {max_d:e}");
        // Silent-region output is exact zero after the 64-sample FIR tail.
        let k0 = (0.25 * SR) as usize;
        let k1 = (0.35 * SR) as usize;
        let tail = E1_MID.len();
        assert!(ya[k0 + tail..k1].iter().all(|&v| v == 0.0));
        assert!(ya[k0 + tail..k1].iter().all(|&v| v.to_bits() == 0));
    }

    #[test]
    fn parameter_smoothing_ramps() {
        // Low-level 12 kHz tone (detector inactive): static filter only.
        let n = (0.2 * SR) as usize;
        let x = sine(n, 12_000.0, 1.0e-4, 0.0, SR);
        let p_ref = params(100.0, 0.0, 0.0);
        p_ref.set_plain(P::MidAir.id(), 100.0);
        let y_ref = render_mono(&p_ref, &x);

        let p_ramp = params(0.0, 0.0, 0.0);
        p_ramp.snap_smoothers();
        p_ramp.set_plain(P::MidAir.id(), 100.0);
        let y_ramp = render_blocks_mono(&p_ramp, &x, 256);

        let first = rms(&y_ramp[0..48]) / rms(&y_ref[0..48]);
        let tail = rms(&y_ramp[n - 480..]) / rms(&y_ref[n - 480..]);
        assert!(first < 0.7, "smoother should ramp in from 0: first ratio {first:.3}");
        assert!((tail - 1.0).abs() < 0.02, "smoother should converge: tail ratio {tail:.4}");
    }
}
