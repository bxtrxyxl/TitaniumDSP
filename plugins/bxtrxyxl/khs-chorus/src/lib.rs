//! Chorus.T (kHs Chorus reference): 2/3-tap modulated-delay chorus.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-chorus/`
//! (48 kHz, pedalboard VST3 host, raw parameter values):
//! - LFO phase `theta(n) = 2*pi*rate*n/SR` (starts at 0 at n = 0, f64).
//! - Voice delay in samples: `d = base_ms*SR/1000 + 1 + A*(1 + sin(theta + psi))`
//!   with `A = depth/2 * SR/1000`; fractional read is 4-tap Catmull-Rom.
//! - taps = 2: dry `1 - m/2`, one voice per channel, gain `m/2`,
//!   `base_ms = delay`, `psi_L = 0`, `psi_R = pi * spread/100`.
//! - taps = 3: dry `1 - m`, three voices with gain `g = 0.6*m`:
//!   A `base 0`, `psi 0`, gains L=g R=g;
//!   B `base 0.5*delay`, `psi +120deg`, gains L=g R=(1-s)g;
//!   C `base 1.0*delay`, `psi -120deg`, gains L=(1-s)g R=g.
//! - Each channel has its own delay line; bypass is an exact passthrough; the
//!   plugin reports zero latency.
//!
//! The reference's cold-start ramp and its LFO timing wander at high
//! depth/delay are host/implementation artifacts and not modelled (see
//! NOTES.md); our LFO is the exact analytic phase.

use std::f64::consts::{PI, TAU};

use aura::prelude::*;
use dsp_core::flush_denormal;

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use ChorusParamsParamId as P;

/// Maximum voice delay in milliseconds: 100 ms base (taps = 3 voice C) plus
/// the full 100 ms modulation peak (`2 * depth/2` at depth 100).
const MAX_DELAY_MS: f64 = 200.0;

#[derive(Params)]
pub struct ChorusParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Delay",
        range = "log(0.5, 100)",
        default = 4.0,
        unit = "ms",
        smooth = "log(20)"
    )]
    pub delay: FloatParam,
    #[param(
        id = 3,
        name = "Depth",
        range = "log(0.5, 100)",
        default = 4.0,
        unit = "ms",
        smooth = "exp(20)"
    )]
    pub depth: FloatParam,
    #[param(
        id = 4,
        name = "Rate",
        range = "log(0.05, 10)",
        default = 0.6,
        unit = "Hz",
        smooth = "log(75)"
    )]
    pub rate: FloatParam,
    #[param(
        id = 5,
        name = "Spread",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub spread: FloatParam,
    #[param(
        id = 6,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
    #[param(id = 7, name = "Taps", range = "discrete(0, 1)", default = 0, unit = "none")]
    pub taps: IntParam,
}

/// Chorus.T plugin logic marker type.
pub struct Chorus;

pub struct DspState {
    sr_f: f64,
    /// LFO phase in cycles, `[0, 1)`, kept in f64 to match the analytic
    /// `rate * n / SR` phase over long runs.
    phase: f64,
    /// One delay line per channel; power-of-two length, allocated in
    /// `init`/`reset` only.
    ring: [Vec<f32>; 2],
    mask: usize,
    /// Write position (index of the next free slot).
    write: usize,
}

impl DspState {
    #[allow(clippy::cast_possible_truncation)]
    fn new(sr: f32) -> Self {
        let sr = sr.max(1.0);
        let max_samples = MAX_DELAY_MS * 0.001 * f64::from(sr) + 8.0;
        let len = (max_samples.ceil() as usize).next_power_of_two();
        Self {
            sr_f: f64::from(sr),
            phase: 0.0,
            ring: [vec![0.0; len], vec![0.0; len]],
            mask: len - 1,
            write: 0,
        }
    }

    #[inline]
    fn advance_phase(&mut self, rate_hz: f32) {
        self.phase += f64::from(rate_hz) / self.sr_f;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
        }
    }
}

