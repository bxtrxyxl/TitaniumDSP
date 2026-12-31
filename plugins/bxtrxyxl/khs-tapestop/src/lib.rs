//! TapeStop.T (kHs Tape Stop reference): tape-stop transport.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-tapestop/`
//! (48 kHz, pedalboard VST3 host, raw parameter values, 16-sample probes):
//! - Reported latency 7 samples; steady Play output = `x[n-7]` (after the
//!   230-sample smoothstep startup fade), steady Pause output = exact zeros,
//!   bypass outputs `x[n-7]`.
//! - Transport position `x` in `[0, 1]` (0 = Play, 1 = Pause) moves linearly
//!   toward the current target at `1/(T*SR)` per sample, `T = start_time`
//!   when moving to Play and `stop_time` when moving to Pause. Speed
//!   `v(x) = 1 - x^curve`; the read pointer advances `v` source samples per
//!   output sample so its lag grows by `(1 - v) = x^curve` per sample.
//! - The read pointer is resampled with a 16-tap windowed sinc
//!   `sinc(u) * hann(u / 8)` (radius 8 source samples, no normalisation): the
//!   growing lag darkens the spectrum exactly like the reference.
//! - A 1-pole high-pass with `fc = 7.3 + 63.5 * x^curve` Hz runs during the
//!   ramps and the Play crossfade (`fc = 70.8` there, no HPF in the final
//!   fade-out). Stop ramp starts with `lp = 0`; start ramp starts with
//!   `lp = r` (first sample zero) — matches the measured DC rejection.
//! - Reaching Pause: 254-sample fade `(1 - u)^2.65` from the frozen last
//!   ramp sample, then exact zeros. Reaching Play: 238-sample smoothstep
//!   crossfade to dry `x[n-7]`, then `lag = 7`, `startup = done`.
//! - Reversal mid-ramp simply flips the target; the lag keeps accumulating
//!   and the x = 0 / x = 1 snap rules run when an endpoint is reached.
//! - Channels share the transport but have independent rings and HPF state.
//!
//! Approximations (see NOTES.md): the reference parameter mapping for times
//! is exponential while AURA `linear(0, 2000)` plain ms is used; the
//! interpolator uses a 1024-step linearly interpolated kernel table; the
//! startup/crossfade/fade lengths are the measured 48 kHz sample counts
//! scaled linearly with the sample rate; the block-size dependence of the
//! reference (its parameter/startup handling is per host block) is not
//! reproduced — the replica is block-size independent and matches the
//! 16-sample probe protocol.

use std::f64::consts::PI;

use aura::prelude::*;
use dsp_core::flush_denormal;

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use TapeStopParamsParamId as P;

/// Reported latency in samples at 48 kHz.
const LAT: usize = 7;
/// Ring buffer length (power of two). The worst case is two full 2 s ramps
/// at curve 0.25: `2 * 2000 ms * 48 kHz / 1.25 = 153600` samples.
const RING_LEN: usize = 1 << 18;
/// Interpolator radius in source samples (`|u| < 8`).
const SINC_R: f64 = 8.0;
/// Interpolator taps per output sample.
const TAPS: usize = 16;
/// Fractional positions per sample in the kernel table.
const FRAC_N: usize = 1024;
/// Startup fade-in length at 48 kHz (smoothstep, measured window 0..230).
const STARTUP_LEN: f64 = 230.0;
/// Play snap crossfade length at 48 kHz (measured 4.958 ms = 238 samples).
const CROSS_LEN: f64 = 238.0;
/// Pause fade-out length at 48 kHz (measured 254 nonzero samples).
const FADE_LEN: f64 = 254.0;
/// Exponent of the Pause fade-out `(1 - u)^2.65`.
const FADE_POW: f64 = 2.65;
/// HPF corner range during ramps: `fc = FC_MIN + (FC_MAX - FC_MIN) * x^curve`.
const FC_MIN: f64 = 7.3;
const FC_MAX: f64 = 63.5;

const PH_PLAY: u8 = 0;
const PH_PAUSE: u8 = 1;
const PH_RAMP: u8 = 2;
const PH_CROSS: u8 = 3;
const PH_FADE: u8 = 4;

#[derive(Params)]
pub struct TapeStopParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(id = 2, name = "Play", range = "discrete(0, 1)", default = 1, unit = "none")]
    pub play: IntParam,
    #[param(
        id = 3,
        name = "Start Time",
        range = "linear(0, 2000)",
        default = 200.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub start_time: FloatParam,
    #[param(
        id = 4,
        name = "Stop Time",
        range = "linear(0, 2000)",
        default = 200.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub stop_time: FloatParam,
    #[param(
        id = 5,
        name = "Curve",
        range = "linear(0.25, 4)",
        default = 1.0,
        unit = "none",
        smooth = "exp(20)"
    )]
    pub curve: FloatParam,
}

/// TapeStop.T plugin logic marker type.
pub struct TapeStop;

