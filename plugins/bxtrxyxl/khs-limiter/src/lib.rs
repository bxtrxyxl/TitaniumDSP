//! Limiter.T (kHs Limiter reference): transparent lookahead peak limiter.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-limiter/`
//! (48 kHz, pre-rolled / "warm" probes, pedalboard latency-compensated):
//! - static ceiling is exact: output peak = `10^(threshold_dB / 20)` with the
//!   gain reduction coefficient `A = max(1, |x| / T)` (THD < -158 dB, only the
//!   amplitude changes); stereo-linked on `max(|L|, |R|)`;
//! - input gain sits before the detector, output gain after the limiter;
//! - 2 ms lookahead window `W = round(2 ms * sr)`: the plugin declares
//!   `W - 1` samples of latency and delays its output by `W - 1`. In the
//!   latency-compensated ("aligned") view an upward step at sample `s` ramps
//!   `A` from its old value to the target with a smoothstep over
//!   `[s - W + 1, s]` — causal raw-time equivalent: the detector's target is
//!   the sliding maximum of `max(1, |x|/T)` over the last `W` raw samples;
//! - attack toward a larger target: smoothstep ramp over `W` samples
//!   (re-started from the current `A` with the ramp fraction reset only when
//!   a larger target arrives while ramping); otherwise exponential release
//!   `A <- M + (A - M) * 2^(-1 / (release_ms * sr / 1000))` toward the
//!   sliding-max target `M`, so `A - 1` halves in exactly `release` ms.
//!
//! Accuracy against the saved traces (unit tests):
//! - step up/down aligned `A`: < 0.01 abs;
//! - steady 100 Hz sine, amplitude 2.0, threshold -6.01 dB: max `|dA|`
//!   0.00005 (release 500 ms), 0.002 (23 ms), ~0.15 (1 ms, extreme corner
//!   where the real detector releases faster between peaks);
//! - static ceiling: <= 0.001 dB (reference rounds its threshold to a
//!   0.03 dB stream, e.g. -6 -> -6.01 dB; our float threshold is continuous).
//!
//! The reference's ~170 ms threshold ramp right after instantiation is a
//! power-on artefact and is intentionally not modelled.

use aura::prelude::*;
use dsp_core::{db_to_lin, flush_denormal};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use LimiterParamsParamId as P;

#[derive(Params)]
pub struct LimiterParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Input Gain",
        range = "linear(-20, 20)",
        default = 0.0,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub input_gain: FloatParam,
    #[param(
        id = 3,
        name = "Output Gain",
        range = "linear(-20, 20)",
        default = 0.0,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub output_gain: FloatParam,
    #[param(
        id = 4,
        name = "Threshold",
        range = "linear(-20, 6)",
        default = 0.0,
        unit = "dB",
        smooth = "exp(20)"
    )]
    pub threshold: FloatParam,
    #[param(
        id = 5,
        name = "Release",
        range = "linear(1, 500)",
        default = 23.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub release: FloatParam,
}

pub struct Limiter;

pub struct DspState {
    sample_rate: f32,
    /// Lookahead window length in samples: `round(2 ms * sr)`.
    window: usize,
    /// Samples of latency declared to the host: `window - 1`.
    latency: usize,
    /// Ring write cursor (also read slot is `(pos + 1) % window`).
    pos: usize,
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    targets: Vec<f32>,
    /// Gain-reduction coefficient `A >= 1` (output = delayed / A).
    env: f32,
    ramping: bool,
    rf: f32,
    rt: f32,
    k: u32,
    silent_blocks: u32,
    /// Samples until the delay line + target ring are flushed of signal.
    delay_hold: usize,
}

#[inline]
fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

#[inline]
fn release_coef(rel_ms: f32, sr: f32) -> f32 {
    // Half-life = release ms: r^n = 0.5 at t = release ms.
    (-1000.0 / (rel_ms.max(0.05) * sr)).exp2()
}

impl DspState {
    fn window_for(sr: f32) -> usize {
        ((0.002 * sr).round() as usize).max(1)
    }

    fn allocate(sr: f32) -> Self {
        let window = Self::window_for(sr);
        Self {
            sample_rate: sr,
            window,
            latency: window - 1,
            pos: 0,
            delay_l: vec![0.0; window],
            delay_r: vec![0.0; window],
            targets: vec![1.0; window],
            env: 1.0,
            ramping: false,
            rf: 1.0,
            rt: 1.0,
            k: 0,
            silent_blocks: 0,
            delay_hold: 0,
        }
    }