/// 4-point Catmull-Rom read of a ring buffer for a delay of `d` samples.
/// `write` is the index *after* the most recently written sample.
#[inline]
#[allow(clippy::cast_possible_truncation)]
fn read_cr(ring: &[f32], mask: isize, write: usize, d: f64) -> f64 {
    let c = d.ceil();
    let frac = c - d;
    let base = write as isize - c as isize - 1;
    let idx = |off: isize| -> usize { ((base + off) & mask) as usize };
    let y0 = f64::from(ring[idx(-1)]);
    let y1 = f64::from(ring[idx(0)]);
    let y2 = f64::from(ring[idx(1)]);
    let y3 = f64::from(ring[idx(2)]);
    let f = frac;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = -0.5 * f + f2 - 0.5 * f3;
    let w1 = 1.0 - 2.5 * f2 + 1.5 * f3;
    let w2 = 0.5 * f + 2.0 * f2 - 1.5 * f3;
    let w3 = -0.5 * f2 + 0.5 * f3;
    w0 * y0 + w1 * y1 + w2 * y2 + w3 * y3
}

/// Advance every smoother, the LFO phase and the delay lines by `n` silent
/// samples (zeros are written into the rings so no stale audio leaks out).
fn advance_idle(state: &mut DspState, params: &ChorusParams, n: usize) {
    for _ in 0..n {
        let _ = params.delay.raw_smoothed_next();
        let _ = params.depth.raw_smoothed_next();
        let _ = params.spread.raw_smoothed_next();
        let _ = params.mix.raw_smoothed_next();
        let rate = params.rate.raw_smoothed_next();
        state.advance_phase(rate);
        let w = state.write;
        state.ring[0][w] = 0.0;
        state.ring[1][w] = 0.0;
        state.write = (w + 1) & state.mask;
    }
}

impl PluginLogic for Chorus {
    type Params = ChorusParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Chorus.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-chorus",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-chorus";
        info.vst3_id = "com.bxtrxyxl.studio.khs-chorus";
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

    #[allow(clippy::cast_possible_truncation)]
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
            // Digital silence: LFO and smoothers keep free-running, the delay
            // lines are fed zeros so nothing stale survives the silence.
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
        let taps3 = params.taps.value() >= 1;