#[inline]
fn smoothstep(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Windowed-sinc interpolation kernel `sinc(u) * hann(u / 8)`, radius 8.
fn kernel(u: f64) -> f64 {
    let au = u.abs();
    if au >= SINC_R {
        return 0.0;
    }
    let sinc = if au < 1.0e-12 {
        1.0
    } else {
        (PI * u).sin() / (PI * u)
    };
    sinc * 0.5 * (1.0 + (PI * u / SINC_R).cos())
}

/// Kernel table: row `fi` is fractional offset `f = fi / FRAC_N`; tap `m`
/// reads source sample `j = floor(q) - 7 + m`, so `u = f + 7 - m`.
fn build_wtab() -> Vec<[f64; TAPS]> {
    let mut tab = vec![[0.0_f64; TAPS]; FRAC_N + 1];
    for (fi, row) in tab.iter_mut().enumerate() {
        let f = fi as f64 / FRAC_N as f64;
        for (m, slot) in row.iter_mut().enumerate() {
            *slot = kernel(f + 7.0 - m as f64);
        }
    }
    tab
}

/// Output of one processed sample: wet/transport result plus the delayed dry
/// signal used by bypass.
struct SampleOut {
    out_l: f64,
    out_r: f64,
    dry_l: f64,
    dry_r: f64,
}

pub struct DspState {
    sr_f: f64,
    mask: usize,
    write: usize,
    pos: u64,
    ring: [Vec<f32>; 2],
    wtab: Vec<[f64; TAPS]>,
    phase: u8,
    x: f64,
    lag: f64,
    lp: [f64; 2],
    lp_init: [bool; 2],
    frozen: [f64; 2],
    startup: usize,
    cs: usize,
    fs: usize,
    startup_len: usize,
    cross_len: usize,
    fade_len: usize,
}

impl DspState {
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss, clippy::cast_sign_loss)]
    fn new(sr: f32, play: bool) -> Self {
        let sr = f64::from(sr.max(1.0));
        let scale = sr / 48_000.0;
        let (phase, x) = if play { (PH_PLAY, 0.0) } else { (PH_PAUSE, 1.0) };
        Self {
            sr_f: sr,
            mask: RING_LEN - 1,
            write: 0,
            pos: 0,
            ring: [vec![0.0_f32; RING_LEN], vec![0.0_f32; RING_LEN]],
            wtab: build_wtab(),
            phase,
            x,
            lag: LAT as f64,
            lp: [0.0; 2],
            lp_init: [true; 2],
            frozen: [0.0; 2],
            startup: 0,
            cs: 0,
            fs: 0,
            startup_len: (STARTUP_LEN * scale).round().max(1.0) as usize,
            cross_len: (CROSS_LEN * scale).round().max(1.0) as usize,
            fade_len: (FADE_LEN * scale).round().max(1.0) as usize,
        }
    }

    /// Read the channel ring at `q = pos - lag` with the 16-tap windowed sinc.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn resample(ring: &[f32], wtab: &[[f64; TAPS]], mask: usize, pos: u64, lag: f64) -> f64 {
        let lc = lag.ceil();
        let i0 = pos as i64 - lc as i64;
        let f = (lc - lag).max(0.0);
        let xf = f * FRAC_N as f64;
        let fi = (xf as usize).min(FRAC_N - 1);
        let a = xf - fi as f64;
        let w0 = &wtab[fi];
        let w1 = &wtab[fi + 1];
        let base = i0 - 7;
        let mut s = 0.0_f64;
        for m in 0..TAPS {
            let h = w0[m] + a * (w1[m] - w0[m]);
            let idx = ((base + m as i64) & mask as i64) as usize;
            s += h * f64::from(ring[idx]);
        }
        s
    }

    /// 1-pole high-pass `y = r - lp`, `lp += a*(r - lp)` with
    /// `a = 1 - exp(-2*pi*fc/SR)`. First call after `lp_init = false` seeds
    /// `lp = r` (the high-pass starts from silence).
    fn hpf(&mut self, ch: usize, r: f64, fc: f64) -> f64 {
        let a = 1.0 - (-2.0 * PI * fc / self.sr_f).exp();
        if !self.lp_init[ch] {
            self.lp[ch] = r;
            self.lp_init[ch] = true;
        }
        self.lp[ch] += a * (r - self.lp[ch]);
        r - self.lp[ch]
    }

    /// One ramp sample: move `x`, grow the lag, resample and high-pass.
    #[allow(clippy::cast_possible_truncation)]
    fn ramp_step(
        &mut self,
        stereo: bool,
        target: u8,
        curve: f64,
        start_ms: f64,
        stop_ms: f64,
    ) -> (f64, f64) {
        let t_ms = if target == 0 {
            start_ms.clamp(0.0, 2000.0)
        } else {
            stop_ms.clamp(0.0, 2000.0)
        };
        let t_smp = t_ms * self.sr_f / 1000.0;
        if t_smp <= 0.0 {
            self.x = f64::from(target);
        } else if target == 0 {
            self.x = (self.x - 1.0 / t_smp).max(0.0);
        } else {
            self.x = (self.x + 1.0 / t_smp).min(1.0);
        }
        let xc = if self.x <= 0.0 { 0.0 } else { self.x.powf(curve) };
        self.lag += xc;
        let max_lag = (RING_LEN - TAPS - 8) as f64;
        if self.lag > max_lag {
            self.lag = max_lag;
        }
        let fc = FC_MIN + FC_MAX * xc;
        let mut outs = [0.0_f64; 2];
        let chs = if stereo { 2 } else { 1 };
        for ch in 0..chs {
            let r = Self::resample(&self.ring[ch], &self.wtab, self.mask, self.pos, self.lag);
            outs[ch] = self.hpf(ch, r, fc);
        }
        if target == 0 && self.x <= 0.0 {
            self.phase = PH_CROSS;
            self.cs = 0;
        } else if target == 1 && self.x >= 1.0 {
            self.frozen = outs;
            self.fs = 0;
            self.phase = PH_FADE;
        }
        (outs[0], outs[1])
    }

    #[allow(clippy::too_many_arguments, clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn step(
        &mut self,
        in_l: f64,
        in_r: f64,
        stereo: bool,
        play: bool,
        curve: f64,
        start_ms: f64,
        stop_ms: f64,
    ) -> SampleOut {
        let w = self.write;
        self.ring[0][w] = in_l as f32;
        if stereo {
            self.ring[1][w] = in_r as f32;
        }
        let mask = self.mask;
        let dry_idx = (w + RING_LEN - LAT) & mask;
        let dry_l = f64::from(self.ring[0][dry_idx]);
        let dry_r = if stereo {
            f64::from(self.ring[1][dry_idx])
        } else {
            0.0
        };
        let target: u8 = if play { 0 } else { 1 };
        let curve = curve.clamp(0.25, 4.0);
        let mut out_l = 0.0_f64;
        let mut out_r = 0.0_f64;
        match self.phase {
            PH_PLAY => {
                if target == 1 {
                    self.phase = PH_RAMP;
                    self.x = 0.0;
                    self.lag = LAT as f64;
                    self.lp = [0.0; 2];
                    self.lp_init = [true; 2];
                    let (l, r) = self.ramp_step(stereo, target, curve, start_ms, stop_ms);
                    out_l = l;
                    out_r = r;
                } else {
                    let g = if self.startup < self.startup_len {
                        self.startup += 1;
                        smoothstep(self.startup as f64 / self.startup_len as f64)
                    } else {
                        1.0
                    };
                    out_l = dry_l * g;
                    out_r = dry_r * g;
                }
            }
            PH_PAUSE => {
                if target == 0 {
                    self.phase = PH_RAMP;
                    self.x = 1.0;
                    self.lag = LAT as f64;
                    self.lp = [0.0; 2];
                    self.lp_init = [false; 2];
                    let (l, r) = self.ramp_step(stereo, target, curve, start_ms, stop_ms);
                    out_l = l;
                    out_r = r;
                }
            }
            PH_RAMP => {
                let (l, r) = self.ramp_step(stereo, target, curve, start_ms, stop_ms);
                out_l = l;
                out_r = r;
            }
            PH_CROSS => {
                self.cs += 1;
                let fc = FC_MIN + FC_MAX; // x = 1 in the Play snap: 70.8 Hz
                let wgt = smoothstep(self.cs as f64 / self.cross_len as f64);
                let chs = if stereo { 2 } else { 1 };
                let mut ys = [0.0_f64; 2];
                for ch in 0..chs {
                    let r = Self::resample(&self.ring[ch], &self.wtab, mask, self.pos, self.lag);
                    ys[ch] = self.hpf(ch, r, fc);
                }
                out_l = (1.0 - wgt) * ys[0] + wgt * dry_l;
                out_r = if stereo {
                    (1.0 - wgt) * ys[1] + wgt * dry_r
                } else {
                    0.0
                };
                if self.cs >= self.cross_len {
                    self.phase = PH_PLAY;
                    self.lag = LAT as f64;
                    self.lp = [0.0; 2];
                    self.startup = self.startup_len;
                }
            }
            PH_FADE => {
                self.fs += 1;
                if self.fs <= self.fade_len {
                    let g = (1.0 - self.fs as f64 / (self.fade_len as f64 + 1.0)).powf(FADE_POW);
                    out_l = self.frozen[0] * g;
                    out_r = if stereo { self.frozen[1] * g } else { 0.0 };
                } else {
                    self.phase = PH_PAUSE;
                    self.x = 1.0;
                }
            }
            _ => {}
        }
        self.write = (w + 1) & mask;
        self.pos = self.pos.wrapping_add(1);
        SampleOut {
            out_l,
            out_r,
            dry_l,
            dry_r,
        }
    }
}