    fn clear(&mut self) {
        self.pos = 0;
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.targets.fill(1.0);
        self.env = 1.0;
        self.ramping = false;
        self.rf = 1.0;
        self.rt = 1.0;
        self.k = 0;
        self.silent_blocks = 0;
        self.delay_hold = 0;
    }

    /// One envelope step given the sliding-max target `m >= 1`.
    #[inline]
    fn step_env(&mut self, m: f32, r: f32) {
        if m > self.env {
            if !self.ramping || m > self.rt {
                self.ramping = true;
                self.rf = self.env;
                self.rt = m;
                self.k = 0;
            }
            self.k += 1;
            let x = self.k as f32 / self.window as f32;
            let s = smoothstep(x);
            self.env = self.rf + (self.rt - self.rf) * s;
            if self.k as usize >= self.window {
                self.ramping = false;
            }
        } else {
            self.ramping = false;
            self.env = m + (self.env - m) * r;
        }
    }
}

impl PluginLogic for Limiter {
    type Params = LimiterParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new("Limiter.T", "bxtrxyxl", env!("CARGO_PKG_VERSION"), "khs-limiter");
        info.clap_id = "com.bxtrxyxl.studio.khs-limiter";
        info.vst3_id = "com.bxtrxyxl.studio.khs-limiter";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_params: &Self::Params, sample_rate: f64) -> Self::DspState {
        DspState::allocate(sample_rate as f32)
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, config: &AudioConfig) {
        state.sample_rate = config.sample_rate as f32;
        let window = DspState::window_for(state.sample_rate);
        if window != state.window {
            *state = DspState::allocate(state.sample_rate);
        } else {
            state.clear();
        }
    }

    fn latency(state: &Self::DspState) -> u32 {
        u32::try_from(state.latency).unwrap_or(u32::MAX)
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

        // Input peak for the silence auto-bypass (raw input before gain).
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }

        // Fully silent block and flushed state: skip the DSP loop, advance the
        // smoothers and let the release decay toward unity in closed form.
        if peak < 1.0e-20 && state.delay_hold == 0 {
            for _ in 0..n {
                let _ = params.input_gain.raw_smoothed_next();
                let _ = params.output_gain.raw_smoothed_next();
                let _ = params.threshold.raw_smoothed_next();
                let _ = params.release.raw_smoothed_next();
            }
            if !bypass && state.env > 1.0 {
                let r = release_coef(params.release.value(), state.sample_rate);
                state.env = 1.0 + (state.env - 1.0) * r.powi(i32::try_from(n).unwrap_or(i32::MAX));
            }
            state.ramping = false;
            state.rf = 1.0;
            state.rt = 1.0;
            state.k = 0;
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            state.silent_blocks = state.silent_blocks.saturating_add(1);
            return ProcessStatus::Continue;
        }
        state.silent_blocks = 0;

        let stereo = inputs >= 2 && outputs >= 2;
        let mono = !stereo && inputs >= 1 && outputs >= 1;
        let w = state.window;
        let sr = state.sample_rate;

        if !stereo && !mono {
            for _ in 0..n {
                let _ = params.input_gain.raw_smoothed_next();
                let _ = params.output_gain.raw_smoothed_next();
                let _ = params.threshold.raw_smoothed_next();
                let _ = params.release.raw_smoothed_next();
            }
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        for i in 0..n {
            let gin = db_to_lin(params.input_gain.raw_smoothed_next());
            let gout = db_to_lin(params.output_gain.raw_smoothed_next());
            let thr = db_to_lin(params.threshold.raw_smoothed_next());
            let rel = params.release.raw_smoothed_next();
            let r = release_coef(rel, sr);

            let (raw_l, raw_r, mag) = if stereo {
                let l = buffer.input(0)[i];
                let rr = buffer.input(1)[i];
                let in_l = l * gin;
                let in_r = rr * gin;
                (l, rr, in_l.abs().max(in_r.abs()))
            } else {
                let l = buffer.input(0)[i];
                (l, 0.0, (l * gin).abs())
            };

            let t = (mag / thr).max(1.0);

            // Push into the lookahead delay + sliding-max ring.
            let pos = state.pos;
            state.targets[pos] = t;
            if stereo {
                state.delay_l[pos] = raw_l * gin;
                state.delay_r[pos] = raw_r * gin;
            } else {
                state.delay_l[pos] = raw_l * gin;
            }
            let mut m = 1.0_f32;
            for &v in &state.targets {
                if v > m {
                    m = v;
                }
            }
            state.step_env(m, r);

            // Delayed sample sits W - 1 slots ahead of the write cursor.
            let rd = if pos + 1 == w { 0 } else { pos + 1 };
            let inv_e = 1.0 / state.env;
            let dl = state.delay_l[rd];
            let dr = state.delay_r[rd];
            state.pos = rd;

            if stereo {
                let (ol, or) = if bypass {
                    (raw_l, raw_r)
                } else {
                    (dl * inv_e * gout, dr * inv_e * gout)
                };
                buffer.output(0)[i] = flush_denormal(ol);
                buffer.output(1)[i] = flush_denormal(or);
            } else {
                let o = if bypass { raw_l } else { dl * inv_e * gout };
                buffer.output(0)[i] = flush_denormal(o);
            }

            if mag > 1.0e-20 {
                state.delay_hold = w;
            } else if state.delay_hold > 0 {
                state.delay_hold -= 1;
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

        let zoom = UiZoom::new(620, 252);
        let build_zoom = zoom.clone();
        let sync_zoom = zoom.clone();
        Some(
            LxSlintEditor::new_with_zoom(
                params,
                zoom,
                move |ctx| {
                    let ui = AppWindow::new().expect("slint component");
                    let p = ctx.params.clone();
                    ui.on_input_changed(move |v| p.set_plain(P::InputGain.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_threshold_changed(move |v| p.set_plain(P::Threshold.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_release_changed(move |v| p.set_plain(P::Release.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_output_changed(move |v| p.set_plain(P::OutputGain.id(), f64::from(v)));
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
                    #[allow(clippy::cast_possible_truncation)]
                    let input = ctx.params.get_plain(P::InputGain.id()).unwrap_or(0.0) as f32;
                    if (input - ui.get_p_input()).abs() > 1.0e-4 {
                        ui.set_p_input(input);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let thr = ctx.params.get_plain(P::Threshold.id()).unwrap_or(0.0) as f32;
                    if (thr - ui.get_p_threshold()).abs() > 1.0e-4 {
                        ui.set_p_threshold(thr);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let rel = ctx.params.get_plain(P::Release.id()).unwrap_or(23.0) as f32;
                    if (rel - ui.get_p_release()).abs() > 1.0e-3 {
                        ui.set_p_release(rel);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let output = ctx.params.get_plain(P::OutputGain.id()).unwrap_or(0.0) as f32;
                    if (output - ui.get_p_output()).abs() > 1.0e-4 {
                        ui.set_p_output(output);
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
    unsafe { aura::clap::get_factory::<Limiter>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WARM: &str = include_str!("../../../../tools/analyzer/references/khs-limiter/warm_aligned.json");
    const THR: f64 = -6.01;
    const T_REF: f32 = 0.500_612_3; // 10^(-6.01/20)

    fn render_at(params: &LimiterParams, l: &[f32], r: &[f32], sr: f64) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        let n = l.len();
        let in_buf = vec![l.to_vec(), r.to_vec()];
        let mut out_buf = vec![vec![0.0_f32; n]; 2];
        let in_refs: Vec<&[f32]> = in_buf.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out_buf.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Limiter::init(params, sr);
        Limiter::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Limiter::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    fn render(params: &LimiterParams, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
        render_at(params, l, r, 48_000.0)
    }

    fn latency_at(sr: f64) -> usize {
        let p = LimiterParams::default();
        let state = Limiter::init(&p, sr);
        Limiter::latency(&state) as usize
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

    /// Aligned `A = x / y` at the given absolute indices (raw output shifted by latency).
    fn aligned_a(x: &[f32], raw: &[f32], latency: usize, indices: &[usize]) -> Vec<f32> {
        indices
            .iter()
            .map(|&i| {
                let xv = x[i];
                let yv = raw[i + latency];
                if xv.abs() < 1.0e-4 || yv.abs() < 1.0e-9 {
                    f32::NAN
                } else {
                    xv / yv
                }
            })
            .collect()
    }

    fn sine(n: usize, freq: f32, amp: f32, sr: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / sr).sin())
            .collect()
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0_f32, |a, &v| a.max(v.abs()))
    }

    #[test]
    fn info_and_latency() {
        let info = Limiter::info();
        assert_eq!(info.name, "Limiter.T");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-limiter");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-limiter");
        // Reference reports round(2 ms * sr) - 1 samples.
        assert_eq!(latency_at(48_000.0), 95);
        assert_eq!(latency_at(44_100.0), 87);
        assert_eq!(latency_at(96_000.0), 191);
    }

    #[test]
    fn static_ceiling_matches_reference() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 1.0);
        let lat = latency_at(48_000.0);
        // harm_thr-6.json: amp 0.5 is transparent, amp 0.75 and 1.0 clamp to 0.50061.
        for (amp, expected) in [(0.5_f32, 0.5_f32), (0.75, T_REF), (1.0, T_REF)] {
            let s = sine(9_600, 1000.0, amp, 48_000.0);
            let (l, _) = render(&p, &s, &s);
            let out_peak = peak(&l[4800 + lat..]);
            assert!(
                (out_peak - expected).abs() < 1.0e-3,
                "amp {amp}: out peak {out_peak} expected {expected}"
            );
        }
        // harm_thr0.json: default threshold 0 dB, amp 1.2 clamps to ~0.9993 (our 1.0, -0.006 dB ref bias).
        let p0 = LimiterParams::default();
        p0.set_plain(P::Release.id(), 23.0);
        let s = sine(9_600, 1000.0, 1.2, 48_000.0);
        let (l, _) = render(&p0, &s, &s);
        let out_peak = peak(&l[4800 + lat..]);
        assert!((out_peak - 1.0).abs() < 2.0e-3, "thr 0 ceiling {out_peak}");
    }

    #[test]
    fn transparent_below_threshold() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 1.0);
        let s = sine(9_600, 1000.0, 0.25, 48_000.0);
        let (l, r) = render(&p, &s, &s);
        let lat = latency_at(48_000.0);
        for i in 2000..4800 {
            assert!((l[i + lat] - s[i]).abs() < 1.0e-5, "sample {i}");
            assert!((r[i + lat] - s[i]).abs() < 1.0e-5);
        }
    }

    #[test]
    fn warm_step_up_matches_reference() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 500.0);
        let t = json_numbers(WARM, "step_up");
        let offs = json_numbers(WARM, "step_up_offsets");
        let n = 38_400;
        let s = 24_000;
        let mut x = vec![0.05_f32; n];
        x[s..].fill(2.0);
        let (raw, _) = render(&p, &x, &x);
        let lat = latency_at(48_000.0);
        let idx: Vec<usize> = offs.iter().map(|o| (s as i32 + *o as i32) as usize).collect();
        let a = aligned_a(&x, &raw, lat, &idx);
        let mut max_err = 0.0_f32;
        for (k, (&got, &want)) in a.iter().zip(t.iter()).enumerate() {
            if want.is_nan() || got.is_nan() {
                continue;
            }
            max_err = max_err.max((got - want).abs());
            assert!(
                (got - want).abs() < 0.01,
                "offset {} got {got} want {want}",
                offs[k]
            );
        }
        assert!(max_err < 0.01, "step up max err {max_err}");
    }

    #[test]
    fn warm_step_down_release_matches_reference() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 23.0);
        let t = json_numbers(WARM, "step_down");
        let offs = json_numbers(WARM, "step_down_offsets");
        let n = 38_400;
        let s = 24_000;
        let mut x = vec![2.0_f32; n];
        x[s..].fill(0.1);
        let (raw, _) = render(&p, &x, &x);
        let lat = latency_at(48_000.0);
        let idx: Vec<usize> = offs.iter().map(|o| s + *o as usize).collect();
        let a = aligned_a(&x, &raw, lat, &idx);
        let mut max_err = 0.0_f32;
        for (k, (&got, &want)) in a.iter().zip(t.iter()).enumerate() {
            if want.is_nan() || got.is_nan() {
                continue;
            }
            max_err = max_err.max((got - want).abs());
            assert!(
                (got - want).abs() < 0.01,
                "offset {} got {got} want {want}",
                offs[k]
            );
        }
        assert!(max_err < 0.01, "step down max err {max_err}");
        // Release half-life: A - 1 halves after exactly 23 ms = 1104 samples.
        let a0 = 2.0 / T_REF;
        let half = s + 1104;
        let y_half = raw[half + lat];
        let a_half = x[half] / y_half;
        let want = 1.0 + (a0 - 1.0) * 0.5;
        assert!((a_half - want).abs() < 0.02, "half-life A {a_half} want {want}");
    }

    #[test]
    fn warm_sine_hold_matches_reference() {
        let lat = latency_at(48_000.0);
        let n = 57_600;
        let x = sine(n, 100.0, 2.0, 48_000.0);
        let pk = 120 + 480 * 100;
        // (release, tolerance): docs in module header.
        for (release, tol) in [(500.0_f32, 0.003_f32), (23.0, 0.01), (1.0, 0.2)] {
            let key = format!("sine100_r{}", release as i32);
            let want_vec = json_numbers(WARM, &key);
            let offs = json_numbers(WARM, &format!("{key}_offsets"));
            let p = LimiterParams::default();
            p.set_plain(P::Threshold.id(), THR);
            p.set_plain(P::Release.id(), f64::from(release));
            let (raw, _) = render(&p, &x, &x);
            let idx: Vec<usize> = offs
                .iter()
                .map(|o| (pk as i32 + *o as i32) as usize)
                .collect();
            let a = aligned_a(&x, &raw, lat, &idx);
            let mut max_err = 0.0_f32;
            for (k, (&got, &want)) in a.iter().zip(want_vec.iter()).enumerate() {
                if want.is_nan() || got.is_nan() {
                    continue;
                }
                max_err = max_err.max((got - want).abs());
                assert!(
                    (got - want).abs() < tol,
                    "{key} rel {} got {got} want {want}",
                    offs[k]
                );
            }
            assert!(max_err < tol, "{key} max err {max_err}");
        }
    }

    #[test]
    fn input_and_output_gain_scale_the_chain() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 1.0);
        p.set_plain(P::InputGain.id(), 6.0);
        // +6 dB input (x=0.5 -> 0.9979) hits the -6.01 dB ceiling.
        let s = sine(9_600, 1000.0, 0.5, 48_000.0);
        let (l, _) = render(&p, &s, &s);
        let lat = latency_at(48_000.0);
        assert!((peak(&l[4800 + lat..]) - T_REF).abs() < 1.0e-3);
        // Output gain +6 dB: 0.50061 * 10^(6/20) = 0.99885.
        p.set_plain(P::OutputGain.id(), 6.0);
        let (l, _) = render(&p, &s, &s);
        let want = T_REF * 10.0_f32.powf(6.0 / 20.0);
        assert!((peak(&l[4800 + lat..]) - want).abs() < 2.0e-3);
    }

    #[test]
    fn stereo_link_uses_the_louder_channel() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 1.0);
        let n = 9_600;
        let loud = sine(n, 1000.0, 2.0, 48_000.0);
        let quiet = sine(n, 1000.0, 0.5, 48_000.0);
        let (ol, or) = render(&p, &loud, &quiet);
        let lat = latency_at(48_000.0);
        assert!((peak(&ol[4800 + lat..]) - T_REF).abs() < 1.0e-3);
        // Quiet channel gets the same reduction A = 2.0 / T -> 0.5 * T / 2.
        let want_r = 0.5 * T_REF / 2.0;
        assert!(
            (peak(&or[4800 + lat..]) - want_r).abs() < 1.0e-3,
            "right peak {}",
            peak(&or[4800 + lat..])
        );
    }

    #[test]
    fn single_impulse_is_fully_limited_when_it_exits_the_delay() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Release.id(), 23.0);
        let n = 4_800;
        let s = 1_000;
        let mut x = vec![0.0_f32; n];
        x[s] = 0.6;
        let (raw, _) = render(&p, &x, &x);
        let lat = latency_at(48_000.0);
        assert!((raw[s + lat] - T_REF).abs() < 1.0e-3, "y = {}", raw[s + lat]);
        // Looks like a pure W-1 sample delay for sub-threshold signal.
        let mut xq = vec![0.0_f32; n];
        xq[s] = 0.5;
        let (raw_q, _) = render(&p, &xq, &xq);
        assert!((raw_q[s + lat] - 0.5).abs() < 1.0e-5);
    }

    #[test]
    fn bypass_copies_input() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        p.set_plain(P::Bypass.id(), 1.0);
        let s = sine(4_800, 1000.0, 2.0, 48_000.0);
        let (l, r) = render(&p, &s, &s);
        for i in 0..4_800 {
            assert!((l[i] - s[i]).abs() < 1.0e-6);
            assert!((r[i] - s[i]).abs() < 1.0e-6);
        }
    }

    #[test]
    fn silence_path_is_clean_and_flushes_tail() {
        let p = LimiterParams::default();
        p.set_plain(P::Threshold.id(), THR);
        let lat = latency_at(48_000.0);
        // Loud burst then a long silent block: tail must flush, then zeros.
        let mut x = vec![0.0_f32; 9_600];
        x[..960].fill(2.0);
        let (raw, _) = render(&p, &x, &x);
        let tail_end = 960 + lat + 100;
        let tail_peak = peak(&raw[tail_end..]);
        assert!(tail_peak < 1.0e-6, "tail peak {tail_peak}");
    }
}
