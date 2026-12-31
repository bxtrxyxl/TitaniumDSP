//! Ensemble.T (kHs Ensemble reference): multi-voice modulated-delay ensemble.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-ensemble/`
//! (48 kHz, pedalboard VST3 host, raw parameter values):
//! - Channels are independent; each channel has its own delay ring.
//! - Voice `v` (0..V-1) reads the ring at `D_v = LAT + d_v*SR/1000` samples
//!   with a 16-tap Blackman-Harris windowed sinc; `d_v` is the modulation in
//!   ms (clamped to +-15 ms).
//! - Master phase `phase += TAU*rate(motion, detune)/SR` (unwrapped, f64).
//!   Sine: `d_v = 15*sin(phase + phi_v)`;
//!   Symmetric: `d_v = sign_v*13.5*Q_sym(phase + delta_v)`;
//!   Random: `d_v = 15*Q_rnd(phase + delta_v)`, with `Q = sum_k w_k sin(r_k s + a_k) / M`
//!   (tables below).
//!   Rate curves (`u = detune/100`): Random `0.12 + 0.45*u^2`, Symmetric
//!   `0.08 + 1.10*u^2`, Sine `0.0406 + 0.7794*u^2` Hz.
//! - Pan: per-voice static table `+--+-+-+-+-+-+-+` (left/right); for odd V
//!   voice 1 is centred. `g_L = sqrt(2)*cos(pi/4*(1 - s*p))`,
//!   `g_R = sqrt(2)*sin(pi/4*(1 - s*p))`, `s = spread/100`;
//!   `wet_ch = (1/sqrt(V)) * sum_v g_ch,v * tap_v`.
//! - Output `(1-m)*dry + m*wet`, `m = mix/100`, dry = input delayed by LAT.
//!   Bypass outputs the delayed input exactly.
//! - Reported latency is `round(15 ms*SR) + 10` samples (730 at 48 kHz):
//!   the reference reports 722; the extra 8 samples are the causal
//!   look-ahead padding of the radius-8 interpolator. Probe-domain (PDC
//!   compensated) behaviour matches the snapshots.
//!
//! Approximations (see NOTES.md): the reference interpolator kernel (long
//! tail, pre-ringing), its exact Symmetric/Random waveforms, its 6 Hz phase
//! rotation and its R-only silence gate are not modelled.

use std::f64::consts::{FRAC_PI_4, PI, TAU};

use aura::prelude::*;
use dsp_core::flush_denormal;

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use EnsembleParamsParamId as P;

/// Reported latency: `round(15 ms * SR) + PAD` (730 samples at 48 kHz).
const PAD: usize = 10;
/// Interpolator radius in samples (16-tap windowed sinc).
const SINC_R: usize = 8;
/// Number of interpolator taps.
const TAPS: usize = 2 * SINC_R;
/// Fractional table resolution (intervals per sample).
const FRAC_N: usize = 1024;
/// 48 kHz reported latency (used by the snapshot tests).
#[cfg(test)]
const LAT: usize = 730;
/// Reference reported latency (probe-domain offset of the snapshots).
#[cfg(test)]
const REF_LAT: usize = 722;

/// Per-voice pan table: `+` = left, `-` = right.
const PAN: [i8; 16] = [1, -1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1, -1, 1];

/// Sine motion per-voice phase offsets (cold delay table, `t0 = 32000`).
/// Voice 1 uses the non-principal branch that matches the measured V = 2
/// spread-0 RMS ratio.
const SIN_PHI: [f64; 16] = [
    -1.526_015,
    2.346_292,
    0.859_251,
    -0.473_271,
    -0.613_281,
    1.009_150,
    -1.390_063,
    0.296_783,
    0.093_095,
    -1.176_802,
    1.207_865,
    -0.824_484,
    -0.265_711,
    0.657_913,
    -1.740_914,
    0.643_439,
];

/// Symmetric motion: four-component Q-function.
const SYM_R: [f64; 4] = [1.077_56, 1.769_51, 2.656_46, 3.239_97];
const SYM_W: [f64; 4] = [1.2, 0.900_9, 0.652_88, 0.523_38];
const SYM_A: [f64; 4] = [0.018_88, 0.665_59, 1.550_52, 0.599_22];
const M_SYM: f64 = 3.223_630_058_092_572_5;
/// Per-voice phase offsets so every voice matches its cold delay exactly.
const SYM_DELTA: [f64; 16] = [
    0.553_983, 0.554_022, 0.415_095, 0.421_498, 2.804_003, 2.797_410, 2.593_463, 2.589_696,
    2.289_188, 2.289_626, 2.373_395, 2.372_180, 0.314_255, 0.318_233, 2.602_354, 2.596_083,
];

/// Random motion: four-component Q-function.
const RND_R: [f64; 4] = [0.385_71, 0.779_68, 1.267_04, 1.974_61];
const RND_W: [f64; 4] = [0.949_6, 0.902_84, 0.736_72, 0.711_79];
const RND_A: [f64; 4] = [0.056_87, 0.741_32, 3.197_77, 0.885_22];
const M_RND: f64 = 3.257_655_971_121_647_3;
const RND_DELTA: [f64; 16] = [
    189.856_746, 190.212_786, 190.771_127, 193.150_013, 196.104_876, 189.779_932, 187.738_240,
    187.975_874, 188.271_990, 187.735_711, 200.125_330, 199.385_162, 204.464_194, 189.607_333,
    189.762_126, 190.921_887,
];

