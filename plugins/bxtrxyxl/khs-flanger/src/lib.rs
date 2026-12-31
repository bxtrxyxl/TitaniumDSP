//! Flanger.T (kHs Flanger reference): modulated fractional-delay flanger with
//! an optional Hilbert "scroll" rotation mode.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-flanger/`
//! (48 kHz, pedalboard VST3 host, raw parameter values):
//! - Base delay `D = delay_ms*SR/1000 - 1`; the wet path is a 33-tap cubic
//!   fractional-delay kernel `h(m; f)` (m in -16..16) over a Hann-windowed
//!   32-point sinc table; f < 0 mirrors the tap offsets.
//! - LFO (scroll off): `d(n) = D + A*(1 + sin(phase - 16w + psi))`,
//!   `A = depth/2 * SR/1000`, `w = 2*pi*rate/SR`, `psi_L = -(pi/2)*spread/100`,
//!   `psi_R = +(pi/2)*spread/100`. `phase` is integrated as `TAU*rate/SR`.
//! - Mix is equal-power: `dry = cos(pi/4*m)`, `wet = sin(pi/4*m)` with
//!   `m = mix/100`; feedback `g = feedback/100` linear and inserted before
//!   the wet gain (`z[n] = x[n] + g*wet_raw[n]`).
//! - Scroll on: the delayed input feeds a Hilbert pair A/B (Olli Niemitalo
//!   allpass sections); `dry = cos(a)*A + sin(a)*B`,
//!   `wet = cos(b)*WA + sin(b)*WB` with `a_ch = (offset -/+ 90deg*s)/2`,
//!   `b_ch = -a_ch - 8.657deg`, WA/WB = LFO-modulated fractional delay of
//!   A/B (same psi_ch) with per-component feedback; motion rotates the dry
//!   pair at `+0.5*motion` Hz and the wet pair at `-0.5*motion` Hz.
//! - The plugin reports 32 samples of latency (reference 16): the input is
//!   delayed by 32 so the analytic timing lines up with the host and every
//!   tap stays causal with a safe margin.
//!
//! Approximations (see NOTES.md): the reference's short-delay (< 0.35 ms)
//! pre-ringing, its occasional silent echoes at long delay + large depth,
//! and the scroll Hilbert pair's dispersion / -4 deg-per-pass feedback drift
//! are not modelled. Our Hilbert pair is the standard Olli Niemitalo
//! quadrature allpass pair (|H| = 1, 90 deg +/- 0.7 deg from 50 Hz to 12 kHz).

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use aura::prelude::*;
use dsp_core::flush_denormal;

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use FlangerParamsParamId as P;

/// Reported latency and internal input delay in samples.
const LAT: usize = 32;
/// Power-of-two delay ring length; covers 10 ms base + 10 ms depth + kernel.
const RING_LEN: usize = 2048;
/// Input-history ring length (power of two, > LAT).
const IN_LEN: usize = 64;
/// Scroll-mode wet rotation offset in degrees (measured on the reference).
const ROT_OFF_DEG: f64 = 8.65715;

/// Olli Niemitalo Hilbert pair: H1 = z^-1 * prod(sect), H2 = prod(sect),
/// `sect(z, a) = (a^2 - z^-2) / (1 - a^2 z^-2)`
/// (<https://yehar.com/blog/?p=368>).
const H1_A: [f64; 4] = [
    0.692_387_8,
    0.936_065_432_295_9,
    0.988_229_522_686,
    0.998_748_845_273_7,
];
const H2_A: [f64; 4] = [
    0.402_192_116_242_6,
    0.856_171_088_242,
    0.972_290_954_565_1,
    0.995_288_479_127_8,
];

#[derive(Params)]
pub struct FlangerParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Delay",
        range = "log(0.1, 10)",
        default = 1.0,
        unit = "ms",
        smooth = "log(20)"
    )]
    pub delay: FloatParam,
    #[param(
        id = 3,
        name = "Depth",
        range = "linear(0, 10)",
        default = 1.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub depth: FloatParam,
    #[param(
        id = 4,
        name = "Rate",
        range = "log(0.1, 10)",
        default = 0.3,
        unit = "Hz",
        smooth = "log(75)"
    )]
    pub rate: FloatParam,
    #[param(
        id = 5,
        name = "Offset",
        range = "linear(-360, 360)",
        default = 0.0,
        unit = "deg",
        smooth = "exp(20)"
    )]
    pub offset: FloatParam,
    #[param(
        id = 6,
        name = "Motion",
        range = "linear(-10, 10)",
        default = 0.5,
        unit = "Hz",
        smooth = "exp(20)"
    )]
    pub motion: FloatParam,
    #[param(
        id = 7,
        name = "Feedback",
        range = "linear(-98, 98)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub feedback: FloatParam,
    #[param(
        id = 8,
        name = "Spread",
        range = "linear(0, 100)",
        default = 25.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub spread: FloatParam,
    #[param(
        id = 9,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
    #[param(id = 10, name = "Scroll", range = "discrete(0, 1)", default = 0, unit = "none")]
    pub scroll: IntParam,
}

/// Flanger.T plugin logic marker type.
pub struct Flanger;