impl PluginLogic for TapeStop {
    type Params = TapeStopParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "TapeStop.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-tapestop",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-tapestop";
        info.vst3_id = "com.bxtrxyxl.studio.khs-tapestop";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(params: &Self::Params, sample_rate: f64) -> Self::DspState {
        DspState::new(sample_rate as f32, params.play.value() != 0)
    }

    fn reset(state: &mut Self::DspState, params: &Self::Params, config: &AudioConfig) {
        *state = DspState::new(config.sample_rate as f32, params.play.value() != 0);
    }

    fn latency(state: &Self::DspState) -> u32 {
        let _ = state;
        LAT as u32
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

        // Raw input peak for the silence fast path.
        let mut peak = 0.0_f32;
        let chs_in = if stereo { 2 } else { 1 };
        for c in 0..chs_in {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }
        let silent = peak < 1.0e-20;
        let bypass = params.bypass.value();

        for i in 0..n {
            let curve = f64::from(params.curve.raw_smoothed_next());
            let start_ms = f64::from(params.start_time.raw_smoothed_next());
            let stop_ms = f64::from(params.stop_time.raw_smoothed_next());
            let play = params.play.value() != 0;
            let in_l = if silent {
                0.0
            } else {
                f64::from(buffer.input(0)[i])
            };
            let in_r = if stereo && !silent {
                f64::from(buffer.input(1)[i])
            } else {
                0.0
            };
            let res = state.step(in_l, in_r, stereo, play, curve, start_ms, stop_ms);
            let (ol, or) = if bypass {
                (res.dry_l, res.dry_r)
            } else {
                (res.out_l, res.out_r)
            };
            buffer.output(0)[i] = flush_denormal(ol as f32);
            if stereo {
                buffer.output(1)[i] = flush_denormal(or as f32);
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
                    ui.on_play_changed(move |i| p.set_plain(P::Play.id(), f64::from(i)));
                    let p = ctx.params.clone();
                    ui.on_start_changed(move |v| p.set_plain(P::StartTime.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_stop_changed(move |v| p.set_plain(P::StopTime.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_curve_changed(move |v| p.set_plain(P::Curve.id(), f64::from(v)));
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
                    let play = if g(P::Play.id()) > 0.5 { 1i32 } else { 0i32 };
                    if ui.get_p_play() != play {
                        ui.set_p_play(play);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let start = g(P::StartTime.id()) as f32;
                    if (start - ui.get_p_start()).abs() > 1.0e-3 {
                        ui.set_p_start(start);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let stop = g(P::StopTime.id()) as f32;
                    if (stop - ui.get_p_stop()).abs() > 1.0e-3 {
                        ui.set_p_stop(stop);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let curve = g(P::Curve.id()) as f32;
                    if (curve - ui.get_p_curve()).abs() > 1.0e-3 {
                        ui.set_p_curve(curve);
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
    unsafe { aura::clap::get_factory::<TapeStop>(c"clap.plugin-factory".as_ptr()) }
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
        include_str!("../../../../tools/analyzer/references/khs-tapestop/params.json");
    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/khs-tapestop/static.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/khs-tapestop/behavior.json");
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

    fn sub_arrays(arr: &str) -> Vec<&str> {
        let b = arr.as_bytes();
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < b.len() {
            if b[i] == b'[' {
                let body = enclosed(arr, i, b'[', b']');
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

    fn pairs(json: &str, key: &str) -> Vec<[f64; 2]> {
        sub_arrays(array_inner(json, key))
            .iter()
            .map(|row| {
                let v: Vec<f64> = row.split(',').map(parse_num).collect();
                [v[0], v[1]]
            })
            .collect()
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

    fn base_params() -> TapeStopParams {
        let p = TapeStopParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p
    }

    fn set_time(p: &TapeStopParams, ms: f64) {
        p.set_plain(P::StartTime.id(), ms);
        p.set_plain(P::StopTime.id(), ms);
    }

    fn run_block(
        state: &mut DspState,
        params: &TapeStopParams,
        l: &[f32],
        r: Option<&[f32]>,
    ) -> (Vec<f32>, Vec<f32>) {
        let n = l.len();
        let mut out_l = vec![0.0_f32; n];
        let mut out_r = vec![0.0_f32; n];
        let mut ctx = ProcessContext::new(SR, n);
        if let Some(rr) = r {
            let in_l = l.to_vec();
            let in_r = rr.to_vec();
            let in_refs: [&[f32]; 2] = [in_l.as_slice(), in_r.as_slice()];
            let mut out_refs: [&mut [f32]; 2] = [out_l.as_mut_slice(), out_r.as_mut_slice()];
            let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
            let _ = TapeStop::process(state, params, &mut buffer, &mut ctx);
        } else {
            let in_l = l.to_vec();
            let in_refs: [&[f32]; 1] = [in_l.as_slice()];
            let mut out_refs: [&mut [f32]; 1] = [out_l.as_mut_slice()];
            let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
            let _ = TapeStop::process(state, params, &mut buffer, &mut ctx);
        }
        (out_l, out_r)
    }

    /// Block-stream a render like the 16-sample pedalboard probe: `events`
    /// are `(sample index, play plain value)` applied when a block starts at
    /// (or after) that sample.
    fn render_stream(
        params: &TapeStopParams,
        l: &[f32],
        r: Option<&[f32]>,
        events: &[(usize, f64)],
        block: usize,
    ) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        let initial_play = params.get_plain(P::Play.id()).unwrap_or(1.0);
        let mut st = TapeStop::init(params, SR);
        TapeStop::reset(&mut st, params, &AudioConfig::new(SR, block.max(1)));
        let n = l.len();
        let mut out_l = vec![0.0_f32; n];
        let mut out_r = vec![0.0_f32; n];
        let mut ev = events.to_vec();
        ev.sort_by_key(|e| e.0);
        let mut ei = 0usize;
        let mut pos = 0usize;
        while pos < n {
            while ei < ev.len() && ev[ei].0 <= pos {
                params.set_plain(P::Play.id(), ev[ei].1);
                ei += 1;
            }
            let blk = block.min(n - pos);
            let seg_r = r.map(|rr| &rr[pos..pos + blk]);
            let (yl, yr) = run_block(&mut st, params, &l[pos..pos + blk], seg_r);
            out_l[pos..pos + blk].copy_from_slice(&yl);
            out_r[pos..pos + blk].copy_from_slice(&yr);
            pos += blk;
        }
        // Leave the shared params as they were so callers can reuse them.
        params.set_plain(P::Play.id(), initial_play);
        (out_l, out_r)
    }

    fn noise(n: usize, amp: f64, seed: u32) -> Vec<f32> {
        let mut s = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let u = f64::from(s >> 8) / f64::from(1_u32 << 24);
                ((u - 0.5) * 2.0 * amp) as f32
            })
            .collect()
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

    fn median(v: &[f64]) -> f64 {
        let mut s = v.to_vec();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let m = s.len() / 2;
        if s.len() % 2 == 0 {
            0.5 * (s[m - 1] + s[m])
        } else {
            s[m]
        }
    }

    // --- analytic-signal demodulation (mirrors tapestop_refs.py) ----------------

    fn fft(re: &mut [f64], im: &mut [f64], inverse: bool) {
        let n = re.len();
        let mut j = 0usize;
        for i in 1..n {
            let mut bit = n >> 1;
            while j & bit != 0 {
                j ^= bit;
                bit >>= 1;
            }
            j ^= bit;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2usize;
        while len <= n {
            let ang = (if inverse { 2.0 } else { -2.0 }) * PI / len as f64;
            let (ws, wc) = ang.sin_cos();
            let half = len >> 1;
            let mut i = 0usize;
            while i < n {
                let mut wr = 1.0_f64;
                let mut wi = 0.0_f64;
                for k in 0..half {
                    let (ur, ui) = (re[i + k], im[i + k]);
                    let (vr0, vi0) = (re[i + k + half], im[i + k + half]);
                    let vr = vr0 * wr - vi0 * wi;
                    let vi = vr0 * wi + vi0 * wr;
                    re[i + k] = ur + vr;
                    im[i + k] = ui + vi;
                    re[i + k + half] = ur - vr;
                    im[i + k + half] = ui - vi;
                    let nwr = wr * wc - wi * ws;
                    wi = wr * ws + wi * wc;
                    wr = nwr;
                }
                i += len;
            }
            len <<= 1;
        }
        if inverse {
            let inv = 1.0 / n as f64;
            for v in re.iter_mut() {
                *v *= inv;
            }
            for v in im.iter_mut() {
                *v *= inv;
            }
        }
    }

    /// Instantaneous playback speed and read-pointer lag of a 200 Hz sine
    /// output, exactly as `inst_speed` / the lag extraction in the analyzer.
    fn demod(y: &[f32], f0: f64) -> (Vec<f64>, Vec<f64>) {
        let n = y.len();
        let mut big = 1usize;
        while big < n {
            big <<= 1;
        }
        let mut re = vec![0.0_f64; big];
        let mut im = vec![0.0_f64; big];
        for (i, &v) in y.iter().enumerate() {
            re[i] = f64::from(v);
        }
        fft(&mut re, &mut im, false);
        for k in 1..big / 2 {
            re[k] *= 2.0;
            im[k] *= 2.0;
        }
        for k in big / 2 + 1..big {
            re[k] = 0.0;
            im[k] = 0.0;
        }
        fft(&mut re, &mut im, true);

        let mut ph = vec![0.0_f64; n];
        let mut prev = im[0].atan2(re[0]);
        let mut acc = prev;
        ph[0] = acc;
        for i in 1..n {
            let a = im[i].atan2(re[i]);
            let mut d = a - prev;
            while d > PI {
                d -= std::f64::consts::TAU;
            }
            while d < -PI {
                d += std::f64::consts::TAU;
            }
            acc += d;
            ph[i] = acc;
            prev = a;
        }
        let scale = SR / (2.0 * PI * f0);
        let mut speed = vec![0.0_f64; n];
        for i in 0..n {
            let d = if i == 0 {
                ph[1] - ph[0]
            } else if i == n - 1 {
                ph[n - 1] - ph[n - 2]
            } else {
                (ph[i + 1] - ph[i - 1]) * 0.5
            };
            speed[i] = d * scale;
        }
        let mut off = 0.0_f64;
        for i in 2000..8000 {
            off += ph[i] * scale - (i as f64 - LAT as f64);
        }
        off /= 6000.0;
        let mut lag = vec![0.0_f64; n];
        for i in 0..n {
            lag[i] = i as f64 - (ph[i] * scale - off);
        }
        (speed, lag)
    }

    // --- reference checks -------------------------------------------------------

    #[test]
    fn metadata_and_defaults_match_reference() {
        let info = TapeStop::info();
        assert_eq!(info.name, "TapeStop.T");
        assert_eq!(info.vendor, "bxtrxyxl");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-tapestop");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-tapestop");

        let p = TapeStopParams::default();
        assert_eq!(TapeStop::latency(&TapeStop::init(&p, SR)), LAT as u32);
        assert_eq!(scalar(PARAMS, "latency_samples").round() as usize, LAT);

        let pars = object_inner(PARAMS, "parameters");
        let bp = object_inner(pars, "bypass");
        assert!(!flag(bp, "default"));
        assert!(p.get_plain(P::Bypass.id()).unwrap() < 0.5);

        let pl = object_inner(pars, "play");
        assert_eq!(string(pl, "default"), "Play");
        assert!((p.get_plain(P::Play.id()).unwrap() - 1.0).abs() < 1.0e-6);

        for (k, id) in [
            ("start_time", P::StartTime.id()),
            ("stop_time", P::StopTime.id()),
        ] {
            let obj = object_inner(pars, k);
            assert!((p.get_plain(id).unwrap() - scalar(obj, "default")).abs() < 1.0e-6);
            assert!((scalar(obj, "min") - 0.0).abs() < 1.0e-6);
            assert!((scalar(obj, "max") - 2000.0).abs() < 1.0e-6);
            assert_eq!(string(obj, "unit"), "ms");
        }
        let cv = object_inner(pars, "curve");
        assert!((p.get_plain(P::Curve.id()).unwrap() - scalar(cv, "default")).abs() < 1.0e-6);
        assert!((scalar(cv, "min") - 0.25).abs() < 1.0e-6);
        assert!((scalar(cv, "max") - 4.0).abs() < 1.0e-6);
    }

    #[test]
    fn steady_play_pause_bypass_and_startup_match_reference() {
        let n = (1.2 * SR) as usize;
        let wn = noise(n, 0.05, 777);
        let mut xd7 = vec![0.0_f32; n];
        xd7[LAT..].copy_from_slice(&wn[..n - LAT]);
        let steady = object_inner(STATIC, "steady");
        assert!(scalar(steady, "play_max_abs_diff_vs_x_delay_7_after_400smp") < 1.0e-6);
        assert!(scalar(steady, "pause_rms") < 1.0e-6);
        assert!(scalar(steady, "bypass_max_abs_diff_vs_x_delay_7") < 1.0e-6);

        let p = base_params();
        set_time(&p, 400.0);
        let (y, _) = render_stream(&p, &wn, None, &[], 16);
        let play_diff = max_abs_diff(&y[400..], &xd7[400..]);
        assert!(play_diff < 1.0e-6, "steady play diff {play_diff}");

        let pp = base_params();
        set_time(&pp, 400.0);
        pp.set_plain(P::Play.id(), 0.0);
        let (yp, _) = render_stream(&pp, &wn, None, &[], 16);
        assert!(rms(&yp) < 1.0e-9, "steady pause rms {}", rms(&yp));

        let pb = base_params();
        set_time(&pb, 400.0);
        pb.set_plain(P::Bypass.id(), 1.0);
        let (yb, _) = render_stream(&pb, &wn, None, &[], 16);
        let bypass_diff = max_abs_diff(&yb[400..], &xd7[400..]);
        assert!(bypass_diff < 1.0e-6, "bypass diff {bypass_diff}");

        // Startup fade-in regression in the reference 48-sample windows.
        let gains = pairs(steady, "startup_gain");
        assert_eq!(gains.len(), 10);
        for row in &gains {
            let k = row[0].round() as usize;
            let a = &y[k..k + 48];
            let b = &xd7[k..k + 48];
            let mut num = 0.0_f64;
            let mut den = 0.0_f64;
            for i in 0..48 {
                num += f64::from(a[i]) * f64::from(b[i]);
                den += f64::from(b[i]) * f64::from(b[i]);
            }
            let g = num / den.max(1.0e-12);
            assert!(
                (g - row[1]).abs() <= 0.06,
                "startup window k={k} ref {:.4} got {g:.4}",
                row[1]
            );
        }
    }

    #[test]
    fn stop_ramps_match_reference() {
        let n = (1.2 * SR) as usize;
        let s = sine_f64(n, 200.0, 0.25, 0.0, SR);
        let i0 = (0.3 * SR) as usize;
        let stop = object_inner(STATIC, "stop_ramps");
        let fade_ms = [0.0, 1.0, 2.0, 3.0, 4.0, 4.5, 5.0, 5.5, 6.0];
        for (key, c) in [("c0.25", 0.25_f32), ("c1.0", 1.0), ("c2.0", 2.0), ("c4.0", 4.0)] {
            let cobj = object_inner(stop, key);
            let speed_ref = pairs(cobj, "speed_vs_x");
            let lag_ref = pairs(cobj, "lag_samples_vs_x");
            let fade_ref = f64_list(cobj, "fade_out_rms_after_end");
            assert_eq!(speed_ref.len(), 9);
            assert_eq!(lag_ref.len(), 9);
            assert_eq!(fade_ref.len(), fade_ms.len());

            let p = base_params();
            set_time(&p, 400.0);
            p.set_plain(P::Curve.id(), f64::from(c));
            let (y, _) = render_stream(&p, &s, None, &[(i0, 0.0)], 16);
            let (speed, lag) = demod(&y, 200.0);
            for (row, lrow) in speed_ref.iter().zip(lag_ref.iter()) {
                let xx = row[0];
                let k = ((0.3 + xx * 400.0 / 1000.0) * SR).round() as usize;
                let med = median(&speed[k - 480..k + 480]);
                assert!(
                    (med - row[1]).abs() <= 0.01,
                    "{key} speed x={xx} ref {} got {med:.4}",
                    row[1]
                );
                let idx = i0 + (xx * 400.0 * 48.0).round() as usize;
                assert!(
                    (lag[idx] - lrow[1]).abs() <= 15.0,
                    "{key} lag x={xx} ref {} got {:.2}",
                    lrow[1],
                    lag[idx]
                );
            }
            let kend = i0 + (400.0 * 48.0) as usize;
            for (mi, &ms) in fade_ms.iter().enumerate() {
                let st = kend + (ms * 48.0) as usize;
                let env = rms(&y[st..st + 48]);
                assert!(
                    (env - fade_ref[mi]).abs() <= 0.006,
                    "{key} fade {ms} ms ref {} got {env:.5}",
                    fade_ref[mi]
                );
            }
        }
    }

    #[test]
    fn start_ramps_match_reference() {
        let n = (1.2 * SR) as usize;
        let s = sine_f64(n, 200.0, 0.25, 0.0, SR);
        let i0 = (0.3 * SR) as usize;
        let start = object_inner(STATIC, "start_ramps");
        for (key, c) in [("c1.0", 1.0_f32), ("c2.0", 2.0), ("c4.0", 4.0)] {
            let cobj = object_inner(start, key);
            let speed_ref = pairs(cobj, "speed_vs_x");
            assert_eq!(speed_ref.len(), 9);
            let p = base_params();
            set_time(&p, 400.0);
            p.set_plain(P::Curve.id(), f64::from(c));
            p.set_plain(P::Play.id(), 0.0);
            let (y, _) = render_stream(&p, &s, None, &[(i0, 1.0)], 16);
            let (speed, _) = demod(&y, 200.0);
            for row in &speed_ref {
                let xx = row[0];
                let k = ((0.3 + (1.0 - xx) * 400.0 / 1000.0) * SR).round() as usize;
                let med = median(&speed[k - 480..k + 480]);
                assert!(
                    (med - row[1]).abs() <= 0.01,
                    "{key} start speed x={xx} ref {} got {med:.4}",
                    row[1]
                );
            }
        }
    }

    #[test]
    fn reversal_timings_match_reference() {
        let nd = (1.4 * SR) as usize;
        let wn2 = noise(nd, 0.05, 99);
        let mut xd7 = vec![0.0_f32; nd];
        xd7[LAT..].copy_from_slice(&wn2[..nd - LAT]);
        let i0 = (0.3 * SR) as usize;
        let rev = object_inner(STATIC, "reversal");

        let last_diff_ms = |y: &[f32], xd: &[f32], start: usize| -> f64 {
            let mut last = start;
            for i in start..y.len() {
                if (y[i] - xd[i]).abs() > 1.0e-5 {
                    last = i;
                }
            }
            last as f64 / 48.0
        };
        for tp in [400usize, 450, 500] {
            let key = format!("play_at_{tp}");
            let ref_ms = scalar(object_inner(rev, &key), "last_diff_ms");
            let p = base_params();
            set_time(&p, 400.0);
            let (y, _) = render_stream(&p, &wn2, None, &[(i0, 0.0), (tp * 48, 1.0)], 16);
            let got = last_diff_ms(&y, &xd7, tp * 48);
            assert!(
                ((got - ref_ms) * 48.0).abs() <= 20.0,
                "{key} ref {ref_ms:.4} ms got {got:.4} ms"
            );
        }

        // Play -> Pause mid-start (init Pause, Play@300, Pause@400, T = 400).
        let ref_ms = scalar(object_inner(rev, "pause_at_400_mid_start"), "last_nonzero_ms");
        let p = base_params();
        set_time(&p, 400.0);
        p.set_plain(P::Play.id(), 0.0);
        let (y, _) = render_stream(&p, &wn2, None, &[(i0, 1.0), (19200, 0.0)], 16);
        let mut last = 0usize;
        for i in 0..nd {
            if y[i].abs() > 1.0e-8 {
                last = i;
            }
        }
        let got_ms = last as f64 / 48.0;
        assert!(
            ((got_ms - ref_ms) * 48.0).abs() <= 20.0,
            "pause_at_400_mid_start ref {ref_ms:.4} ms got {got_ms:.4} ms"
        );

        // Zero-length ramps: stop_time = 0 and start_time = 0.
        let n = (1.2 * SR) as usize;
        let s = sine_f64(n, 200.0, 0.25, 0.0, SR);
        let ref_stop = scalar(object_inner(rev, "stop_time_0"), "last_nonzero_ms_from_toggle");
        let p = base_params();
        set_time(&p, 0.0);
        let (y, _) = render_stream(&p, &s, None, &[(i0, 0.0)], 16);
        let mut last = i0;
        for i in 0..n {
            if y[i].abs() > 1.0e-7 {
                last = i;
            }
        }
        let got = (last - i0) as f64 / 48.0;
        assert!(
            ((got - ref_stop) * 48.0).abs() <= 10.0,
            "stop_time_0 ref {ref_stop:.4} ms got {got:.4} ms"
        );

        let ref_start = scalar(object_inner(rev, "start_time_0"), "first_nonzero_ms_from_toggle");
        let p = base_params();
        set_time(&p, 0.0);
        p.set_plain(P::Play.id(), 0.0);
        let (y, _) = render_stream(&p, &s, None, &[(i0, 1.0)], 16);
        let first = (0..n).find(|&i| y[i].abs() > 1.0e-7).unwrap_or(n);
        let got = (first as f64 - i0 as f64) / 48.0;
        assert!(
            ((got - ref_start) * 48.0).abs() <= 5.0,
            "start_time_0 ref {ref_start:.4} ms got {got:.4} ms"
        );
    }

    #[test]
    fn gain_through_ramp_and_dc_rejection_match_reference() {
        let n = (1.0 * SR) as usize;
        let s = sine_f64(n, 200.0, 0.25, 0.0, SR);
        let i0 = (0.3 * SR) as usize;
        let p = base_params();
        set_time(&p, 400.0);
        p.set_plain(P::Curve.id(), 1.0);
        let (y, _) = render_stream(&p, &s, None, &[(i0, 0.0)], 16);
        let rms_rows = pairs(BEHAVIOR, "stop_rms_200hz");
        assert_eq!(rms_rows.len(), 11);
        for row in &rms_rows {
            let st = (row[0] * 48.0).round() as usize;
            let v = rms(&y[st..st + 2400]);
            assert!(
                (v - row[1]).abs() <= 0.004,
                "stop rms {} ms ref {} got {v:.4}",
                row[0],
                row[1]
            );
        }

        let dc = vec![0.3_f32; n];
        let (ydc, _) = render_stream(&p, &dc, None, &[(i0, 0.0)], 16);
        let dc_rows = pairs(BEHAVIOR, "dc_stop_samples");
        assert_eq!(dc_rows.len(), 19);
        for row in &dc_rows {
            let st = (row[0] * 48.0).round() as usize;
            let sum: f64 = ydc[st..st + 48].iter().map(|&v| f64::from(v)).sum();
            let m = sum / 48.0;
            assert!(
                (m - row[1]).abs() <= 0.01,
                "dc {} ms ref {} got {m:.5}",
                row[0],
                row[1]
            );
        }
        // Steady Play passes DC unchanged.
        assert!((f64::from(ydc[i0 - 10]) - 0.3).abs() < 1.0e-4);
    }

    #[test]
    fn impulse_kernels_during_stop_match_reference() {
        let nk = ((0.3 + 2.0 + 0.3) * SR) as usize;
        let i0 = (0.3 * SR) as usize;
        let kern = object_inner(BEHAVIOR, "impulse_kernels");
        let tail_off = [50usize, 100, 200, 400, 800];
        for (key, vf) in [("v0.8", 0.8_f64), ("v0.5", 0.5), ("v0.2", 0.2)] {
            let kobj = object_inner(kern, key);
            let n0 = scalar(kobj, "n0").round() as usize;
            let dense_ref = f64_list(kobj, "dense_-10..24");
            let tail_ref = f64_list(kobj, "tail_50_800");
            assert_eq!(dense_ref.len(), 35);
            assert_eq!(tail_ref.len(), tail_off.len());

            let xv = 1.0 - vf;
            let l = 2000.0 * 48.0 * xv * xv / 2.0;
            let isrc = (n0 as f64 - LAT as f64 - l).round() as usize;
            let mut x = vec![0.0_f32; nk];
            x[isrc] = 1.0;
            let p = base_params();
            set_time(&p, 2000.0);
            p.set_plain(P::Curve.id(), 1.0);
            let (y, _) = render_stream(&p, &x, None, &[(i0, 0.0)], 16);

            let md: Vec<f64> = (-10_isize..=24)
                .map(|k| f64::from(y[(n0 as isize + k) as usize]))
                .collect();
            let e_ref = dense_ref.iter().map(|v| v * v).sum::<f64>().sqrt();
            let e_got = md.iter().map(|v| v * v).sum::<f64>().sqrt();
            assert!(
                ((e_got - e_ref) / e_ref).abs() <= 0.02,
                "{key} kernel energy ref {e_ref:.4} got {e_got:.4}"
            );
            // Best correlation over +-10 sample shifts (time-varying ramp
            // makes the reference shape shift a little with v).
            let mut best = -1.0_f64;
            let len = dense_ref.len() as isize;
            for sh in -10_isize..=10 {
                let (mut dot, mut na, mut nb) = (0.0_f64, 0.0_f64, 0.0_f64);
                for i in 0..len {
                    let j = i + sh;
                    let a = if (0..len).contains(&j) { md[j as usize] } else { 0.0 };
                    dot += a * dense_ref[i as usize];
                    na += a * a;
                    nb += dense_ref[i as usize] * dense_ref[i as usize];
                }
                let c = dot / (na.sqrt() * nb.sqrt() + 1.0e-15);
                best = best.max(c);
            }
            let min_corr = if vf > 0.79 { 0.70 } else { 0.90 };
            assert!(best >= min_corr, "{key} kernel best corr {best:.4}");
            for (ti, &off) in tail_off.iter().enumerate() {
                let got = f64::from(y[n0 + off]);
                assert!(
                    (got - tail_ref[ti]).abs() <= 0.004,
                    "{key} tail k={off} ref {} got {got:.5}",
                    tail_ref[ti]
                );
            }
        }
    }

    #[test]
    fn stereo_channels_are_independent() {
        let ind = object_inner(BEHAVIOR, "stereo_independence");
        assert!(scalar(ind, "L").abs() < 1.0e-6);
        assert!(scalar(ind, "R").abs() < 1.0e-6);

        let n = SR as usize;
        let l = noise(n, 0.05, 5);
        let r = sine_f64(n, 440.0, 0.2, 0.0, SR);
        let i0 = (0.3 * SR) as usize;
        let p = base_params();
        set_time(&p, 400.0);
        let (yl, _) = render_stream(&p, &l, None, &[(i0, 0.0)], 16);
        let (yr, _) = render_stream(&p, &r, None, &[(i0, 0.0)], 16);
        let (ylr_l, ylr_r) = render_stream(&p, &l, Some(&r), &[(i0, 0.0)], 16);
        let dl = max_abs_diff(&ylr_l, &yl);
        let dr = max_abs_diff(&ylr_r, &yr);
        assert!(dl < 1.0e-6, "L crosstalk {dl}");
        assert!(dr < 1.0e-6, "R crosstalk {dr}");
    }

    #[test]
    fn silence_path_matches_full_render() {
        let t0 = (0.5 * SR) as usize;
        let n = SR as usize;
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let p = base_params();
        set_time(&p, 400.0);
        let (full, _) = render_stream(&p, &x, None, &[], n);

        p.snap_smoothers();
        let mut st = TapeStop::init(&p, SR);
        TapeStop::reset(&mut st, &p, &AudioConfig::new(SR, 64));
        let mut out = Vec::with_capacity(n);
        let mut pos = 0usize;
        let mut silent_blocks = 0usize;
        while pos < n {
            let chunk = (n - pos).min(7777);
            let mut bl = vec![0.0_f32; chunk];
            if (pos..pos + chunk).contains(&t0) {
                bl[t0 - pos] = 1.0;
            } else if pos + chunk <= t0 {
                silent_blocks += 1;
            }
            let (yl, _) = run_block(&mut st, &p, &bl, None);
            out.extend(yl);
            pos += chunk;
        }
        assert!(silent_blocks >= 2, "expected leading silent blocks");
        let d = max_abs_diff(&out, &full);
        assert!(d < 1.0e-6, "silence split mismatch {d}");
    }

    #[test]
    fn parameters_smooth_without_zipper() {
        let n = 24_000usize;
        let s = sine_f64(n, 100.0, 0.25, 0.0, SR);
        let dx_old = 1.0 / (400.0 * 48.0); // ramp rate at 400 ms

        // --- stop_time smoothing: 400 ms -> 2000 ms while stopping ---------
        {
            let p = base_params();
            set_time(&p, 400.0);
            p.set_plain(P::Curve.id(), 1.0);
            p.snap_smoothers();
            let mut st = TapeStop::init(&p, SR);
            TapeStop::reset(&mut st, &p, &AudioConfig::new(SR, 16));
            let mut pos = 0usize;
            let (mut x0, mut x1, mut x2, mut x3) = (0.0, 0.0, 0.0, 0.0);
            let mut max_step = 0.0_f64;
            let mut prev_y = 0.0_f64;
            while pos < n {
                if pos == 0 {
                    p.set_plain(P::Play.id(), 0.0);
                }
                if pos == 4800 {
                    p.set_plain(P::StopTime.id(), 2000.0);
                    x0 = st.x;
                }
                if pos == 16800 {
                    x2 = st.x;
                }
                let blk = 16.min(n - pos);
                let (yl, _) = run_block(&mut st, &p, &s[pos..pos + blk], None);
                for &v in &yl {
                    let vf = f64::from(v);
                    if pos + blk < 4700 || pos >= 4700 && pos <= 4900 {
                        max_step = max_step.max((vf - prev_y).abs());
                    }
                    prev_y = vf;
                }
                if pos == 4800 {
                    x1 = st.x;
                }
                if pos == 16800 {
                    x3 = st.x;
                }
                pos += blk;
            }
            let early = (x1 - x0) / 16.0;
            let late = (x3 - x2) / 16.0;
            assert!(
                early > 0.85 * dx_old,
                "stop_time jumped instantly: early dx {early:.2e} vs old {dx_old:.2e}"
            );
            assert!(
                late < 0.3 * dx_old && late > 0.1 * dx_old,
                "stop_time did not settle: late dx {late:.2e} (new rate ~{:.2e})",
                dx_old / 5.0
            );
            assert!(max_step < 0.05, "zipper step {max_step:.4} around stop_time change");
        }

        // --- curve smoothing during a stop ramp: 1.0 -> 4.0 ----------------
        {
            let p = base_params();
            set_time(&p, 400.0);
            p.set_plain(P::Curve.id(), 1.0);
            p.snap_smoothers();
            let mut st = TapeStop::init(&p, SR);
            TapeStop::reset(&mut st, &p, &AudioConfig::new(SR, 16));
            let mut pos = 0usize;
            let (mut l0, mut l1, mut l2, mut l3) = (0.0, 0.0, 0.0, 0.0);
            let mut max_step = 0.0_f64;
            let mut prev_y = 0.0_f64;
            while pos < n {
                if pos == 0 {
                    p.set_plain(P::Play.id(), 0.0);
                }
                if pos == 4800 {
                    p.set_plain(P::Curve.id(), 4.0);
                    l0 = st.lag;
                }
                if pos == 16800 {
                    l2 = st.lag;
                }
                let blk = 16.min(n - pos);
                let (yl, _) = run_block(&mut st, &p, &s[pos..pos + blk], None);
                for &v in &yl {
                    let vf = f64::from(v);
                    if pos + blk < 4700 || pos >= 4700 && pos <= 4900 {
                        max_step = max_step.max((vf - prev_y).abs());
                    }
                    prev_y = vf;
                }
                if pos == 4800 {
                    l1 = st.lag;
                }
                if pos == 16800 {
                    l3 = st.lag;
                }
                pos += blk;
            }
            let early = (l1 - l0) / 16.0;
            let late = (l3 - l2) / 16.0;
            assert!(
                early > 0.22,
                "curve jumped instantly: lag rate after change {early:.4} (x^4 would be ~0.004)"
            );
            assert!(
                (0.55..0.63).contains(&late),
                "curve did not settle: late lag rate {late:.4} (expected ~0.587)"
            );
            assert!(max_step < 0.05, "zipper step {max_step:.4} around curve change");
        }
    }

    #[test]
    fn block_size_independence() {
        let n = 12_000usize;
        let x = sine_f64(n, 440.0, 0.2, 0.0, SR);
        let ev = [(5120usize, 0.0_f64)];
        let mut outputs = Vec::new();
        for block in [16usize, 32, 64, 128, 5120] {
            let p = base_params();
            set_time(&p, 100.0);
            p.set_plain(P::Curve.id(), 1.5);
            let (y, _) = render_stream(&p, &x, None, &ev, block);
            outputs.push(y);
        }
        for (i, y) in outputs.iter().enumerate().skip(1) {
            let d = max_abs_diff(&outputs[0], y);
            assert!(d < 1.0e-6, "block variant {i} diff {d}");
        }
    }
}