#[derive(Params)]
pub struct EnsembleParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(id = 2, name = "Voices", range = "discrete(2, 16)", default = 8, unit = "none")]
    pub voices: IntParam,
    #[param(
        id = 3,
        name = "Detune",
        range = "linear(0, 100)",
        default = 50.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub detune: FloatParam,
    #[param(
        id = 4,
        name = "Spread",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub spread: FloatParam,
    #[param(
        id = 5,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
    #[param(id = 6, name = "Motion", range = "discrete(0, 2)", default = 2, unit = "none")]
    pub motion: IntParam,
}

/// Ensemble.T plugin logic marker type.
pub struct Ensemble;

/// Moderation rate in Hz for the selected motion and detune (0..100 %).
fn rate_hz(motion: usize, detune_pct: f64) -> f64 {
    let u = (detune_pct * 0.01).clamp(0.0, 1.0);
    let u2 = u * u;
    match motion {
        0 => 0.12 + 0.45 * u2,
        1 => 0.08 + 1.10 * u2,
        _ => 0.0406 + 0.7794 * u2,
    }
}

/// Build the fractional-delay weight table: for each fractional position
/// `f = j/FRAC_N`, the `TAPS` weights `sinc(m - (R-1) - f) * bh(...)`.
fn build_wtab() -> Vec<[f64; TAPS]> {
    let mut tab = vec![[0.0_f64; TAPS]; FRAC_N + 1];
    let rf = SINC_R as f64;
    for (j, row) in tab.iter_mut().enumerate() {
        let f = j as f64 / FRAC_N as f64;
        for (m, slot) in row.iter_mut().enumerate() {
            let u = m as f64 - (rf - 1.0) - f;
            let au = u.abs();
            if au < rf {
                let sinc = if au < 1.0e-12 {
                    1.0
                } else {
                    (PI * u).sin() / (PI * u)
                };
                let wu = au / rf;
                let bh = 0.358_75
                    + 0.488_29 * (PI * wu).cos()
                    + 0.141_28 * (TAU * wu).cos()
                    + 0.011_68 * (3.0 * PI * wu).cos();
                *slot = sinc * bh;
            }
        }
    }
    tab
}

pub struct DspState {
    sr_f: f64,
    lat: usize,
    /// Unwrapped LFO phase in radians (`TAU * integral rate dt`).
    phase: f64,
    ring: [Vec<f32>; 2],
    mask: usize,
    write: usize,
    wtab: Vec<[f64; TAPS]>,
    sine_cphi: [f64; 16],
    sine_sphi: [f64; 16],
    sym_c: [[f64; 4]; 16],
    sym_s: [[f64; 4]; 16],
    rnd_c: [[f64; 4]; 16],
    rnd_s: [[f64; 4]; 16],
}

impl DspState {
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn new(sr: f32) -> Self {
        let sr = f64::from(sr.max(1.0));
        let lat = (0.015 * sr).round() as usize + PAD;
        let max_d = lat + (0.015 * sr).ceil() as usize + TAPS + 2;
        let len = max_d.next_power_of_two();
        let mut sine_cphi = [0.0_f64; 16];
        let mut sine_sphi = [0.0_f64; 16];
        let mut sym_c = [[0.0_f64; 4]; 16];
        let mut sym_s = [[0.0_f64; 4]; 16];
        let mut rnd_c = [[0.0_f64; 4]; 16];
        let mut rnd_s = [[0.0_f64; 4]; 16];
        for v in 0..16 {
            let (sp, cp) = SIN_PHI[v].sin_cos();
            sine_sphi[v] = sp;
            sine_cphi[v] = cp;
            for k in 0..4 {
                let (sd, cd) = (SYM_R[k] * SYM_DELTA[v]).sin_cos();
                sym_c[v][k] = SYM_W[k] * cd / M_SYM;
                sym_s[v][k] = SYM_W[k] * sd / M_SYM;
                let (sd, cd) = (RND_R[k] * RND_DELTA[v]).sin_cos();
                rnd_c[v][k] = RND_W[k] * cd / M_RND;
                rnd_s[v][k] = RND_W[k] * sd / M_RND;
            }
        }
        Self {
            sr_f: sr,
            lat,
            phase: 0.0,
            ring: [vec![0.0_f32; len], vec![0.0_f32; len]],
            mask: len - 1,
            write: 0,
            wtab: build_wtab(),
            sine_cphi,
            sine_sphi,
            sym_c,
            sym_s,
            rnd_c,
            rnd_s,
        }
    }
}

/// Read `ring` at fractional delay `d` samples (`w` is the slot holding the
/// current input sample) with the 16-tap windowed-sinc kernel.
#[inline]
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn read_sinc(ring: &[f32], mask: isize, w: usize, d: f64, wtab: &[[f64; TAPS]]) -> f64 {
    let i = d.floor();
    let f = d - i;
    let x = f * FRAC_N as f64;
    let j = (x as usize).min(FRAC_N - 1);
    let a = x - j as f64;
    let w0 = &wtab[j];
    let w1 = &wtab[j + 1];
    let base = w as isize - i as isize + (SINC_R as isize - 1);
    let mut s = 0.0_f64;
    for m in 0..TAPS {
        let h = w0[m] + a * (w1[m] - w0[m]);
        let idx = ((base - m as isize) & mask) as usize;
        s += h * f64::from(ring[idx]);
    }
    s
}

/// Left/right pan gains for voice `v` of `voices`, given the cyclic pan
/// gains (computed once per sample from the smoothed spread).
#[inline]
fn pan_gains(
    v: usize,
    voices: usize,
    gp_l: f64,
    gp_r: f64,
    gm_l: f64,
    gm_r: f64,
) -> (f64, f64) {
    let p = if voices & 1 == 1 && v == 1 {
        0
    } else {
        PAN[v]
    };
    match p {
        1 => (gp_l, gp_r),
        -1 => (gm_l, gm_r),
        _ => (1.0, 1.0),
    }
}