/// First-order allpass section `y[n] = c*x[n] - x[n-2] + c*y[n-2]`, c = a^2.
#[derive(Clone, Copy, Default)]
struct AllpassSec {
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl AllpassSec {
    #[inline]
    fn step(&mut self, c: f64, x: f64) -> f64 {
        let y = c * x - self.x2 + c * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

#[derive(Clone, Copy, Default)]
struct HilbBranch {
    sec: [AllpassSec; 4],
    prev: f64,
}

#[inline]
fn hilb_run(b: &mut HilbBranch, coeff: &[f64; 4], x: f64) -> f64 {
    let mut v = x;
    for (sec, &a) in b.sec.iter_mut().zip(coeff.iter()) {
        v = sec.step(a * a, v);
    }
    v
}

/// Branch H1: four allpass sections followed by one sample of delay.
#[inline]
fn hilb_h1(b: &mut HilbBranch, x: f64) -> f64 {
    let v = hilb_run(b, &H1_A, x);
    let out = b.prev;
    b.prev = v;
    out
}

/// Branch H2: four allpass sections, no extra delay.
#[inline]
fn hilb_h2(b: &mut HilbBranch, x: f64) -> f64 {
    hilb_run(b, &H2_A, x)
}

/// 33-tap fractional-delay kernel coefficients (cubic in the fractional
/// offset, centred on the nearest integer delay).
struct Kernel {
    a: [[f64; 33]; 4],
}

impl Kernel {
    #[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
    fn new() -> Self {
        let mut w = [0.0_f64; 32];
        let mut sum = 0.0_f64;
        for (i, slot) in w.iter_mut().enumerate() {
            let x = i as f64 - 15.5;
            let sinc = if x == 0.0 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            };
            let v = sinc * 0.5 * (1.0 + (PI * x / 16.5).cos());
            *slot = v;
            sum += v;
        }
        for v in &mut w {
            *v /= sum;
        }
        let mut a = [[0.0_f64; 33]; 4];
        for j in 0..33 {
            let m = j as i32 - 16;
            let q0 = if (0..=31).contains(&(m + 16)) {
                w[(m + 16) as usize]
            } else {
                0.0
            };
            let q2 = if (0..=31).contains(&(m + 15)) {
                w[(m + 15) as usize]
            } else {
                0.0
            };
            let q1 = if m == 0 { 1.0 } else { 0.0 };
            let q3 = if m == 1 { 1.0 } else { 0.0 };
            a[0][j] = q1;
            a[1][j] = q2 - q0;
            a[2][j] = 4.0 * q0 - 10.0 * q1 + 8.0 * q2 - 2.0 * q3;
            a[3][j] = -4.0 * q0 + 12.0 * q1 - 12.0 * q2 + 4.0 * q3;
        }
        Self { a }
    }
}

/// Read `ring` at fractional delay `d` samples relative to the current write
/// slot `w` (slot `w` holds the current sample) using the 33-tap kernel.
#[inline]
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn read_kernel(ring: &[f32], mask: isize, w: usize, d: f64, k: &Kernel) -> f64 {
    let c = (d + 0.5).floor();
    let f = d - c;
    let (sgn, fa) = if f >= 0.0 { (1_isize, f) } else { (-1_isize, -f) };
    let ci = c as isize;
    let wi = w as isize;
    let a0 = &k.a[0];
    let a1 = &k.a[1];
    let a2 = &k.a[2];
    let a3 = &k.a[3];
    let mut s = 0.0_f64;
    for j in 0..33 {
        let wt = ((a3[j] * fa + a2[j]) * fa + a1[j]) * fa + a0[j];
        if wt != 0.0 {
            let off = ci + sgn * (j as isize - 16);
            let idx = ((wi - off) & mask) as usize;
            s += wt * f64::from(ring[idx]);
        }
    }
    s
}

pub struct DspState {
    sr_f: f64,
    /// LFO phase in radians, kept in f64 (`phase(n) = w*n`).
    phase: f64,
    /// Scroll-motion rotation accumulator in radians.
    rot: f64,
    kernel: Kernel,
    /// Non-scroll feedback/delay ring per channel; slot `w` = `x + g*wet_raw`.
    ring: [Vec<f32>; 2],
    /// Scroll-mode component rings: [L A, L B, R A, R B].
    fb: [Vec<f32>; 4],
    /// Pure input history (delayed by `LAT` for dry / Hilbert input).
    in_ring: [Vec<f32>; 2],
    /// Hilbert states [channel][branch: H1, H2].
    hilb: [[HilbBranch; 2]; 2],
    mask: usize,
    in_mask: usize,
    write: usize,
    in_write: usize,
}

impl DspState {
    fn new(sr: f32) -> Self {
        let sr = sr.max(1.0);
        Self {
            sr_f: f64::from(sr),
            phase: 0.0,
            rot: 0.0,
            kernel: Kernel::new(),
            ring: [vec![0.0_f32; RING_LEN], vec![0.0_f32; RING_LEN]],
            fb: [
                vec![0.0_f32; RING_LEN],
                vec![0.0_f32; RING_LEN],
                vec![0.0_f32; RING_LEN],
                vec![0.0_f32; RING_LEN],
            ],
            in_ring: [vec![0.0_f32; IN_LEN], vec![0.0_f32; IN_LEN]],
            hilb: [[HilbBranch::default(); 2]; 2],
            mask: RING_LEN - 1,
            in_mask: IN_LEN - 1,
            write: 0,
            in_write: 0,
        }
    }

    #[inline]
    fn advance_lfo(&mut self, rate_hz: f32, motion_hz: f32) {
        self.phase += TAU * f64::from(rate_hz) / self.sr_f;
        if self.phase >= TAU {
            self.phase -= TAU * (self.phase / TAU).floor();
        }
        self.rot += PI * f64::from(motion_hz) / self.sr_f;
        if self.rot.abs() >= TAU {
            self.rot -= TAU * (self.rot / TAU).round();
        }
    }
}

/// Advance every smoother, the LFO phase, the motion rotation and all rings
/// by `n` silent samples (zeros are written so no stale audio survives the
/// silence).
fn advance_idle(state: &mut DspState, params: &FlangerParams, n: usize) {
    for _ in 0..n {
        let _ = params.delay.raw_smoothed_next();
        let _ = params.depth.raw_smoothed_next();
        let rate = params.rate.raw_smoothed_next();
        let _ = params.offset.raw_smoothed_next();
        let motion = params.motion.raw_smoothed_next();
        let _ = params.feedback.raw_smoothed_next();
        let _ = params.spread.raw_smoothed_next();
        let _ = params.mix.raw_smoothed_next();
        state.advance_lfo(rate, motion);
        let w = state.write;
        let iw = state.in_write;
        state.ring[0][w] = 0.0;
        state.ring[1][w] = 0.0;
        for buf in &mut state.fb {
            buf[w] = 0.0;
        }
        state.in_ring[0][iw] = 0.0;
        state.in_ring[1][iw] = 0.0;
        state.write = (w + 1) & state.mask;
        state.in_write = (iw + 1) & state.in_mask;
    }
    state.hilb = [[HilbBranch::default(); 2]; 2];
}

impl PluginLogic for Flanger {
    type Params = FlangerParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Flanger.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-flanger",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-flanger";
        info.vst3_id = "com.bxtrxyxl.studio.khs-flanger";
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
        LAT as u32
    }

    #[allow(clippy::cast_possible_truncation, clippy::too_many_lines)]
    fn process(
        state: &mut Self::DspState,
        params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        _context: &mut ProcessContext,
    ) -> ProcessStatus {
        let n = buffer.num_samples();
        let inputs = buffer.num_inputs();
        let outputs = buffer.num_outputs();
        let sr = state.sr_f;
        let mask = state.mask as isize;

        // Raw input peak for the silence auto-bypass.
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }

        if peak < 1.0e-20 {
            // Digital silence: LFO, motion and smoothers keep free-running;
            // the delay lines are fed zeros so nothing stale survives.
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
        let scroll = params.scroll.value() >= 1;
        let rot_off = ROT_OFF_DEG * PI / 180.0;

        for i in 0..n {
            let delay = f64::from(params.delay.raw_smoothed_next());
            let depth = f64::from(params.depth.raw_smoothed_next());
            let rate = params.rate.raw_smoothed_next();
            let offset = f64::from(params.offset.raw_smoothed_next());
            let motion = params.motion.raw_smoothed_next();
            let feedback = f64::from(params.feedback.raw_smoothed_next());
            let spread = f64::from(params.spread.raw_smoothed_next());
            let mix = f64::from(params.mix.raw_smoothed_next());

            let xl = buffer.input(0)[i];
            let xr = if stereo { buffer.input(1)[i] } else { 0.0 };

            // 32-sample input delay: every later signal is aligned with the
            // host-compensated reference timeline.
            let iw = state.in_write;
            state.in_ring[0][iw] = xl;
            if stereo {
                state.in_ring[1][iw] = xr;
            }
            let xd_l = f64::from(state.in_ring[0][(iw + IN_LEN - LAT) & state.in_mask]);
            let xd_r = if stereo {
                f64::from(state.in_ring[1][(iw + IN_LEN - LAT) & state.in_mask])
            } else {
                0.0
            };
            state.in_write = (iw + 1) & state.in_mask;

            let w = state.write;
            let w_rate = TAU * f64::from(rate) / sr;
            let d_base = delay * sr * 0.001 - 1.0;
            let amp = depth * 0.5 * sr * 0.001;
            let s = spread * 0.01;
            let m = mix * 0.01;
            let dry_gain = (PI * 0.25 * m).cos();
            let wet_gain = (PI * 0.25 * m).sin();
            let g = feedback * 0.01;
            let half_s = FRAC_PI_2 * s;

            let (out_l, out_r);
            if scroll {
                let off_rad = offset * PI / 180.0;
                let alpha_l = 0.5 * (off_rad - half_s);
                let alpha_r = 0.5 * (off_rad + half_s);
                let rot_inc = PI * f64::from(motion) / sr;
                let rot_eval = state.rot - 16.0 * rot_inc;

                let a_l = hilb_h1(&mut state.hilb[0][0], xd_l);
                let b_l = hilb_h2(&mut state.hilb[0][1], xd_l);
                let dry_ang_l = alpha_l + rot_eval;
                let dry_l = dry_ang_l.cos() * a_l + dry_ang_l.sin() * b_l;

                let d_l = d_base + amp * (1.0 + (state.phase - 16.0 * w_rate - half_s).sin());
                let wa_l = read_kernel(&state.fb[0], mask, w, d_l, &state.kernel);
                let wb_l = read_kernel(&state.fb[1], mask, w, d_l, &state.kernel);
                state.fb[0][w] = (a_l + g * wa_l) as f32;
                state.fb[1][w] = (b_l + g * wb_l) as f32;
                let wet_ang_l = -alpha_l - rot_off - rot_eval;
                let wet_l = wet_ang_l.cos() * wa_l + wet_ang_l.sin() * wb_l;
                out_l = dry_gain * dry_l + wet_gain * wet_l;

                if stereo {
                    let a_r = hilb_h1(&mut state.hilb[1][0], xd_r);
                    let b_r = hilb_h2(&mut state.hilb[1][1], xd_r);
                    let dry_ang_r = alpha_r + rot_eval;
                    let dry_r = dry_ang_r.cos() * a_r + dry_ang_r.sin() * b_r;

                    let d_r = d_base + amp * (1.0 + (state.phase - 16.0 * w_rate + half_s).sin());
                    let wa_r = read_kernel(&state.fb[2], mask, w, d_r, &state.kernel);
                    let wb_r = read_kernel(&state.fb[3], mask, w, d_r, &state.kernel);
                    state.fb[2][w] = (a_r + g * wa_r) as f32;
                    state.fb[3][w] = (b_r + g * wb_r) as f32;
                    let wet_ang_r = -alpha_r - rot_off - rot_eval;
                    let wet_r = wet_ang_r.cos() * wa_r + wet_ang_r.sin() * wb_r;
                    out_r = dry_gain * dry_r + wet_gain * wet_r;
                } else {
                    out_r = 0.0;
                }
            } else {
                let d_l = d_base + amp * (1.0 + (state.phase - 16.0 * w_rate - half_s).sin());
                let wl = read_kernel(&state.ring[0], mask, w, d_l, &state.kernel);
                state.ring[0][w] = (xd_l + g * wl) as f32;
                out_l = dry_gain * xd_l + wet_gain * wl;
                if stereo {
                    let d_r = d_base + amp * (1.0 + (state.phase - 16.0 * w_rate + half_s).sin());
                    let wr = read_kernel(&state.ring[1], mask, w, d_r, &state.kernel);
                    state.ring[1][w] = (xd_r + g * wr) as f32;
                    out_r = dry_gain * xd_r + wet_gain * wr;
                } else {
                    out_r = 0.0;
                }
            }

            state.write = (w + 1) & state.mask;
            state.advance_lfo(rate, motion);

            buffer.output(0)[i] = if bypass {
                xd_l as f32
            } else {
                flush_denormal(out_l as f32)
            };
            if stereo {
                buffer.output(1)[i] = if bypass {
                    xd_r as f32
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

        let zoom = UiZoom::new(620, 428);
        let build_zoom = zoom.clone();
        let sync_zoom = zoom.clone();
        Some(
            LxSlintEditor::new_with_zoom(
                params,
                zoom,
                move |ctx| {
                    let ui = AppWindow::new().expect("slint component");
                    let p = ctx.params.clone();
                    ui.on_scroll_changed(move |i| p.set_plain(P::Scroll.id(), f64::from(i)));
                    let p = ctx.params.clone();
                    ui.on_delay_changed(move |v| p.set_plain(P::Delay.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_depth_changed(move |v| p.set_plain(P::Depth.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_rate_changed(move |v| p.set_plain(P::Rate.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_offset_changed(move |v| p.set_plain(P::Offset.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_motion_changed(move |v| p.set_plain(P::Motion.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_feedback_changed(move |v| p.set_plain(P::Feedback.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_spread_changed(move |v| p.set_plain(P::Spread.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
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
                    let scroll = g(P::Scroll.id()).round().clamp(0.0, 1.0) as i32;
                    if ui.get_p_scroll() != scroll {
                        ui.set_p_scroll(scroll);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let delay = g(P::Delay.id()) as f32;
                    if (delay - ui.get_p_delay()).abs() > 1.0e-3 {
                        ui.set_p_delay(delay);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let depth = g(P::Depth.id()) as f32;
                    if (depth - ui.get_p_depth()).abs() > 1.0e-3 {
                        ui.set_p_depth(depth);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let rate = g(P::Rate.id()) as f32;
                    if (rate - ui.get_p_rate()).abs() > 1.0e-3 {
                        ui.set_p_rate(rate);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let offset = g(P::Offset.id()) as f32;
                    if (offset - ui.get_p_offset()).abs() > 1.0e-3 {
                        ui.set_p_offset(offset);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let motion = g(P::Motion.id()) as f32;
                    if (motion - ui.get_p_motion()).abs() > 1.0e-3 {
                        ui.set_p_motion(motion);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let feedback = g(P::Feedback.id()) as f32;
                    if (feedback - ui.get_p_feedback()).abs() > 1.0e-3 {
                        ui.set_p_feedback(feedback);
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
    unsafe { aura::clap::get_factory::<Flanger>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, clippy::too_many_lines)]
mod tests {
    use super::*;

    const PARAMS: &str =
        include_str!("../../../../tools/analyzer/references/khs-flanger/params.json");
    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/khs-flanger/static.json");
    const LFO: &str =
        include_str!("../../../../tools/analyzer/references/khs-flanger/lfo.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/khs-flanger/behavior.json");
    const SR: f64 = 48_000.0;
    const WIN: usize = 36;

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

    fn base_params() -> FlangerParams {
        let p = FlangerParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p
    }

    #[allow(clippy::too_many_arguments)]
    fn set_common(
        p: &FlangerParams,
        delay: f32,
        depth: f32,
        rate: f32,
        offset: f32,
        motion: f32,
        feedback: f32,
        spread: f32,
        mix: f32,
    ) {
        p.set_plain(P::Delay.id(), f64::from(delay));
        p.set_plain(P::Depth.id(), f64::from(depth));
        p.set_plain(P::Rate.id(), f64::from(rate));
        p.set_plain(P::Offset.id(), f64::from(offset));
        p.set_plain(P::Motion.id(), f64::from(motion));
        p.set_plain(P::Feedback.id(), f64::from(feedback));
        p.set_plain(P::Spread.id(), f64::from(spread));
        p.set_plain(P::Mix.id(), f64::from(mix));
    }

    fn row_params(row: &str) -> FlangerParams {
        let p = base_params();
        set_common(
            &p,
            scalar(row, "delay") as f32,
            scalar(row, "depth") as f32,
            scalar(row, "rate") as f32,
            scalar(row, "offset") as f32,
            scalar(row, "motion") as f32,
            scalar(row, "feedback") as f32,
            scalar(row, "spread") as f32,
            scalar(row, "mix") as f32,
        );
        if flag(row, "scroll") {
            p.set_plain(P::Scroll.id(), 1.0);
        }
        p
    }

    fn render_mono_at(params: &FlangerParams, x: &[f32], sr: f64) -> Vec<f32> {
        params.snap_smoothers();
        let n = x.len();
        let in_buf = [x.to_vec()];
        let mut out_buf = [vec![0.0_f32; n]];
        let in_refs: [&[f32]; 1] = [in_buf[0].as_slice()];
        let mut out_refs: [&mut [f32]; 1] = [out_buf[0].as_mut_slice()];
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Flanger::init(params, sr);
        Flanger::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Flanger::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn render_stereo_at(
        params: &FlangerParams,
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
        let mut state = Flanger::init(params, sr);
        Flanger::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Flanger::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    /// Process one block on a persistent state (stereo).
    fn run_stereo(
        state: &mut DspState,
        params: &FlangerParams,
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
        let _ = Flanger::process(state, params, &mut buffer, &mut ctx);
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

    /// Render one snapshot row (impulse at `t0`, both channels driven) with the
    /// row's parameters; the buffer is long enough to contain every echo window
    /// plus our 32-sample latency.
    fn render_row(row: &str) -> (Vec<f32>, Vec<f32>) {
        let t0 = scalar(row, "t0").round() as usize;
        let mut end = t0 + 1;
        for e in array_objects(array_inner(row, "echoes")) {
            end = end.max(scalar(e, "l_center").round() as usize + WIN);
            end = end.max(scalar(e, "r_center").round() as usize + WIN);
        }
        let mut n = end + LAT + 8;
        if n % 2 == 1 {
            n += 1;
        }
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let p = row_params(row);
        render_stereo_at(&p, &x, &x, SR)
    }

    /// Compare our render of a snapshot row with the reference windows and the
    /// reference dry sample at `t0`. Our output is delayed by `LAT`. Returns
    /// the worst absolute difference.
    fn check_windows(row: &str, tol: f64) -> f64 {
        let tag = string(row, "tag");
        let t0 = scalar(row, "t0").round() as usize;
        let (yl, yr) = render_row(row);
        let mut worst = 0.0_f64;
        for (name, y, key) in [("L", &yl, "y_t0_l"), ("R", &yr, "y_t0_r")] {
            let v = scalar(row, key);
            let got = f64::from(y[LAT + t0]);
            let d = (got - v).abs();
            worst = worst.max(d);
            assert!(
                d <= tol,
                "{tag} dry {name} ref {v} got {got} diff {d:.3e} tol {tol:.1e}"
            );
        }
        for e in array_objects(array_inner(row, "echoes")) {
            let voice = string(e, "voice");
            let lc = scalar(e, "l_center").round() as usize;
            let rc = scalar(e, "r_center").round() as usize;
            for (name, y, center, key) in [("L", &yl, lc, "l"), ("R", &yr, rc, "r")] {
                let w_ref = f64_list(e, key);
                for (k, &v) in w_ref.iter().enumerate() {
                    let got = f64::from(y[LAT + center + k]);
                    let d = (got - v).abs();
                    worst = worst.max(d);
                    assert!(
                        d <= tol,
                        "{tag} {voice} {name}[{k}] ref {v} got {got} diff {d:.3e} tol {tol:.1e}"
                    );
                }
            }
        }
        worst
    }

    #[test]
    fn metadata_and_defaults_match_reference() {
        let info = Flanger::info();
        assert_eq!(info.name, "Flanger.T");
        assert_eq!(info.vendor, "bxtrxyxl");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-flanger");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-flanger");
        let p = FlangerParams::default();
        assert_eq!(Flanger::latency(&Flanger::init(&p, SR)), LAT as u32);

        let pars = object_inner(PARAMS, "parameters");
        let dly = object_inner(pars, "delay");
        assert!((p.get_plain(P::Delay.id()).unwrap() - scalar(dly, "default_ms")).abs() < 1.0e-6);
        let dep = object_inner(pars, "depth");
        assert!((p.get_plain(P::Depth.id()).unwrap() - scalar(dep, "default_ms")).abs() < 1.0e-6);
        let rate = object_inner(pars, "rate");
        assert!((p.get_plain(P::Rate.id()).unwrap() - scalar(rate, "default_hz")).abs() < 1.0e-6);
        let off = object_inner(pars, "offset");
        assert!((p.get_plain(P::Offset.id()).unwrap() - scalar(off, "default_deg")).abs() < 1.0e-6);
        let mo = object_inner(pars, "motion");
        assert!((p.get_plain(P::Motion.id()).unwrap() - scalar(mo, "default_hz")).abs() < 1.0e-6);
        let fb = object_inner(pars, "feedback");
        assert!((p.get_plain(P::Feedback.id()).unwrap() - scalar(fb, "default_pct")).abs() < 1.0e-6);
        let sp = object_inner(pars, "spread");
        assert!((p.get_plain(P::Spread.id()).unwrap() - scalar(sp, "default_pct")).abs() < 1.0e-6);
        let mx = object_inner(pars, "mix");
        assert!((p.get_plain(P::Mix.id()).unwrap() - scalar(mx, "default_pct")).abs() < 1.0e-6);
        assert!(p.get_plain(P::Bypass.id()).unwrap() < 0.5);
        assert!(p.get_plain(P::Scroll.id()).unwrap() < 0.5);
    }

    #[test]
    fn static_rows_match_reference() {
        let mut n = 0usize;
        for row in array_objects(array_inner(STATIC, "rows")) {
            check_windows(row, 2.0e-3);
            n += 1;
        }
        assert_eq!(n, 21, "expected 21 static rows");
    }

    #[test]
    fn lfo_cycles_match_reference() {
        const GROUPS: [&str; 14] = [
            "depth0.5_delay1",
            "depth1_delay1",
            "depth2_delay1",
            "depth3_delay1",
            "depth4_delay1",
            "depth5_delay1",
            "depth6_delay1",
            "depth8_delay1",
            "depth10_delay1",
            "depth10_spread100_delay1",
            "spread50_depth4_delay1",
            "depth2_delay5",
            "depth8_delay10",
            "depth10_delay5",
        ];
        let mut checked = 0usize;
        let mut worst = 0.0_f64;
        for g in GROUPS {
            for row in array_objects(array_inner(LFO, g)) {
                worst = worst.max(check_windows(row, 1.0e-2));
                checked += 1;
            }
        }
        let anomalies = array_objects(array_inner(LFO, "anomalies"));
        assert_eq!(anomalies.len(), 8, "expected 8 reference anomaly rows");
        // 8 groups * 4 phases + 4 groups * 8 phases - 2 anomalies removed.
        assert_eq!(checked, 72, "unexpected LFO row count");
        assert!(worst < 1.0e-2, "worst LFO diff {worst:.3e}");
    }

    #[test]
    fn behavior_matches_reference() {
        let t0 = 72_000usize;
        let n = t0 + 800;
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let lp = || {
            let p = base_params();
            set_common(&p, 1.0, 4.0, 0.3, 0.0, 0.0, 0.0, 100.0, 100.0);
            p
        };

        // Bypass: exact delayed passthrough (reference delta, zero elsewhere).
        let bp = lp();
        bp.set_plain(P::Bypass.id(), 1.0);
        let (bl, br) = render_stereo_at(&bp, &x, &x, SR);
        let bypass = object_inner(BEHAVIOR, "bypass");
        let yl_ref = f64_list(bypass, "y_l");
        let yr_ref = f64_list(bypass, "y_r");
        for k in 0..8 {
            assert!(
                (f64::from(bl[t0 + LAT + k]) - yl_ref[k]).abs() < 1.0e-7,
                "bypass L[{k}] ref {} got {}",
                yl_ref[k],
                bl[t0 + LAT + k]
            );
            assert!(
                (f64::from(br[t0 + LAT + k]) - yr_ref[k]).abs() < 1.0e-7,
                "bypass R[{k}] ref {} got {}",
                yr_ref[k],
                br[t0 + LAT + k]
            );
        }
        let mut max_other = 0.0_f32;
        for (i, (&l, &r)) in bl.iter().zip(&br).enumerate() {
            if i != t0 + LAT {
                max_other = max_other.max(l.abs()).max(r.abs());
            }
        }
        assert!(max_other < 1.0e-7, "bypass non-delta {max_other}");

        // Silence: auto-bypass emits exact zeros in both modes.
        let sil = object_inner(BEHAVIOR, "silence");
        let zz = vec![0.0_f32; 8192];
        let (sl, sr) = render_stereo_at(&base_params(), &zz, &zz, SR);
        let mute = sl.iter().chain(&sr).fold(0.0_f32, |m, &v| m.max(v.abs()));
        assert!((f64::from(mute) - scalar(sil, "max_abs")).abs() < 1.0e-9, "silence {mute}");
        let scp = base_params();
        scp.set_plain(P::Scroll.id(), 1.0);
        let (sl2, sr2) = render_stereo_at(&scp, &zz, &zz, SR);
        let mute2 = sl2.iter().chain(&sr2).fold(0.0_f32, |m, &v| m.max(v.abs()));
        assert!(
            (f64::from(mute2) - scalar(sil, "scroll_max_abs")).abs() < 1.0e-9,
            "silence scroll {mute2}"
        );

        // Stereo routing: left impulse -> right silent; mono = left channel.
        let st = object_inner(BEHAVIOR, "stereo");
        let li = object_inner(st, "left_impulse_right_silence");
        let lc = scalar(li, "l_center").round() as usize;
        let lwin = f64_list(li, "l_window");
        let zx = vec![0.0_f32; n];
        let (ll, lr) = render_stereo_at(&lp(), &x, &zx, SR);
        for (k, &v) in lwin.iter().enumerate() {
            let got = f64::from(ll[LAT + lc + k]);
            assert!(
                (got - v).abs() < 5.0e-3,
                "stereo L[{k}] ref {v} got {got}"
            );
        }
        let rmax = lr.iter().fold(0.0_f32, |m, &v| m.max(v.abs()));
        assert!(rmax <= 1.0e-7, "stereo right leaked {rmax}");
        let (bl_l, _) = render_stereo_at(&lp(), &x, &x, SR);
        assert!(
            max_abs_diff(&ll, &bl_l) < 1.0e-6,
            "left channel depends on right input"
        );
        let sp0 = base_params();
        set_common(&sp0, 1.0, 4.0, 0.3, 0.0, 0.0, 0.0, 0.0, 100.0);
        let (p0l, p0r) = render_stereo_at(&sp0, &x, &x, SR);
        assert!(max_abs_diff(&p0l, &p0r) < 1.0e-6, "spread 0 channels differ");
        let mono = render_mono_at(&lp(), &x, SR);
        assert_eq!(mono.len(), n, "mono output shape");
        assert!(max_abs_diff(&mono, &ll) < 1.0e-6, "mono is not stereo L");
        let t0_val = scalar(object_inner(st, "mono"), "t0_val");
        assert!(
            (f64::from(mono[t0 + LAT]) - t0_val).abs() < 1.0e-3,
            "mono t0 ref {t0_val} got {}",
            mono[t0 + LAT]
        );

        // Linearity: mix 100, depth 0, delay 1 ms.
        let lin_p = || {
            let p = base_params();
            set_common(&p, 1.0, 0.0, 0.3, 0.0, 0.0, 0.0, 0.0, 100.0);
            p
        };
        let mut per_amp_prev: Option<f64> = None;
        for row in array_objects(array_inner(BEHAVIOR, "linearity")) {
            let amp = scalar(row, "amp") as f32;
            let center = scalar(row, "center").round() as usize;
            let dry_ref = scalar(row, "dry");
            let echo_ref = f64_list(row, "echo");
            let per_amp = scalar(row, "peak_per_amp");
            let mut xa = vec![0.0_f32; n];
            xa[t0] = amp;
            let (yl, _) = render_stereo_at(&lin_p(), &xa, &xa, SR);
            let dry_got = f64::from(yl[t0 + LAT]);
            assert!(
                (dry_got - dry_ref).abs() < 1.0e-5,
                "linearity dry amp {amp} ref {dry_ref} got {dry_got}"
            );
            for (k, &v) in echo_ref.iter().enumerate() {
                let got = f64::from(yl[LAT + center + k]);
                assert!(
                    (got - v).abs() < 2.0e-3,
                    "linearity echo amp {amp} [{k}] ref {v} got {got}"
                );
            }
            let peak = (0..WIN)
                .map(|k| f64::from(yl[LAT + center + k]).abs())
                .fold(0.0_f64, f64::max);
            assert!(
                (peak / f64::from(amp) - per_amp).abs() < 2.0e-3,
                "linearity peak/amp amp {amp} ref {per_amp} got {}",
                peak / f64::from(amp)
            );
            if let Some(prev) = per_amp_prev {
                assert!((peak / f64::from(amp) - prev).abs() < 1.0e-4, "nonlinear peak");
            }
            per_amp_prev = Some(peak / f64::from(amp));
        }
    }

    // --- scroll-mode helpers ----------------------------------------------------

    const C45: f64 = std::f64::consts::FRAC_1_SQRT_2;

    fn hilbert_impulse(n: usize) -> (Vec<f64>, Vec<f64>) {
        let mut b1 = HilbBranch::default();
        let mut b2 = HilbBranch::default();
        let mut h1 = vec![0.0_f64; n];
        let mut h2 = vec![0.0_f64; n];
        for i in 0..n {
            let x = if i == 0 { 1.0 } else { 0.0 };
            h1[i] = hilb_h1(&mut b1, x);
            h2[i] = hilb_h2(&mut b2, x);
        }
        (h1, h2)
    }

    fn norm_deg(a: f64) -> f64 {
        let mut r = a % 360.0;
        if r > 180.0 {
            r -= 360.0;
        }
        if r <= -180.0 {
            r += 360.0;
        }
        r
    }

    /// Least-squares fit `sig ~ c0*b0 + c1*b1`; returns (angle deg, mag, res).
    fn fit2(b0: &[f64], b1: &[f64], sig: &[f64]) -> (f64, f64, f64) {
        let mut g00 = 0.0_f64;
        let mut g01 = 0.0_f64;
        let mut g11 = 0.0_f64;
        let mut r0 = 0.0_f64;
        let mut r1 = 0.0_f64;
        for ((&u, &v), &s) in b0.iter().zip(b1).zip(sig) {
            g00 += u * u;
            g01 += u * v;
            g11 += v * v;
            r0 += u * s;
            r1 += v * s;
        }
        let det = g00 * g11 - g01 * g01;
        let c0 = (r0 * g11 - r1 * g01) / det;
        let c1 = (r1 * g00 - r0 * g01) / det;
        let mut res = 0.0_f64;
        for ((&u, &v), &s) in b0.iter().zip(b1).zip(sig) {
            res = res.max((c0 * u + c1 * v - s).abs());
        }
        (
            norm_deg(c1.atan2(c0).to_degrees()),
            c0.hypot(c1),
            res,
        )
    }

    fn wet_extract(yw: &[f32], yd: &[f32], host: usize, len: usize) -> Vec<f64> {
        (0..len)
            .map(|i| {
                let m = f64::from(yw[LAT + host + i]);
                let d = f64::from(yd[LAT + host + i]);
                (m - C45 * d) / C45
            })
            .collect()
    }

    fn tone_cplx(y: &[f32], host_c: usize, half_w: usize, f0: f64) -> (f64, f64) {
        let len = 2 * half_w;
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        for t in 0..len {
            let hn = host_c - half_w + t;
            let w = 0.5 - 0.5 * (TAU * t as f64 / len as f64).cos();
            let v = f64::from(y[LAT + hn]) * w;
            let ph = TAU * f0 * hn as f64 / SR;
            re += v * ph.cos();
            im -= v * ph.sin();
        }
        (re, im)
    }

    fn ratio_phase_rad(zb: (f64, f64), za: (f64, f64)) -> f64 {
        let re = zb.0 * za.0 + zb.1 * za.1;
        let im = zb.1 * za.0 - zb.0 * za.1;
        im.atan2(re)
    }

    fn solve_dense(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
        let n = b.len();
        for col in 0..n {
            let mut piv = col;
            for r in (col + 1)..n {
                if a[r][col].abs() > a[piv][col].abs() {
                    piv = r;
                }
            }
            a.swap(col, piv);
            b.swap(col, piv);
            let d = a[col][col];
            assert!(d.abs() > 1.0e-12, "singular normal matrix");
            for item in a[col].iter_mut().skip(col) {
                *item /= d;
            }
            b[col] /= d;
            for r in 0..n {
                if r != col {
                    let k = a[r][col];
                    if k != 0.0 {
                        for c in col..n {
                            a[r][c] -= k * a[col][c];
                        }
                        b[r] -= k * b[col];
                    }
                }
            }
        }
        b
    }

    type Cx = (f64, f64);

    fn cmul(a: Cx, b: Cx) -> Cx {
        (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
    }

    fn cdiv(a: Cx, b: Cx) -> Cx {
        let d = b.0 * b.0 + b.1 * b.1;
        ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
    }

    fn hilb_response(f: f64, coeff: &[f64; 4], delay: bool) -> Cx {
        let w = TAU * f / SR;
        let z2: Cx = ((2.0 * w).cos(), -(2.0 * w).sin());
        let mut h: Cx = (1.0, 0.0);
        for &a in coeff {
            let a2 = a * a;
            let num = (a2 - z2.0, -z2.1);
            let den = (1.0 - a2 * z2.0, -a2 * z2.1);
            h = cmul(h, cdiv(num, den));
        }
        if delay {
            h = cmul(h, (w.cos(), -w.sin()));
        }
        h
    }

    #[test]
    fn hilbert_pair_is_quadrature_allpass() {
        for f in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 8000.0, 12000.0] {
            let h1 = hilb_response(f, &H1_A, true);
            let h2 = hilb_response(f, &H2_A, false);
            let m1 = h1.0.hypot(h1.1);
            let m2 = h2.0.hypot(h2.1);
            assert!((m1 - 1.0).abs() < 0.01, "|H1|({f}) = {m1}");
            assert!((m2 - 1.0).abs() < 0.01, "|H2|({f}) = {m2}");
            let q = cdiv(h2, h1);
            let deg = q.1.atan2(q.0).to_degrees();
            assert!(
                (89.3..=90.7).contains(&deg),
                "quadrature({f}) = {deg:.3} deg"
            );
        }
    }

    #[test]
    fn scroll_rotation_matches_reference() {
        let t0 = 1024usize;
        let n = t0 + 6600;
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let (h1, h2) = hilbert_impulse(6600);
        let sc = object_inner(BEHAVIOR, "scroll");
        assert!((scalar(sc, "rotation_deg") - ROT_OFF_DEG).abs() < 0.01);
        let grid = array_objects(array_inner(sc, "rotation_grid"));
        assert_eq!(grid.len(), 12);

        // Dry independence of depth / rate / delay / feedback.
        let indep = object_inner(sc, "dry_independence");
        let mk_dry = |depth: f32, rate: f32, delay: f32, fb: f32| {
            let p = base_params();
            set_common(&p, delay, depth, rate, 0.0, 0.0, fb, 0.0, 0.0);
            p.set_plain(P::Scroll.id(), 1.0);
            p
        };
        let (a_ref, _) = render_stereo_at(&mk_dry(1.0, 0.3, 1.0, 0.0), &x, &x, SR);
        for (name, prm, key) in [
            ("depth10", mk_dry(10.0, 0.3, 1.0, 0.0), "depth10_maxdiff"),
            ("rate1", mk_dry(1.0, 1.0, 1.0, 0.0), "rate1_maxdiff"),
            ("delay10", mk_dry(1.0, 0.3, 10.0, 0.0), "delay10_maxdiff"),
            ("feedback50", mk_dry(1.0, 0.3, 1.0, 50.0), "feedback50_maxdiff"),
        ] {
            let (y, _) = render_stereo_at(&prm, &x, &x, SR);
            let d = max_abs_diff(&a_ref, &y);
            assert!(d < 1.0e-6, "scroll dry independence {name}: {d}");
            assert!(scalar(indep, key) == 0.0);
        }

        for row in grid {
            let off = scalar(row, "offset");
            let sp = scalar(row, "spread");
            let mk = |mix: f32| {
                let p = base_params();
                set_common(&p, 1.0, 0.0, 0.3, off as f32, 0.0, 0.0, sp as f32, mix);
                p.set_plain(P::Scroll.id(), 1.0);
                p
            };
            let (dl, dr) = render_stereo_at(&mk(0.0), &x, &x, SR);
            let (wl, wr) = render_stereo_at(&mk(100.0), &x, &x, SR);
            let base = 0..6000;
            for (ch, yd, yw) in [("l", &dl, &wl), ("r", &dr, &wr)] {
                let sig: Vec<f64> = base
                    .clone()
                    .map(|j| f64::from(yd[LAT + t0 + j]))
                    .collect();
                let (ang, mag, res) = fit2(&h1[..6000], &h2[..6000], &sig);
                assert!(res < 1.0e-4, "dry fit res {res} at off {off} sp {sp} ch {ch}");
                let ka = format!("dry_angle_{ch}");
                let km = format!("dry_mag_{ch}");
                assert!(
                    (norm_deg(ang - scalar(row, &ka))).abs() < 0.05,
                    "dry angle {ch} off {off} sp {sp}: ours {ang} ref {}",
                    scalar(row, &ka)
                );
                assert!(
                    (mag - scalar(row, &km)).abs() < 0.02,
                    "dry mag {ch} off {off} sp {sp}: ours {mag}"
                );

                let wet = wet_extract(yw, yd, t0 + 500, 2000);
                let sh = 500usize;
                let b0: Vec<f64> = (0..2000).map(|j| h1[j + sh - 47]).collect();
                let b1: Vec<f64> = (0..2000).map(|j| h2[j + sh - 47]).collect();
                let (ang_w, mag_w, res_w) = fit2(&b0, &b1, &wet);
                assert!(
                    res_w < 1.0e-4,
                    "wet fit res {res_w} at off {off} sp {sp} ch {ch}"
                );
                let ka = format!("wet_angle_{ch}");
                let km = format!("wet_mag_{ch}");
                assert!(
                    (norm_deg(ang_w - scalar(row, &ka))).abs() < 0.05,
                    "wet angle {ch} off {off} sp {sp}: ours {ang_w} ref {}",
                    scalar(row, &ka)
                );
                assert!(
                    (mag_w - scalar(row, &km)).abs() < 0.02,
                    "wet mag {ch} off {off} sp {sp}: ours {mag_w}"
                );
            }
        }
    }

    #[test]
    fn scroll_motion_matches_reference() {
        let nt = 100_000usize;
        let tone: Vec<f32> = (0..nt)
            .map(|i| (0.1 * (TAU * 1000.0 * i as f64 / SR).sin()) as f32)
            .collect();
        let sc = object_inner(BEHAVIOR, "scroll");
        let motion = array_objects(array_inner(sc, "motion"));
        assert_eq!(motion.len(), 2);
        let c_a = 32_000usize;
        let c_b = 68_000usize;
        let dt = (c_b - c_a) as f64 / SR;
        let hw = 4800usize;
        for row in motion {
            let mv = scalar(row, "motion") as f32;
            let mk = |mix: f32| {
                let p = base_params();
                set_common(&p, 1.0, 0.0, 0.3, 0.0, mv, 0.0, 0.0, mix);
                p.set_plain(P::Scroll.id(), 1.0);
                p
            };
            let (dry, _) = render_stereo_at(&mk(0.0), &tone, &tone, SR);
            let (mix, _) = render_stereo_at(&mk(100.0), &tone, &tone, SR);
            let wet: Vec<f32> = (0..nt)
                .map(|i| {
                    ((f64::from(mix[i]) - C45 * f64::from(dry[i])) / C45) as f32
                })
                .collect();
            let za_d = tone_cplx(&dry, c_a, hw, 1000.0);
            let zb_d = tone_cplx(&dry, c_b, hw, 1000.0);
            let dry_hz = ratio_phase_rad(zb_d, za_d) / (TAU * dt);
            let za_w = tone_cplx(&wet, c_a, hw, 1000.0);
            let zb_w = tone_cplx(&wet, c_b, hw, 1000.0);
            let wet_hz = ratio_phase_rad(zb_w, za_w) / (TAU * dt);
            let ratio = zb_d.0.hypot(zb_d.1) / za_d.0.hypot(za_d.1);
            let ref_dry = scalar(row, "dry_hz");
            let ref_wet = scalar(row, "wet_hz");
            assert!(
                (dry_hz - ref_dry).abs() < 0.03,
                "motion {mv}: dry {dry_hz} ref {ref_dry}"
            );
            assert!(
                (wet_hz - ref_wet).abs() < 0.03,
                "motion {mv}: wet {wet_hz} ref {ref_wet}"
            );
            assert!(
                (ratio - scalar(row, "dry_mag_ratio")).abs() < 0.03,
                "motion {mv}: mag ratio {ratio}"
            );
        }
    }

    #[test]
    fn scroll_feedback_matches_reference() {
        let t0 = 1024usize;
        let df = 479usize;
        let j_start = df - 200;
        let j_end = 4 * df + 3300;
        let n = t0 + j_end + 200;
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let mk = |mix: f32| {
            let p = base_params();
            set_common(&p, 10.0, 0.0, 0.3, 0.0, 0.0, 50.0, 0.0, mix);
            p.set_plain(P::Scroll.id(), 1.0);
            p
        };
        let (dry, _) = render_stereo_at(&mk(0.0), &x, &x, SR);
        let (mix, _) = render_stereo_at(&mk(100.0), &x, &x, SR);
        let len = j_end - j_start;
        let wet = wet_extract(&mix, &dry, t0 + j_start, len);
        let (h1, h2) = hilbert_impulse(j_end + 8);

        // Least squares over shifted H1/H2 for echoes k = 1..NE; the extra
        // echoes (5..NE) absorb the tail the 4-echo reference fit leaves in its
        // 0.048 residual.
        const NE: usize = 10;
        let cols = 2 * NE;
        let mut ata = vec![vec![0.0_f64; cols]; cols];
        let mut atb = vec![0.0_f64; cols];
        let mut basis = vec![vec![0.0_f64; len]; cols];
        for k in 1..=NE {
            let shift = k * df;
            let c0 = 2 * (k - 1);
            for i in 0..len {
                let j = j_start + i;
                if j >= shift {
                    basis[c0][i] = h1[j - shift];
                    basis[c0 + 1][i] = h2[j - shift];
                }
            }
        }
        for p in 0..cols {
            for q in p..cols {
                let s: f64 = basis[p].iter().zip(&basis[q]).map(|(a, b)| a * b).sum();
                ata[p][q] = s;
                ata[q][p] = s;
            }
            atb[p] = basis[p].iter().zip(&wet).map(|(a, b)| a * b).sum();
        }
        let sol = solve_dense(ata, atb);
        let mut res = 0.0_f64;
        for i in 0..len {
            let mut v = 0.0_f64;
            for p in 0..cols {
                v += sol[p] * basis[p][i];
            }
            res = res.max((v - wet[i]).abs());
        }
        assert!(res < 1.0e-3, "scroll feedback fit residual {res}");
        // Remaining echoes follow the geometric g^(k-1) law.
        for k in 5..=NE {
            let mag = sol[2 * (k - 1)].hypot(sol[2 * (k - 1) + 1]);
            let expect = 0.5_f64.powi(k as i32 - 1);
            assert!(
                (mag - expect).abs() < 0.01,
                "scroll fb k {k}: mag {mag} expected {expect}"
            );
        }

        let sc = object_inner(BEHAVIOR, "scroll");
        let fb = object_inner(sc, "feedback");
        let echoes = array_objects(array_inner(fb, "echoes"));
        assert_eq!(echoes.len(), 4);
        let beta = -ROT_OFF_DEG;
        for (i, e) in echoes.iter().enumerate() {
            let ca = sol[2 * i];
            let cb = sol[2 * i + 1];
            let ang = norm_deg(cb.atan2(ca).to_degrees());
            let mag = ca.hypot(cb);
            let k = scalar(e, "k").round() as usize;
            assert_eq!(k, i + 1);
            assert!(
                (mag - scalar(e, "mag")).abs() < 0.02,
                "scroll fb k {k}: mag {mag} ref {}",
                scalar(e, "mag")
            );
            assert!(
                (norm_deg(ang - beta)).abs() < 0.1,
                "scroll fb k {k}: angle {ang} expected {beta}"
            );
            if k == 1 {
                assert!(
                    (norm_deg(ang - scalar(e, "angle"))).abs() < 0.1,
                    "scroll fb k1 angle {ang} ref {}",
                    scalar(e, "angle")
                );
            } else {
                // Reference drifts -4.33 deg/pass (not modelled, see NOTES.md);
                // every pass re-applies the rotation there, our ring does not.
                let drift_tol = 4.6 * (k as f64 - 1.0) + 0.5;
                let d_ang = norm_deg(ang - scalar(e, "angle")).abs();
                assert!(
                    d_ang < drift_tol,
                    "scroll fb k {k}: angle {ang} ref {} drift {d_ang} tol {drift_tol}",
                    scalar(e, "angle")
                );
            }
        }
    }

    #[test]
    fn scroll_modulation_is_live_and_spread_dependent() {
        let t0 = 72_000usize;
        let n = t0 + 20_000;
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let mk = |spread: f32| {
            let p = base_params();
            set_common(&p, 10.0, 10.0, 0.3, 0.0, 0.0, 0.0, spread, 100.0);
            p.set_plain(P::Scroll.id(), 1.0);
            p
        };
        let p100 = mk(100.0);
        let (yl, yr) = render_stereo_at(&p100, &x, &x, SR);
        let d0 = {
            let p = base_params();
            set_common(&p, 10.0, 10.0, 0.3, 0.0, 0.0, 0.0, 100.0, 0.0);
            p.set_plain(P::Scroll.id(), 1.0);
            p
        };
        let (dry, _) = render_stereo_at(&d0, &x, &x, SR);
        let wet_l = wet_extract(&yl, &dry, t0 + 150, 1500);
        let wet_r = wet_extract(&yr, &dry, t0 + 150, 1500);
        let pk = |v: &[f64]| v.iter().fold(0.0_f64, |m, &x| m.max(x.abs()));
        assert!(pk(&wet_l) > 0.1 && pk(&wet_l) < 1.3, "mod wet L peak {}", pk(&wet_l));
        assert!(pk(&wet_r) > 0.1 && pk(&wet_r) < 1.3, "mod wet R peak {}", pk(&wet_r));
        let lr_diff = wet_l
            .iter()
            .zip(&wet_r)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f64, f64::max);
        assert!(lr_diff > 0.05, "spread 100 L/R identical ({lr_diff})");
        let (y0, _) = render_stereo_at(&mk(0.0), &x, &x, SR);
        assert!(max_abs_diff(&yl, &y0) > 0.01, "spread does not change scroll wet");
    }

    #[test]
    fn silence_auto_bypass_matches_full_render() {
        let static_rows = array_objects(array_inner(STATIC, "rows"));
        let row = static_rows
            .iter()
            .find(|r| string(r, "tag") == "delay_1")
            .expect("delay_1 row");
        let t0 = scalar(row, "t0").round() as usize;
        let p = row_params(row);
        let (full_l, full_r) = render_row(row);

        p.snap_smoothers();
        let mut st = Flanger::init(&p, SR);
        Flanger::reset(&mut st, &p, &AudioConfig::new(SR, 64));
        let mut out_l = Vec::with_capacity(full_l.len());
        let mut out_r = Vec::with_capacity(full_r.len());
        let mut pos = 0usize;
        let mut silent_blocks = 0usize;
        while pos < full_l.len() {
            let chunk = (full_l.len() - pos).min(7777);
            let mut xl = vec![0.0_f32; chunk];
            let mut xr = vec![0.0_f32; chunk];
            if (pos..pos + chunk).contains(&t0) {
                xl[t0 - pos] = 1.0;
                xr[t0 - pos] = 1.0;
            } else if pos + chunk <= t0 {
                silent_blocks += 1;
            }
            let (l, r) = run_stereo(&mut st, &p, &xl, &xr);
            out_l.extend(l);
            out_r.extend(r);
            pos += chunk;
        }
        assert!(silent_blocks >= 5, "expected leading silent blocks, got {silent_blocks}");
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
        set_common(&dry_p, 1.0, 1.0, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0);
        dry_p.snap_smoothers();
        let y_dry = {
            let mut st = Flanger::init(&dry_p, SR);
            Flanger::reset(&mut st, &dry_p, &AudioConfig::new(SR, n));
            let (l, _) = run_stereo(&mut st, &dry_p, &x, &x);
            l
        };
        let wet_p = base_params();
        set_common(&wet_p, 1.0, 1.0, 0.3, 0.0, 0.0, 0.0, 0.0, 100.0);
        wet_p.snap_smoothers();
        let y_wet = {
            let mut st = Flanger::init(&wet_p, SR);
            Flanger::reset(&mut st, &wet_p, &AudioConfig::new(SR, n));
            let (l, _) = run_stereo(&mut st, &wet_p, &x, &x);
            l
        };

        let p = base_params();
        set_common(&p, 1.0, 1.0, 0.3, 0.0, 0.0, 0.0, 0.0, 0.0);
        p.snap_smoothers();
        p.set_plain(P::Mix.id(), 100.0);
        let mut st = Flanger::init(&p, SR);
        Flanger::reset(&mut st, &p, &AudioConfig::new(SR, n));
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
        set_common(&p, 1.0, 1.0, 0.3, 0.0, 0.5, 0.0, 25.0, 100.0);
        let (sl, sr) = render_stereo_at(&p, &x, &x, SR);
        let split = 1234;
        p.snap_smoothers();
        let mut st = Flanger::init(&p, SR);
        Flanger::reset(&mut st, &p, &AudioConfig::new(SR, split));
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