        for i in 0..n {
            let delay = params.delay.raw_smoothed_next();
            let rate = params.rate.raw_smoothed_next();
            let depth = params.depth.raw_smoothed_next();
            let spread = params.spread.raw_smoothed_next();
            let mix = params.mix.raw_smoothed_next();

            let m = f64::from(mix) * 0.01;
            let s = f64::from(spread) * 0.01;
            let base = f64::from(delay) * sr * 0.001;
            let amp = f64::from(depth) * 0.5 * sr * 0.001;
            let theta = TAU * state.phase;

            let xl = buffer.input(0)[i];
            let xr = if stereo { buffer.input(1)[i] } else { 0.0 };
            let w = state.write;
            state.ring[0][w] = xl;
            if stereo {
                state.ring[1][w] = xr;
            }
            let w_after = (w + 1) & state.mask;

            let (out_l, out_r);
            if taps3 {
                let g = 0.6 * m;
                let dry = 1.0 - m;
                let third = 2.0 * PI / 3.0;
                let ring_l = &state.ring[0];
                let ring_r = &state.ring[1];
                let da = 1.0 + amp * (1.0 + theta.sin());
                let db = 0.5 * base + 1.0 + amp * (1.0 + (theta + third).sin());
                let dc = base + 1.0 + amp * (1.0 + (theta - third).sin());
                let va_l = read_cr(ring_l, mask, w_after, da);
                let vb_l = read_cr(ring_l, mask, w_after, db);
                let vc_l = read_cr(ring_l, mask, w_after, dc);
                let wet_l = g * (va_l + vb_l + (1.0 - s) * vc_l);
                out_l = dry * f64::from(xl) + wet_l;
                if stereo {
                    let va_r = read_cr(ring_r, mask, w_after, da);
                    let vb_r = read_cr(ring_r, mask, w_after, db);
                    let vc_r = read_cr(ring_r, mask, w_after, dc);
                    let wet_r = g * (va_r + (1.0 - s) * vb_r + vc_r);
                    out_r = dry * f64::from(xr) + wet_r;
                } else {
                    out_r = 0.0;
                }
            } else {
                let dry = 1.0 - 0.5 * m;
                let g = 0.5 * m;
                let dl = base + 1.0 + amp * (1.0 + theta.sin());
                let wl = read_cr(&state.ring[0], mask, w_after, dl);
                out_l = dry * f64::from(xl) + g * wl;
                if stereo {
                    let dr = base + 1.0 + amp * (1.0 + (theta + PI * s).sin());
                    let wr = read_cr(&state.ring[1], mask, w_after, dr);
                    out_r = dry * f64::from(xr) + g * wr;
                } else {
                    out_r = 0.0;
                }
            }

            state.write = w_after;
            state.advance_phase(rate);

            buffer.output(0)[i] = if bypass {
                xl
            } else {
                flush_denormal(out_l as f32)
            };
            if stereo {
                buffer.output(1)[i] = if bypass {
                    xr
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
                    ui.on_taps_changed(move |i| p.set_plain(P::Taps.id(), f64::from(i)));
                    let p = ctx.params.clone();
                    ui.on_delay_changed(move |v| p.set_plain(P::Delay.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_depth_changed(move |v| p.set_plain(P::Depth.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_rate_changed(move |v| p.set_plain(P::Rate.id(), f64::from(v)));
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
                    let taps = g(P::Taps.id()).round().clamp(0.0, 1.0) as i32;
                    if ui.get_p_taps() != taps {
                        ui.set_p_taps(taps);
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
    unsafe { aura::clap::get_factory::<Chorus>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation)]
mod tests {
    use super::*;

    const PARAMS: &str =
        include_str!("../../../../tools/analyzer/references/khs-chorus/params.json");
    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/khs-chorus/static.json");
    const LFO: &str =
        include_str!("../../../../tools/analyzer/references/khs-chorus/lfo.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/khs-chorus/behavior.json");
    const SR: f64 = 48_000.0;
    const WIN: usize = 12;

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

    fn string(json: &str, key: &str) -> String {
        let rest = field_value(json, key);
        let rest = rest.strip_prefix('"').unwrap_or_else(|| panic!("string {key}"));
        let end = rest.find('"').unwrap_or_else(|| panic!("end of {key}"));
        rest[..end].to_string()
    }

    // --- render helpers ---------------------------------------------------------

    fn base_params() -> ChorusParams {
        let p = ChorusParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p
    }

    fn set_common(
        p: &ChorusParams,
        taps: i64,
        delay: f32,
        rate: f32,
        depth: f32,
        spread: f32,
        mix: f32,
    ) {
        p.set_plain(P::Taps.id(), taps as f64);
        p.set_plain(P::Delay.id(), f64::from(delay));
        p.set_plain(P::Rate.id(), f64::from(rate));
        p.set_plain(P::Depth.id(), f64::from(depth));
        p.set_plain(P::Spread.id(), f64::from(spread));
        p.set_plain(P::Mix.id(), f64::from(mix));
    }

    fn row_params(row: &str) -> ChorusParams {
        let p = base_params();
        set_common(
            &p,
            scalar(row, "taps").round() as i64 - 2,
            scalar(row, "delay") as f32,
            scalar(row, "rate") as f32,
            scalar(row, "depth") as f32,
            scalar(row, "spread") as f32,
            scalar(row, "mix") as f32,
        );
        p
    }

    fn render_mono_at(params: &ChorusParams, x: &[f32], sr: f64) -> Vec<f32> {
        params.snap_smoothers();
        let n = x.len();
        let in_buf = [x.to_vec()];
        let mut out_buf = [vec![0.0_f32; n]];
        let in_refs: [&[f32]; 1] = [in_buf[0].as_slice()];
        let mut out_refs: [&mut [f32]; 1] = [out_buf[0].as_mut_slice()];
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(sr, n);
        let mut state = Chorus::init(params, sr);
        Chorus::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Chorus::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn render_stereo_at(
        params: &ChorusParams,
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
        let mut state = Chorus::init(params, sr);
        Chorus::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Chorus::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    /// Process one block on a persistent state (stereo).
    fn run_stereo(
        state: &mut DspState,
        params: &ChorusParams,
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
        let _ = Chorus::process(state, params, &mut buffer, &mut ctx);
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
    /// row's parameters; the buffer is long enough to contain every echo window.
    fn render_row(row: &str) -> (Vec<f32>, Vec<f32>) {
        let t0 = scalar(row, "t0").round() as usize;
        let mut end = t0 + 1;
        for e in array_objects(array_inner(row, "echoes")) {
            end = end.max(scalar(e, "l_center").round() as usize + WIN);
            end = end.max(scalar(e, "r_center").round() as usize + WIN);
        }
        let mut n = end + 8;
        if n % 2 == 1 {
            n += 1;
        }
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let p = row_params(row);
        render_stereo_at(&p, &x, &x, SR)
    }

    /// Compare our render of a snapshot row with the reference windows.
    /// Returns the worst absolute difference.
    fn check_windows(row: &str, tol: f64) -> f64 {
        let tag = string(row, "tag");
        let (yl, yr) = render_row(row);
        let mut worst = 0.0_f64;
        for e in array_objects(array_inner(row, "echoes")) {
            let voice = string(e, "voice");
            let lc = scalar(e, "l_center").round() as usize;
            let rc = scalar(e, "r_center").round() as usize;
            for (name, y, center, key) in [("L", &yl, lc, "l"), ("R", &yr, rc, "r")] {
                let w_ref = f64_list(e, key);
                for (k, &v) in w_ref.iter().enumerate() {
                    let got = f64::from(y[center + k]);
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

    // --- tests ------------------------------------------------------------------

    #[test]
    fn defaults_match_reference() {
        let p = ChorusParams::default();
        let params = object_inner(PARAMS, "parameters");
        let delay = object_inner(params, "delay");
        let rate = object_inner(params, "rate");
        let depth = object_inner(params, "depth");
        let spread = object_inner(params, "spread");
        let mix = object_inner(params, "mix");
        let taps = object_inner(params, "taps");
        let got = |id| p.get_plain(id).unwrap_or(f64::NAN);
        assert!(!p.bypass.value());
        assert!((got(P::Delay.id()) - scalar(delay, "default_ms")).abs() < 1.0e-6);
        assert!((got(P::Rate.id()) - scalar(rate, "default_hz")).abs() < 1.0e-6);
        assert!((got(P::Depth.id()) - scalar(depth, "default_ms")).abs() < 1.0e-6);
        assert!((got(P::Spread.id()) - scalar(spread, "default")).abs() < 1.0e-6);
        assert!((got(P::Mix.id()) - scalar(mix, "default")).abs() < 1.0e-6);
        assert!((got(P::Taps.id()) - (scalar(taps, "default") - 2.0)).abs() < 1.0e-6);
    }

    #[test]
    fn static_rows_match_reference() {
        let rows = array_objects(array_inner(STATIC, "rows"));
        assert!(rows.len() >= 20);
        let mut worst = 0.0_f64;
        let mut worst_tag = String::new();
        for row in &rows {
            let tag = string(row, "tag");
            let delay = scalar(row, "delay");
            // A 100 ms base delay amplifies the reference's LFO timing wander
            // (NOTES.md): 2e-2 there, 2e-3 elsewhere.
            let tol = if delay >= 100.0 { 2.0e-2 } else { 2.0e-3 };
            let w = check_windows(row, tol);
            if w > worst {
                worst = w;
                worst_tag = tag;
            }
        }
        println!("static rows: worst {worst:.3e} at {worst_tag}");
    }

    #[test]
    fn static_max_delay_matches_reference() {
        let rows = array_objects(array_inner(STATIC, "extremes"));
        assert_eq!(rows.len(), 2);
        for row in rows {
            let tag = string(row, "tag");
            let (yl, yr) = render_row(row);
            for e in array_objects(array_inner(row, "echoes")) {
                let voice = string(e, "voice");
                for (name, y, center_key, ref_key) in
                    [("L", &yl, "l_center", "l"), ("R", &yr, "r_center", "r")]
                {
                    let w_ref = f64_list(e, ref_key);
                    let c = scalar(e, center_key).round() as usize;
                    let w_got: Vec<f64> =
                        (0..WIN).map(|k| f64::from(y[c + k])).collect();
                    let w_ref_abs: f64 = w_ref.iter().map(|v| v.abs()).sum();
                    let w_got_abs: f64 = w_got.iter().map(|v| v.abs()).sum();
                    // Silent side of a voice with zero gain: both must be silent.
                    if w_ref_abs < 1.0e-6 || w_got_abs < 1.0e-6 {
                        assert!(
                            w_ref_abs < 1.0e-6 && w_got_abs < 1.0e-6,
                            "{tag} {voice} {name}: silent side mismatch \
                             (ref {w_ref_abs:.3e}, got {w_got_abs:.3e})"
                        );
                        continue;
                    }
                    // The reference LFO wanders by up to ~2 samples at depth
                    // 100, so compare area and magnitude centroid instead of
                    // sample-by-sample values (NOTES.md).
                    let cen_ref: f64 = w_ref
                        .iter()
                        .enumerate()
                        .map(|(k, v)| k as f64 * v.abs())
                        .sum::<f64>()
                        / w_ref_abs;
                    let cen_got: f64 = w_got
                        .iter()
                        .enumerate()
                        .map(|(k, v)| k as f64 * v.abs())
                        .sum::<f64>()
                        / w_got_abs;
                    let area_ref: f64 = w_ref.iter().sum();
                    let area_got: f64 = w_got.iter().sum();
                    assert!(
                        (cen_got - cen_ref).abs() < 1.3,
                        "{tag} {voice} {name}: centroid ref {cen_ref:.3} got {cen_got:.3}"
                    );
                    assert!(
                        (area_got - area_ref).abs() < 0.03,
                        "{tag} {voice} {name}: area ref {area_ref:.4} got {area_got:.4}"
                    );
                }
            }
        }
    }

    #[test]
    fn lfo_cycles_match_reference() {
        let groups = [
            ("taps2_cycle", 2.0e-3),
            ("spread50_cycle", 2.5e-3),
            ("delay20_depth4", 7.0e-3),
            ("depth10", 1.0e-2),
            ("taps3_delay20_depth4", 1.3e-2),
            ("taps3_cycle", 4.5e-3),
        ];
        let mut worst = 0.0_f64;
        let mut rows_checked = 0;
        for (key, tol) in groups {
            let rows = array_objects(array_inner(LFO, key));
            assert!(rows.len() >= 8, "{key}: only {} rows", rows.len());
            for row in rows {
                rows_checked += 1;
                let tag = string(row, "tag");
                // At phase 67.5 deg the taps = 3 voices A and B land 7 samples
                // apart, so their 12-sample windows overlap: each window then
                // contains its neighbour echo and the reference's sub-0.1-sample
                // timing wander is amplified (NOTES.md).
                let tol = if tag == "t3_cycle_67.5" { 5.0e-2 } else { tol };
                worst = worst.max(check_windows(row, tol));
            }
        }
        assert!(rows_checked >= 64);
        println!("lfo cycles: worst {worst:.3e}");
    }

    #[test]
    fn behavior_matches_reference() {
        let t0 = 90_000usize;
        let n = 90_800usize;
        let mut x = vec![0.0_f32; n];
        x[t0] = 1.0;
        let z = vec![0.0_f32; n];
        let lp = || {
            let p = base_params();
            set_common(&p, 0, 4.0, 0.6, 4.0, 100.0, 100.0);
            p
        };

        // Bypass: exact passthrough (reference delta_err 0, max_non_delta 0).
        let bp = lp();
        bp.set_plain(P::Bypass.id(), 1.0);
        let (bl, br) = render_stereo_at(&bp, &x, &x, SR);
        let bypass = object_inner(BEHAVIOR, "bypass");
        let yl_ref = f64_list(bypass, "y_l");
        let yr_ref = f64_list(bypass, "y_r");
        for k in 0..8 {
            assert!((f64::from(bl[t0 + k]) - yl_ref[k]).abs() < 1.0e-7, "bypass L[{k}]");
            assert!((f64::from(br[t0 + k]) - yr_ref[k]).abs() < 1.0e-7, "bypass R[{k}]");
        }
        let non_delta = |y: &[f32]| -> f32 {
            y.iter()
                .enumerate()
                .filter(|&(i, _)| i != t0)
                .map(|(_, &v)| v.abs())
                .fold(0.0_f32, f32::max)
        };
        let nd = non_delta(&bl).max(non_delta(&br));
        assert!(nd < 1.0e-7, "bypass non-delta {nd}");

        // Digital silence: exact zeros.
        let p = lp();
        let zs = vec![0.0_f32; 8192];
        let (zl, zr) = render_stereo_at(&p, &zs, &zs, SR);
        assert!(zl.iter().chain(&zr).all(|&v| v == 0.0), "silence not zero");

        // Left impulse with silent right: right stays silent, left window
        // matches the snapshot at the t2_mix100 echo centre (same params/phase).
        let (sil_l, sil_r) = render_stereo_at(&p, &x, &z, SR);
        let stereo = object_inner(BEHAVIOR, "stereo");
        let li = object_inner(stereo, "left_impulse_right_silence");
        let lwin_ref = f64_list(li, "l_window");
        assert_eq!(scalar(li, "t0").round() as usize, t0);
        let static_rows = array_objects(array_inner(STATIC, "rows"));
        let mix100 = static_rows
            .iter()
            .find(|r| string(r, "tag") == "t2_mix100")
            .expect("t2_mix100 row");
        assert_eq!(scalar(mix100, "t0").round() as usize, t0);
        let echo0 = array_objects(array_inner(mix100, "echoes"));
        let lc = scalar(echo0[0], "l_center").round() as usize;
        for (k, &v) in lwin_ref.iter().enumerate() {
            let got = f64::from(sil_l[lc + k]);
            assert!(
                (got - v).abs() < 5.0e-4,
                "left impulse window[{k}] ref {v} got {got}"
            );
        }
        let rmax = sil_r.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
        assert!(rmax < 1.0e-7, "right channel leak {rmax}");

        // Left-only response equals the both-channels render on the left.
        let (both_l, _) = render_stereo_at(&p, &x, &x, SR);
        let left_only = max_abs_diff(&sil_l, &both_l);
        assert!(left_only < 1.0e-7, "left-only vs both {left_only}");

        // Spread 0: L == R.
        let p0 = base_params();
        set_common(&p0, 0, 4.0, 0.6, 4.0, 0.0, 100.0);
        let (s0l, s0r) = render_stereo_at(&p0, &x, &x, SR);
        let lr = max_abs_diff(&s0l, &s0r);
        assert!(lr < 1.0e-7, "spread 0 L/R diff {lr}");

        // Mono input equals the stereo left channel; dry sample at t0 = 0.5.
        let ym = render_mono_at(&p, &x, SR);
        let mono_ref = object_inner(stereo, "mono");
        assert!((f64::from(ym[t0]) - scalar(mono_ref, "t0_val")).abs() < 1.0e-6);
        let mono_diff = max_abs_diff(&ym, &both_l);
        assert!(mono_diff < 1.0e-7, "mono vs stereo L {mono_diff}");
        let (_, both_r) = render_stereo_at(&p, &x, &x, SR);
        let mono_r = max_abs_diff(&ym, &both_r);
        assert!(
            (f64::from(mono_r) - scalar(mono_ref, "max_diff_to_default_r")).abs() < 5.0e-3,
            "mono vs stereo R {mono_r} ref {}",
            scalar(mono_ref, "max_diff_to_default_r")
        );

        // Linearity, taps = 2 (spread 0): dry = 0.5 * amp, echo and peak scale
        // exactly with the input amplitude (no saturation inside).
        let p_lin = base_params();
        set_common(&p_lin, 0, 4.0, 0.6, 4.0, 0.0, 100.0);
        for row in array_objects(array_inner(BEHAVIOR, "linearity_taps2")) {
            let amp = scalar(row, "amp") as f32;
            let dry_ref = scalar(row, "dry");
            let echo_ref = f64_list(row, "echo");
            let mut xs = vec![0.0_f32; n];
            xs[t0] = amp;
            let (yl, _) = render_stereo_at(&p_lin, &xs, &xs, SR);
            assert!(
                (f64::from(yl[t0]) - dry_ref).abs() < 1.0e-5,
                "linear taps2 amp {amp}: dry ref {dry_ref} got {}",
                yl[t0]
            );
            for (k, &v) in echo_ref.iter().enumerate() {
                let got = f64::from(yl[lc + k]);
                assert!(
                    (got - v).abs() < 1.0e-3,
                    "linear taps2 amp {amp} echo[{k}] ref {v} got {got}"
                );
            }
            let peak = (lc..lc + WIN)
                .map(|k| f64::from(yl[k]).abs())
                .fold(0.0_f64, f64::max);
            let per_amp = peak / f64::from(amp);
            assert!(
                (per_amp - scalar(row, "peak_per_amp")).abs() < 2.0e-3,
                "linear taps2 amp {amp}: peak/amp ref {} got {per_amp}",
                scalar(row, "peak_per_amp")
            );
        }

        // Linearity, taps = 3: head is silent (mix 100, shortest echo ~200
        // samples) and the peak scales with amplitude (peak/amp constant).
        let p3 = base_params();
        set_common(&p3, 1, 4.0, 0.6, 4.0, 100.0, 100.0);
        let mut per_amp_prev: Option<f64> = None;
        for row in array_objects(array_inner(BEHAVIOR, "linearity_taps3")) {
            let amp = scalar(row, "amp") as f32;
            let peak_ref = scalar(row, "peak");
            let head_ref = f64_list(row, "head");
            let mut xs = vec![0.0_f32; n];
            xs[t0] = amp;
            let (yl, _) = render_stereo_at(&p3, &xs, &xs, SR);
            for (k, &v) in head_ref.iter().enumerate() {
                let got = f64::from(yl[t0 + k]);
                assert!(
                    (got - v).abs() < 1.0e-5,
                    "taps3 head amp {amp} [{k}] ref {v} got {got}"
                );
            }
            let peak = yl[t0..].iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
            assert!(
                (f64::from(peak) - peak_ref).abs() < 2.0e-3 * f64::from(amp),
                "taps3 peak amp {amp} ref {peak_ref} got {peak}"
            );
            let per_amp = f64::from(peak) / f64::from(amp);
            if let Some(prev) = per_amp_prev {
                assert!(
                    (per_amp - prev).abs() < 1.0e-4,
                    "taps3 peak not linear: {prev} vs {per_amp}"
                );
            }
            per_amp_prev = Some(per_amp);
        }
    }

    #[test]
    fn silence_auto_bypass_matches_full_render() {
        // Same impulse rendered (a) in one buffer and (b) in chunks whose
        // leading all-zero blocks take the auto-bypass path; the LFO phase and
        // delay lines must advance identically.
        let static_rows = array_objects(array_inner(STATIC, "rows"));
        let row = static_rows
            .iter()
            .find(|r| string(r, "tag") == "t2_mix100")
            .expect("t2_mix100 row");
        let t0 = scalar(row, "t0").round() as usize;
        let p = row_params(row);
        let (full_l, full_r) = render_row(row);

        p.snap_smoothers();
        let mut st = Chorus::init(&p, SR);
        Chorus::reset(&mut st, &p, &AudioConfig::new(SR, 64));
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
        set_common(&dry_p, 0, 4.0, 0.6, 4.0, 100.0, 0.0);
        dry_p.snap_smoothers();
        let y_dry = {
            // Render with snapped smoothers and no further change.
            let mut st = Chorus::init(&dry_p, SR);
            Chorus::reset(&mut st, &dry_p, &AudioConfig::new(SR, n));
            let (l, _) = run_stereo(&mut st, &dry_p, &x, &x);
            l
        };
        let wet_p = base_params();
        set_common(&wet_p, 0, 4.0, 0.6, 4.0, 100.0, 100.0);
        wet_p.snap_smoothers();
        let y_wet = {
            let mut st = Chorus::init(&wet_p, SR);
            Chorus::reset(&mut st, &wet_p, &AudioConfig::new(SR, n));
            let (l, _) = run_stereo(&mut st, &wet_p, &x, &x);
            l
        };

        let p = base_params();
        set_common(&p, 0, 4.0, 0.6, 4.0, 100.0, 0.0);
        p.snap_smoothers();
        p.set_plain(P::Mix.id(), 100.0);
        let mut st = Chorus::init(&p, SR);
        Chorus::reset(&mut st, &p, &AudioConfig::new(SR, n));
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
        set_common(&p, 1, 4.0, 0.6, 4.0, 100.0, 100.0);
        let (sl, sr) = render_stereo_at(&p, &x, &x, SR);
        let split = 1234;
        p.snap_smoothers();
        let mut st = Chorus::init(&p, SR);
        Chorus::reset(&mut st, &p, &AudioConfig::new(SR, split));
        let (mut bl, mut br) = run_stereo(&mut st, &p, &x[..split], &x[..split]);
        let (l2, r2) = run_stereo(&mut st, &p, &x[split..], &x[split..]);
        bl.extend(l2);
        br.extend(r2);
        assert!(max_abs_diff(&sl, &bl) < 1.0e-6, "L block split mismatch {}", max_abs_diff(&sl, &bl));
        assert!(max_abs_diff(&sr, &br) < 1.0e-6, "R block split mismatch {}", max_abs_diff(&sr, &br));
    }
}