/// Advance every smoother, the master phase and the delay lines by `n`
/// silent samples (zeros are written so nothing stale survives the silence).
fn advance_idle(state: &mut DspState, params: &EnsembleParams, n: usize) {
    let motion = usize::try_from(params.motion.value().clamp(0, 2)).unwrap_or(2);
    for _ in 0..n {
        let detune = f64::from(params.detune.raw_smoothed_next());
        let _ = params.spread.raw_smoothed_next();
        let _ = params.mix.raw_smoothed_next();
        state.phase += TAU * rate_hz(motion, detune) / state.sr_f;
        let w = state.write;
        state.ring[0][w] = 0.0;
        state.ring[1][w] = 0.0;
        state.write = (w + 1) & state.mask;
    }
}

impl PluginLogic for Ensemble {
    type Params = EnsembleParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Ensemble.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-ensemble",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-ensemble";
        info.vst3_id = "com.bxtrxyxl.studio.khs-ensemble";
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

    fn latency(state: &Self::DspState) -> u32 {
        state.lat as u32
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

        // Raw input peak for the silence auto-bypass.
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }

        if peak < 1.0e-20 {
            advance_idle(state, params, n);
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        let stereo = inputs >= 2 && outputs >= 2;
        let mono = !stereo && inputs >= 1 && outputs >= 1;
        if !stereo && !mono {
            advance_idle(state, params, n);
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        let bypass = params.bypass.value();
        let voices = usize::try_from(params.voices.value().clamp(2, 16)).unwrap_or(8);
        let motion = usize::try_from(params.motion.value().clamp(0, 2)).unwrap_or(2);
        let sr = state.sr_f;
        let sr_ms = sr * 0.001;
        let lat = state.lat;
        let lat_f = lat as f64;
        let mask = state.mask as isize;
        let inv_sqrt_v = (voices as f64).sqrt().recip();

        for i in 0..n {
            let detune = f64::from(params.detune.raw_smoothed_next());
            let spread = f64::from(params.spread.raw_smoothed_next());
            let mix = f64::from(params.mix.raw_smoothed_next());

            let xl = buffer.input(0)[i];
            let xr = if stereo { buffer.input(1)[i] } else { 0.0 };

            let w = state.write;
            state.ring[0][w] = xl;
            if stereo {
                state.ring[1][w] = xr;
            }
            let wi = w as isize;
            let dry_l = f64::from(state.ring[0][((wi - lat as isize) & mask) as usize]);
            let dry_r = if stereo {
                f64::from(state.ring[1][((wi - lat as isize) & mask) as usize])
            } else {
                0.0
            };

            // Pan gains: a = pi/4 * spread; p=+1 uses (ca+sa, ca-sa),
            // p=-1 uses (ca-sa, ca+sa), p=0 uses (1, 1).
            let s = (spread * 0.01).clamp(0.0, 1.0);
            let (sa, ca) = (FRAC_PI_4 * s).sin_cos();
            let gp_l = ca + sa;
            let gp_r = ca - sa;

            let mut dms = [0.0_f64; 16];
            match motion {
                2 => {
                    let (sp, cp) = state.phase.sin_cos();
                    for (v, slot) in dms.iter_mut().enumerate().take(voices) {
                        *slot = 15.0 * (sp * state.sine_cphi[v] + cp * state.sine_sphi[v]);
                    }
                }
                1 => {
                    let mut bs = [0.0_f64; 4];
                    let mut bc = [0.0_f64; 4];
                    for k in 0..4 {
                        let (ss, cc) = (SYM_R[k] * state.phase + SYM_A[k]).sin_cos();
                        bs[k] = ss;
                        bc[k] = cc;
                    }
                    for (v, slot) in dms.iter_mut().enumerate().take(voices) {
                        let mut q = 0.0;
                        for k in 0..4 {
                            q += bs[k] * state.sym_c[v][k] + bc[k] * state.sym_s[v][k];
                        }
                        *slot = if v & 1 == 0 { 13.5 * q } else { -13.5 * q };
                    }
                }
                _ => {
                    let mut bs = [0.0_f64; 4];
                    let mut bc = [0.0_f64; 4];
                    for k in 0..4 {
                        let (ss, cc) = (RND_R[k] * state.phase + RND_A[k]).sin_cos();
                        bs[k] = ss;
                        bc[k] = cc;
                    }
                    for (v, slot) in dms.iter_mut().enumerate().take(voices) {
                        let mut q = 0.0;
                        for k in 0..4 {
                            q += bs[k] * state.rnd_c[v][k] + bc[k] * state.rnd_s[v][k];
                        }
                        *slot = 15.0 * q;
                    }
                }
            }

            let mut wet_l = 0.0_f64;
            let mut wet_r = 0.0_f64;
            for (v, &d_raw) in dms.iter().enumerate().take(voices) {
                let d_ms = d_raw.clamp(-15.0, 15.0);
                let d = lat_f + d_ms * sr_ms;
                let tap_l = read_sinc(&state.ring[0], mask, w, d, &state.wtab);
                let (gl, gr) = pan_gains(v, voices, gp_l, gp_r, ca - sa, ca + sa);
                wet_l += gl * tap_l;
                if stereo {
                    let tap_r = read_sinc(&state.ring[1], mask, w, d, &state.wtab);
                    wet_r += gr * tap_r;
                }
            }
            wet_l *= inv_sqrt_v;
            wet_r *= inv_sqrt_v;

            let m = (mix * 0.01).clamp(0.0, 1.0);
            let out_l = (1.0 - m) * dry_l + m * wet_l;
            let out_r = (1.0 - m) * dry_r + m * wet_r;

            state.phase += TAU * rate_hz(motion, detune) / sr;
            state.write = (w + 1) & state.mask;

            buffer.output(0)[i] = if bypass {
                dry_l as f32
            } else {
                flush_denormal(out_l as f32)
            };
            if stereo {
                buffer.output(1)[i] = if bypass {
                    dry_r as f32
                } else {
                    flush_denormal(out_r as f32)
                };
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
                    ui.on_voices_changed(move |v| p.set_plain(P::Voices.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_detune_changed(move |v| p.set_plain(P::Detune.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_spread_changed(move |v| p.set_plain(P::Spread.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_motion_changed(move |i| p.set_plain(P::Motion.id(), f64::from(i)));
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
                    let motion = g(P::Motion.id()).round().clamp(0.0, 2.0) as i32;
                    if ui.get_p_motion() != motion {
                        ui.set_p_motion(motion);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let voices = g(P::Voices.id()) as f32;
                    if (voices - ui.get_p_voices()).abs() > 1.0e-3 {
                        ui.set_p_voices(voices);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let detune = g(P::Detune.id()) as f32;
                    if (detune - ui.get_p_detune()).abs() > 1.0e-3 {
                        ui.set_p_detune(detune);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let spread = g(P::Spread.id()) as f32;
                    if (spread - ui.get_p_spread()).abs() > 1.0e-3 {
                        ui.set_p_spread(spread);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let mix = g(P::Mix.id()) as f32;
                    if (mix - ui.get_p_mix()).abs() > 1.0e-3 {
                        ui.set_p_mix(mix);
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
    unsafe { aura::clap::get_factory::<Ensemble>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, clippy::too_many_lines)]
mod tests {
    use super::*;

    const PARAMS: &str =
        include_str!("../../../../tools/analyzer/references/khs-ensemble/params.json");
    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/khs-ensemble/static.json");
    const LFO: &str =
        include_str!("../../../../tools/analyzer/references/khs-ensemble/lfo.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/khs-ensemble/behavior.json");
    const SR: f64 = 48_000.0;

    // --- minimal JSON helpers for the reference snapshots -----------------------

    fn field_start(json: &str, key: &str) -> usize {
        let pat = format!("\"{key}\"");
        let start = json.find(&pat).unwrap_or_else(|| panic!("key {key} missing"));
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

    /// Inner body of the bracketed value starting at `open` (`{`/`[`).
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

    fn array_objects(arr: &str) -> Vec<&str> {
        let b = arr.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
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

    fn flag(json: &str, key: &str) -> bool {
        field_value(json, key).starts_with("true")
    }

    fn string(json: &str, key: &str) -> String {
        let rest = field_value(json, key);
        let rest = rest.strip_prefix('"').unwrap_or_else(|| panic!("string {key}"));
        let end = rest.find('"').unwrap_or_else(|| panic!("end of {key}"));
        rest[..end].to_string()
    }

    // --- render helpers ---------------------------------------------------------

    fn motion_idx(name: &str) -> usize {
        match name {
            "Random" => 0,
            "Symmetric" => 1,
            _ => 2,
        }
    }

    fn base_params() -> EnsembleParams {
        let p = EnsembleParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p
    }

    fn set_params(
        p: &EnsembleParams,
        voices: usize,
        detune: f32,
        spread: f32,
        mix: f32,
        motion: usize,
    ) {
        p.set_plain(P::Voices.id(), voices as f64);
        p.set_plain(P::Detune.id(), f64::from(detune));
        p.set_plain(P::Spread.id(), f64::from(spread));
        p.set_plain(P::Mix.id(), f64::from(mix));
        p.set_plain(P::Motion.id(), motion as f64);
    }

    fn render_mono_at(params: &EnsembleParams, x: &[f32], sr: f64) -> Vec<f32> {
        params.snap_smoothers();
        let n = x.len();
        let in_buf = [x.to_vec()];
        let mut out_buf = [vec![0.0_f32; n]];
        let in_refs: [&[f32]; 1] = [in_buf[0].as_slice()];
        let mut out_refs: [&mut [f32]; 1] = [out_buf[0].as_mut_slice()];
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Ensemble::init(params, sr);
        Ensemble::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Ensemble::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn render_stereo_at(
        params: &EnsembleParams,
        l: &[f32],
        r: &[f32],
        sr: f64,
    ) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        let n = l.len();
        let in_buf = [l.to_vec(), r.to_vec()];
        let mut out_buf = [vec![0.0_f32; n], vec![0.0_f32; n]];
        let in_refs: [&[f32]; 2] = [in_buf[0].as_slice(), in_buf[1].as_slice()];
        let (o0, o1) = out_buf.split_at_mut(1);
        let mut out_refs: [&mut [f32]; 2] = [o0[0].as_mut_slice(), o1[0].as_mut_slice()];
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Ensemble::init(params, sr);
        Ensemble::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Ensemble::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    /// Process one block on a persistent state (stereo).
    fn run_stereo(
        state: &mut DspState,
        params: &EnsembleParams,
        l: &[f32],
        r: &[f32],
    ) -> (Vec<f32>, Vec<f32>) {
        let n = l.len();
        let in_buf = [l.to_vec(), r.to_vec()];
        let mut out_buf = [vec![0.0_f32; n], vec![0.0_f32; n]];
        let in_refs: [&[f32]; 2] = [in_buf[0].as_slice(), in_buf[1].as_slice()];
        let (o0, o1) = out_buf.split_at_mut(1);
        let mut out_refs: [&mut [f32]; 2] = [o0[0].as_mut_slice(), o1[0].as_mut_slice()];
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(SR, n);
        let _ = Ensemble::process(state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    fn sine_f64(n: usize, freq: f64, amp: f64, phase: f64, sr: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr + phase).sin()) as f32)
            .collect()
    }

    fn max_abs_diff(a: &[f32], b: &[f32]) -> f32 {
        a.iter()
            .zip(b)
            .map(|(&u, &v)| (u - v).abs())
            .fold(0.0_f32, f32::max)
    }

    fn rms(a: &[f32]) -> f64 {
        (a.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / a.len().max(1) as f64).sqrt()
    }

    /// Impulse render at `t0` for the cold / spread / mix snapshot checks.
    fn impulse_pair(n: usize, t0: usize) -> (Vec<f32>, Vec<f32>) {
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        (x.clone(), x)
    }

    // --- reference checks -------------------------------------------------------

    #[test]
    fn metadata_and_defaults_match_reference() {
        let info = Ensemble::info();
        assert_eq!(info.name, "Ensemble.T");
        assert_eq!(info.vendor, "bxtrxyxl");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-ensemble");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-ensemble");
        let p = EnsembleParams::default();
        assert_eq!(Ensemble::latency(&Ensemble::init(&p, SR)), LAT as u32);
        assert_eq!(LAT, 730);

        let pars = object_inner(PARAMS, "parameters");
        let vo = object_inner(pars, "voices");
        assert!((p.get_plain(P::Voices.id()).unwrap() - scalar(vo, "default")).abs() < 1.0e-6);
        let de = object_inner(pars, "detune");
        assert!((p.get_plain(P::Detune.id()).unwrap() - scalar(de, "default")).abs() < 1.0e-6);
        let sp = object_inner(pars, "spread");
        assert!((p.get_plain(P::Spread.id()).unwrap() - scalar(sp, "default")).abs() < 1.0e-6);
        let mx = object_inner(pars, "mix");
        assert!((p.get_plain(P::Mix.id()).unwrap() - scalar(mx, "default")).abs() < 1.0e-6);
        let mo = object_inner(pars, "motion");
        assert_eq!(string(mo, "default"), "Sine");
        assert!((p.get_plain(P::Motion.id()).unwrap() - 2.0).abs() < 1.0e-6);
        assert!(p.get_plain(P::Bypass.id()).unwrap() < 0.5);
        let bp = object_inner(pars, "bypass");
        assert!(!flag(bp, "default"));
        assert!((scalar(STATIC, "latency_samples") - 722.0).abs() < 0.5);
        assert!((scalar(STATIC, "sample_rate") - SR).abs() < 0.5);
    }

    #[test]
    fn cold_delays_match_reference() {
        // Nested differences exactly as in the reference measurement:
        // S[V] = sqrt(V) * y_V(spread 0) = sum_{v<V} t_v, so S[V] - S[V-1]
        // isolates voice V-1 (spread-0 pan gains are 1 for both channels).
        // Voices 0 and 1 come from the hard-panned V = 2, spread 100 render
        // (y_L = t_0, y_R = t_1).
        let t0 = scalar(STATIC, "cold_impulse_t0").round() as usize;
        let base_raw = t0 + LAT - REF_LAT;
        let n = t0 + 2400 + LAT + 16;
        let (xl, xr) = impulse_pair(n, t0);
        let cold = object_inner(STATIC, "cold");
        for mname in ["Random", "Symmetric", "Sine"] {
            let mobj = object_inner(cold, mname);
            let delays = f64_list(mobj, "delays");
            let amps = f64_list(mobj, "peak_amp");
            let pan = string(mobj, "pan");
            assert_eq!(delays.len(), 16);
            let motion = motion_idx(mname);

            let mut sums: Vec<Vec<f64>> = Vec::with_capacity(15);
            for i in 0..15usize {
                let voices = i + 2;
                let p = base_params();
                set_params(&p, voices, 0.0, 0.0, 100.0, motion);
                let (yl, _) = render_stereo_at(&p, &xl, &xr, SR);
                let scale = (voices as f64).sqrt();
                sums.push(yl.iter().map(|&x| scale * f64::from(x)).collect());
            }
            let p2 = base_params();
            set_params(&p2, 2, 0.0, 100.0, 100.0, motion);
            let (u2l, u2r) = render_stereo_at(&p2, &xl, &xr, SR);

            for v in 0..16usize {
                let (kernel, pan_ch): (Vec<f64>, u8) = match v {
                    0 => (u2l.iter().map(|&x| f64::from(x)).collect(), b'+'),
                    1 => (u2r.iter().map(|&x| f64::from(x)).collect(), b'-'),
                    _ => {
                        let d: Vec<f64> = sums[v - 1]
                            .iter()
                            .zip(&sums[v - 2])
                            .map(|(a, b)| a - b)
                            .collect();
                        (d, pan.as_bytes()[v])
                    }
                };
                assert_eq!(pan_ch, pan.as_bytes()[v], "{mname} v{v} pan");
                let mut best_k = base_raw;
                let mut best_abs = 0.0_f64;
                for (k, &vals) in kernel
                    .iter()
                    .enumerate()
                    .take(base_raw + 1500)
                    .skip(base_raw)
                {
                    if vals.abs() > best_abs {
                        best_abs = vals.abs();
                        best_k = k;
                    }
                }
                let j_ours = best_k - base_raw;
                let j_ref = delays[v].round() as usize;
                let off = j_ours as isize - j_ref as isize;
                assert!(
                    off.abs() <= 2,
                    "{mname} v{v} peak offset {off} samples (ref j {j_ref}, ours {j_ours})"
                );
                assert!(
                    (best_abs - amps[v]).abs() < 0.05,
                    "{mname} v{v} amp ref {} got {best_abs:.4}",
                    amps[v]
                );
                // The reference kernel's peak polarity (peak_sign) is
                // interpolator-dependent and not modelled: our windowed sinc
                // always peaks positively. Only |amplitude| is compared.
            }
        }
    }

    #[test]
    fn spread_rows_match_reference() {
        let t0 = scalar(STATIC, "cold_impulse_t0").round() as usize;
        let base = t0 - REF_LAT;
        let n = t0 + 2400 + LAT + 16;
        let (xl, xr) = impulse_pair(n, t0);
        let mut count = 0;
        for row in array_objects(array_inner(STATIC, "spread_rows")) {
            let spread = scalar(row, "spread") as f32;
            let voices = scalar(row, "voices").round() as usize;
            let motion = motion_idx(&string(row, "motion"));
            let p = base_params();
            set_params(&p, voices, 0.0, spread, 100.0, motion);
            let (yl, yr) = render_stereo_at(&p, &xl, &xr, SR);
            for (vname, dkey, lkey, rkey) in [
                ("v0", "v0_delay", "v0_l", "v0_r"),
                ("v1", "v1_delay", "v1_l", "v1_r"),
            ] {
                let j = scalar(row, dkey).round() as usize;
                let idx = LAT + base + j;
                let gl = f64::from(yl[idx]);
                let gr = f64::from(yr[idx]);
                let rl = scalar(row, lkey);
                let rr = scalar(row, rkey);
                assert!(
                    (gl - rl).abs() < 0.05 && (gr - rr).abs() < 0.05,
                    "spread {spread} {vname}: L ref {rl} got {gl:.4}, R ref {rr} got {gr:.4}"
                );
            }
            count += 1;
        }
        assert_eq!(count, 5);
    }

    #[test]
    fn mix_and_bypass_match_reference() {
        let t0 = scalar(STATIC, "cold_impulse_t0").round() as usize;
        let n = t0 + 2400 + LAT + 16;
        let (xl, xr) = impulse_pair(n, t0);
        let mix = object_inner(STATIC, "mix");
        assert!(scalar(mix, "mix0_vs_input_max_abs") < 1.0e-6);
        assert!(scalar(mix, "mix50_linear_residual") < 1.0e-6);
        assert!(scalar(STATIC, "bypass_max_abs_vs_input") < 1.0e-6);

        let render = |m: f32, bypass: bool| {
            let p = base_params();
            set_params(&p, 2, 50.0, 100.0, m, 2);
            if bypass {
                p.set_plain(P::Bypass.id(), 1.0);
            }
            render_stereo_at(&p, &xl, &xr, SR)
        };
        let (y0l, y0r) = render(0.0, false);
        let (y50l, y50r) = render(50.0, false);
        let (y100l, y100r) = render(100.0, false);
        let (ybl, ybr) = render(50.0, true);

        for (name, y0, ybl, ybr, kb) in [("L", &y0l, &ybl, &y0r, 0), ("R", &y0r, &ybr, &y0l, 0)] {
            let _ = kb;
            let mut worst_mix = 0.0_f64;
            let mut worst_bypass = 0.0_f64;
            for k in 0..n - LAT {
                let xv = f64::from(xl[k]);
                let d0 = f64::from(y0[LAT + k]) - xv;
                worst_mix = worst_mix.max(d0.abs());
                let db = f64::from(ybl[LAT + k]) - xv;
                worst_bypass = worst_bypass.max(db.abs());
            }
            assert!(worst_mix < 1.0e-6, "mix0 {name} passthrough {worst_mix}");
            assert!(worst_bypass < 1.0e-6, "bypass {name} passthrough {worst_bypass}");
            let _ = ybr;
        }
        let mut residual = 0.0_f64;
        for k in 0..n {
            let mid = 0.5 * (f64::from(y0l[k]) + f64::from(y100l[k]));
            residual = residual.max((f64::from(y50l[k]) - mid).abs());
            let midr = 0.5 * (f64::from(y0r[k]) + f64::from(y100r[k]));
            residual = residual.max((f64::from(y50r[k]) - midr).abs());
        }
        assert!(residual < 1.0e-6, "mix50 linear residual {residual}");
    }

    /// Reference LFO trajectory statistics: 1 kHz carrier demodulated with a
    /// 64-sample Hann window (hop 4), 0.2 s skip, linear trend removed.
    fn demod_stats(y: &[f32], f: f64) -> (f64, f64) {
        const WIN: usize = 64;
        const HOP: usize = 4;
        let n = y.len();
        let mut wk = [(0.0_f64, 0.0_f64); WIN];
        let mut wsum = 0.0_f64;
        for (k, slot) in wk.iter_mut().enumerate() {
            let w = 0.5 - 0.5 * (2.0 * PI * k as f64 / (WIN as f64 - 1.0)).cos();
            wsum += w;
            let ph = -TAU * f * k as f64 / SR;
            *slot = (w * ph.cos(), w * ph.sin());
        }
        let mut ts: Vec<f64> = Vec::new();
        let mut taus: Vec<f64> = Vec::new();
        let mut prev_phase = 0.0_f64;
        let mut have_prev = false;
        let mut wrap = 0.0_f64;
        let mut a = 0usize;
        while a + WIN <= n {
            let mut re = 0.0_f64;
            let mut im = 0.0_f64;
            for k in 0..WIN {
                let v = f64::from(y[a + k]) / wsum;
                re += v * wk[k].0;
                im += v * wk[k].1;
            }
            let phase = im.atan2(re);
            if have_prev {
                let mut dph = phase - prev_phase;
                while dph > PI {
                    dph -= TAU;
                    wrap -= TAU;
                }
                while dph < -PI {
                    dph += TAU;
                    wrap += TAU;
                }
                prev_phase = phase;
                let up = phase + wrap;
                let start = (a + WIN / 2) as f64;
                if start > 0.2 * SR {
                    ts.push(start);
                    taus.push(-up / (TAU * f) * SR);
                }
            } else {
                prev_phase = phase;
                have_prev = true;
            }
            a += HOP;
        }
        let m = ts.len() as f64;
        let mx = ts.iter().sum::<f64>() / m;
        let my = taus.iter().sum::<f64>() / m;
        let sxx: f64 = ts.iter().map(|x| (x - mx).powi(2)).sum();
        let sxy: f64 = ts.iter().zip(&taus).map(|(x, y)| (x - mx) * (y - my)).sum();
        let slope = sxy / sxx;
        let mut v: Vec<f64> = ts
            .iter()
            .zip(&taus)
            .map(|(x, y)| y - (my + slope * (x - mx)))
            .collect();
        let mean: f64 = v.iter().sum::<f64>() / m;
        for z in &mut v {
            *z -= mean;
        }
        let hi = v.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let lo = v.iter().cloned().fold(f64::INFINITY, f64::min);
        let p2p_ms = (hi - lo) / (SR / 1000.0);
        let rms_ms = (v.iter().map(|z| z * z).sum::<f64>() / m).sqrt() / (SR / 1000.0);
        (p2p_ms, rms_ms)
    }

    #[test]
    fn lfo_trajectories_match_reference() {
        let n = 8 * SR as usize;
        let x = sine_f64(n, 1000.0, 0.25, 0.0, SR);
        let rows = array_objects(array_inner(LFO, "rows"));
        assert_eq!(rows.len(), 12);
        let mut checked = 0usize;
        for row in rows {
            let mname = string(row, "motion");
            let det = scalar(row, "detune");
            let rp = scalar(row, "p2p_ms");
            let rr = scalar(row, "rms_ms");
            let tol = if mname == "Sine" {
                if det < 25.0 {
                    // The 8 s window is shorter than one 0.0406 Hz cycle; the
                    // detrended p2p/rms is dominated by the window phase.
                    continue;
                }
                0.12
            } else {
                0.20
            };
            let p = base_params();
            set_params(&p, 2, det as f32, 100.0, 100.0, motion_idx(&mname));
            let y = render_mono_at(&p, &x, SR);
            let (p2p_ms, rms_ms) = demod_stats(&y, 1000.0);
            let ep = (p2p_ms / rp - 1.0).abs();
            let er = (rms_ms / rr - 1.0).abs();
            assert!(
                ep <= tol,
                "{mname} det {det} p2p ref {rp} got {p2p_ms:.2} ({:.1}% > {:.0}%)",
                ep * 100.0,
                tol * 100.0
            );
            assert!(
                er <= tol,
                "{mname} det {det} rms ref {rr} got {rms_ms:.2} ({:.1}% > {:.0}%)",
                er * 100.0,
                tol * 100.0
            );
            checked += 1;
        }
        assert_eq!(checked, 11);
    }

    #[test]
    fn behavior_matches_reference() {
        let n = 24_000usize;
        let x = sine_f64(n, 1000.0, 0.25, 0.1, SR);
        let z = vec![0.0_f32; n];
        let p = base_params();
        set_params(&p, 2, 50.0, 100.0, 100.0, 2);

        // Channel isolation: an L-only input never reaches R and vice versa.
        let (yl, yr) = render_stereo_at(&p, &x, &z, SR);
        assert_eq!(yr.iter().fold(0.0_f32, |a, &v| a.max(v.abs())), 0.0);
        assert!(rms(&yl[LAT..]) > 0.05, "L-only wet silent");
        let (yl2, yr2) = render_stereo_at(&p, &z, &x, SR);
        assert_eq!(yl2.iter().fold(0.0_f32, |a, &v| a.max(v.abs())), 0.0);
        assert!(rms(&yr2[LAT..]) > 0.05, "R-only wet silent");

        // RMS conservation on a 1 kHz sine at detune 100, V = 2. The probe
        // slices [4000..) of the PDC-aligned output, i.e. our raw output
        // shifted left by our latency; render the extra latency tail.
        let n2 = SR as usize / 2;
        let n3 = n2 + LAT;
        let s = sine_f64(n3, 1000.0, 0.25, 0.0, SR);
        let z3 = vec![0.0_f32; n3];
        let in_rms = 0.25 / 2.0_f64.sqrt();
        let rr = object_inner(BEHAVIOR, "rms_ratio");
        let p0 = base_params();
        set_params(&p0, 2, 100.0, 0.0, 100.0, 2);
        let (y0l, _) = render_stereo_at(&p0, &s, &z3, SR);
        let r0 = rms(&y0l[LAT + 4000..LAT + n2]) / in_rms;
        let r0_ref = scalar(rr, "spread0_l");
        assert!(
            (r0 - r0_ref).abs() < 0.08,
            "spread0_l ref {r0_ref} got {r0:.4}"
        );
        let p1 = base_params();
        set_params(&p1, 2, 100.0, 100.0, 100.0, 2);
        let (y1l, y1r) = render_stereo_at(&p1, &s, &z3, SR);
        let rl = rms(&y1l[LAT + 4000..LAT + n2]) / in_rms;
        let rl_ref = scalar(rr, "spread100_l");
        assert!((rl - rl_ref).abs() < 0.08, "spread100_l ref {rl_ref} got {rl:.4}");
        let rright = rms(&y1r[LAT + 4000..LAT + n2]) / in_rms;
        let rright_ref = scalar(rr, "spread100_r");
        assert!(
            (rright - rright_ref).abs() < 0.01,
            "spread100_r ref {rright_ref} got {rright:.4}"
        );

        // Odd voice count centres voice 1 (measured rule): gains 1 / 1.
        let (a, b) = pan_gains(1, 3, 1.5, 0.5, 0.5, 1.5);
        assert!((a - 1.0).abs() < 1.0e-12 && (b - 1.0).abs() < 1.0e-12);
        let (c, d) = pan_gains(1, 2, 1.5, 0.5, 0.5, 1.5);
        assert!((c - 0.5).abs() < 1.0e-12 && (d - 1.5).abs() < 1.0e-12);
    }

    #[test]
    fn silence_auto_bypass_matches_full_render() {
        let t0 = scalar(STATIC, "cold_impulse_t0").round() as usize;
        let n = t0 + 2400 + LAT + 16;
        let (xl, xr) = impulse_pair(n, t0);
        let p = base_params();
        set_params(&p, 2, 50.0, 100.0, 100.0, 2);
        let (full_l, full_r) = render_stereo_at(&p, &xl, &xr, SR);

        p.snap_smoothers();
        let mut st = Ensemble::init(&p, SR);
        Ensemble::reset(&mut st, &p, &AudioConfig::new(SR, 64));
        let mut out_l = Vec::with_capacity(n);
        let mut out_r = Vec::with_capacity(n);
        let mut pos = 0usize;
        let mut silent_blocks = 0usize;
        while pos < n {
            let chunk = (n - pos).min(7777);
            let mut bl = vec![0.0_f32; chunk];
            let mut br = vec![0.0_f32; chunk];
            if (pos..pos + chunk).contains(&t0) {
                bl[t0 - pos] = 1.0;
                br[t0 - pos] = 1.0;
            } else if pos + chunk <= t0 {
                silent_blocks += 1;
            }
            let (l, r) = run_stereo(&mut st, &p, &bl, &br);
            out_l.extend(l);
            out_r.extend(r);
            pos += chunk;
        }
        assert!(silent_blocks >= 4, "expected leading silent blocks, got {silent_blocks}");
        assert!(
            max_abs_diff(&out_l, &full_l) < 1.0e-6,
            "split L mismatch {}",
            max_abs_diff(&out_l, &full_l)
        );
        assert!(
            max_abs_diff(&out_r, &full_r) < 1.0e-6,
            "split R mismatch {}",
            max_abs_diff(&out_r, &full_r)
        );
    }

    #[test]
    fn parameters_smooth_without_zipper() {
        let n = 9600;
        let x = sine_f64(n, 1000.0, 0.1, 0.3, SR);

        let dry_p = base_params();
        set_params(&dry_p, 2, 50.0, 100.0, 0.0, 2);
        dry_p.snap_smoothers();
        let y_dry = {
            let mut st = Ensemble::init(&dry_p, SR);
            Ensemble::reset(&mut st, &dry_p, &AudioConfig::new(SR, n));
            let (l, _) = run_stereo(&mut st, &dry_p, &x, &x);
            l
        };
        let wet_p = base_params();
        set_params(&wet_p, 2, 50.0, 100.0, 100.0, 2);
        wet_p.snap_smoothers();
        let y_wet = {
            let mut st = Ensemble::init(&wet_p, SR);
            Ensemble::reset(&mut st, &wet_p, &AudioConfig::new(SR, n));
            let (l, _) = run_stereo(&mut st, &wet_p, &x, &x);
            l
        };

        let p = base_params();
        set_params(&p, 2, 50.0, 100.0, 0.0, 2);
        p.snap_smoothers();
        p.set_plain(P::Mix.id(), 100.0);
        let mut st = Ensemble::init(&p, SR);
        Ensemble::reset(&mut st, &p, &AudioConfig::new(SR, n));
        let (y, _) = run_stereo(&mut st, &p, &x, &x);

        let diff = |a: &[f32], b: &[f32], i0: usize, i1: usize| -> f64 {
            a[i0..i1]
                .iter()
                .zip(&b[i0..i1])
                .map(|(&u, &v)| (f64::from(u) - f64::from(v)).powi(2))
                .sum::<f64>()
                .sqrt()
        };
        let early_dry = diff(&y, &y_dry, 0, 400);
        let early_wet = diff(&y, &y_wet, 0, 400);
        let late_dry = diff(&y, &y_dry, 8000, 9600);
        let late_wet = diff(&y, &y_wet, 8000, 9600);
        assert!(
            early_dry < early_wet * 0.9,
            "early not near dry: dry {early_dry} wet {early_wet}"
        );
        assert!(
            late_wet < late_dry * 0.05,
            "late not settled: dry {late_dry} wet {late_wet}"
        );
        assert!(diff(&y, &y_wet, 0, 50) > 1.0e-3, "mix jumped immediately");
    }

    #[test]
    fn block_split_matches_single_call() {
        let n = 5000;
        let x = sine_f64(n, 440.0, 0.2, 0.0, SR);
        let p = base_params();
        set_params(&p, 4, 50.0, 70.0, 80.0, 1);
        let (sl, sr) = render_stereo_at(&p, &x, &x, SR);
        let split = 1234;
        p.snap_smoothers();
        let mut st = Ensemble::init(&p, SR);
        Ensemble::reset(&mut st, &p, &AudioConfig::new(SR, split));
        let (mut bl, mut br) = run_stereo(&mut st, &p, &x[..split], &x[..split]);
        let (l2, r2) = run_stereo(&mut st, &p, &x[split..], &x[split..]);
        bl.extend(l2);
        br.extend(r2);
        assert!(
            max_abs_diff(&sl, &bl) < 1.0e-6,
            "L block split mismatch {}",
            max_abs_diff(&sl, &bl)
        );
        assert!(
            max_abs_diff(&sr, &br) < 1.0e-6,
            "R block split mismatch {}",
            max_abs_diff(&sr, &br)
        );
    }
}
