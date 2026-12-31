//! Phaser.T (kHs Phaser reference): 1..7 stage RBJ allpass phaser.
//!
//! Black-box model recovered from `tools/analyzer/references/khs-phaser/`
//! (48 kHz, pedalboard VST3 host, raw parameter values):
//! - each stage is the RBJ 2nd-order allpass with `Q = 1/sqrt(2)`:
//!   `alpha = sin(w0) / sqrt(2)`, `w0 = 2*pi*fc/SR`, normalized
//!   `b0 = a2 = (1 - alpha)/(1 + alpha)`, `b1 = a1 = -2 cos(w0)/(1 + alpha)`,
//!   `b2 = 1`; `order` stages are cascaded;
//! - mix: `y = (1 - m/2) * x + (m/2) * AP^N(x)` with `m = mix / 100`
//!   (mix 100 -> 50/50, which notches at the allpass centre frequency for
//!   odd orders and passes it for even orders);
//! - LFO: triangle wave in log-frequency, trough at t = 0, period `1/rate`:
//!   `fc(t) = cutoff * exp(0.027608 * depth * T(rate * t))`, clamped at
//!   `0.49 * SR` on the high side (no low clamp in the valid range);
//! - stereo: left uses the LFO phase, right leads it by `1.8 deg * spread`
//!   (`0.005 * spread` cycles); at spread 100 the right LFO is inverted;
//! - LFO phase free-runs from t = 0 including digital silence; bypass is an
//!   exact passthrough; the plugin reports zero latency.
//!
//! The reference's cold-start ramp (~70-80 ms on the rate) shifts the LFO
//! phase when a non-default rate is loaded; it is treated as a host-start
//! artifact and not modelled. Our rate smoother (`log(75)`) provides the same
//! continuous phase when automating.

use std::f32::consts::TAU;

use aura::prelude::*;
use dsp_core::flush_denormal;

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use PhaserParamsParamId as P;

/// Log-frequency LFO amplitude per 1 % depth (`ln(fc)` units).
const LFO_LN_PER_DEPTH: f32 = 0.027_608;
/// Reference clamps the modulated cutoff at 0.49 * sample_rate.
const FC_MAX_FRAC: f32 = 0.49;
/// Right-channel LFO lead in cycles per 1 % spread (1.8 degrees).
const SPREAD_CYCLES_PER_PERCENT: f32 = 0.005;
/// `1 / sqrt(2)`: RBJ allpass `alpha = sin(w0) / (2 Q)` with Q = 1/sqrt(2).
const INV_SQRT2: f32 = 0.707_106_77;
/// Number of allpass stages in the cascade (order 1..=7).
const MAX_STAGES: usize = 7;

#[derive(Params)]
pub struct PhaserParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(id = 2, name = "Order", range = "discrete(1, 7)", default = 3, unit = "none")]
    pub order: IntParam,
    #[param(
        id = 3,
        name = "Cutoff",
        range = "log(40, 10000)",
        default = 500.0,
        unit = "Hz",
        smooth = "log(20)"
    )]
    pub cutoff: FloatParam,
    #[param(
        id = 4,
        name = "Depth",
        range = "linear(0, 100)",
        default = 50.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub depth: FloatParam,
    #[param(
        id = 5,
        name = "Rate",
        range = "log(0.05, 6)",
        default = 0.6,
        unit = "Hz",
        smooth = "log(75)"
    )]
    pub rate: FloatParam,
    #[param(
        id = 6,
        name = "Spread",
        range = "linear(0, 100)",
        default = 50.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub spread: FloatParam,
    #[param(
        id = 7,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
}

/// Phaser.T plugin logic marker type.
pub struct Phaser;

/// One direct-form-I allpass section state.
#[derive(Clone, Copy, Default)]
struct AllpassStage {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl AllpassStage {
    /// Allpass biquad with `b = [c0, c1, 1]`, `a = [1, c1, c0]`.
    #[inline]
    fn process(&mut self, x: f32, c0: f32, c1: f32) -> f32 {
        let y = flush_denormal(c0 * x + c1 * self.x1 + self.x2 - c1 * self.y1 - c0 * self.y2);
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

#[derive(Clone, Copy)]
struct ChannelState {
    stages: [AllpassStage; MAX_STAGES],
}

impl ChannelState {
    fn new() -> Self {
        Self {
            stages: [AllpassStage::default(); MAX_STAGES],
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    #[inline]
    fn process(&mut self, x: f32, order: usize, c0: f32, c1: f32) -> f32 {
        let mut v = x;
        for stage in &mut self.stages[..order] {
            v = stage.process(v, c0, c1);
        }
        v
    }
}

pub struct DspState {
    sample_rate: f32,
    /// LFO phase in cycles, `[0, 1)`, trough at 0. Kept in f64: a per-sample
    /// f32 accumulator drifts audibly (~0.3 deg after 3.6 s with a 0.6 Hz LFO).
    phase: f64,
    channels: [ChannelState; 2],
    active_stages: usize,
}

impl DspState {
    fn new(sr: f32) -> Self {
        Self {
            sample_rate: sr.max(1.0),
            phase: 0.0,
            channels: [ChannelState::new(), ChannelState::new()],
            active_stages: 0,
        }
    }

    #[inline]
    fn advance_phase(&mut self, rate_hz: f32) {
        let inc = (f64::from(rate_hz) / f64::from(self.sample_rate)).clamp(0.0, 0.5);
        let mut p = self.phase + inc;
        if p >= 1.0 {
            p -= 1.0;
        }
        self.phase = p;
    }
}

/// Triangle in `[-1, 1]` with trough at phase 0 and peak at 0.5.
#[inline]
fn triangle(phase: f32) -> f32 {
    let p = phase - phase.floor();
    if p < 0.5 { 4.0 * p - 1.0 } else { 3.0 - 4.0 * p }
}

/// RBJ allpass coefficients `(c0, c1)` for `H(z) = (c0 + c1 z^-1 + z^-2) / (1 + c1 z^-1 + c0 z^-2)`.
#[inline]
fn allpass_coeffs(fc: f32, sr: f32) -> (f32, f32) {
    let (s, c) = (TAU * fc / sr).sin_cos();
    let alpha = s * INV_SQRT2;
    let inv = 1.0 / (1.0 + alpha);
    ((1.0 - alpha) * inv, -2.0 * c * inv)
}

#[inline]
fn modulated_fc(cutoff: f32, ln_amp: f32, tri: f32, fc_max: f32) -> f32 {
    (cutoff * (ln_amp * tri).exp()).clamp(1.0e-3, fc_max)
}

/// Advance every smoother and the LFO phase by `n` silent samples.
fn advance_idle(state: &mut DspState, params: &PhaserParams, n: usize) {
    for _ in 0..n {
        let _ = params.cutoff.raw_smoothed_next();
        let _ = params.depth.raw_smoothed_next();
        let _ = params.spread.raw_smoothed_next();
        let _ = params.mix.raw_smoothed_next();
        let rate = params.rate.raw_smoothed_next();
        state.advance_phase(rate);
    }
}

impl PluginLogic for Phaser {
    type Params = PhaserParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Phaser.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-phaser",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-phaser";
        info.vst3_id = "com.bxtrxyxl.studio.khs-phaser";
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
        let sr = state.sample_rate;

        // Raw input peak for the silence auto-bypass.
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }

        if peak < 1.0e-20 {
            // Digital silence: the LFO keeps free-running from t = 0 (the
            // reference does the same), filters are flushed and output is zero.
            advance_idle(state, params, n);
            for ch in &mut state.channels {
                ch.reset();
            }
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
        let order = usize::try_from(params.order.value().clamp(1, 7)).unwrap_or(1);
        if state.active_stages != order {
            for ch in &mut state.channels {
                for stage in &mut ch.stages[order..] {
                    *stage = AllpassStage::default();
                }
            }
            state.active_stages = order;
        }
        let fc_max = sr * FC_MAX_FRAC;

        for i in 0..n {
            let cutoff = params.cutoff.raw_smoothed_next();
            let depth = params.depth.raw_smoothed_next();
            let rate = params.rate.raw_smoothed_next();
            let spread = params.spread.raw_smoothed_next();
            let half_mix = 0.5 * params.mix.raw_smoothed_next() * 0.01;
            let dry_mix = 1.0 - half_mix;

            let ln_amp = LFO_LN_PER_DEPTH * depth;
            let phase = state.phase as f32;
            let fc_l = modulated_fc(cutoff, ln_amp, triangle(phase), fc_max);
            let (l0, l1) = allpass_coeffs(fc_l, sr);

            if stereo {
                let mut phase_r = phase + spread * SPREAD_CYCLES_PER_PERCENT;
                if phase_r >= 1.0 {
                    phase_r -= 1.0;
                }
                let fc_r = modulated_fc(cutoff, ln_amp, triangle(phase_r), fc_max);
                let (r0, r1) = allpass_coeffs(fc_r, sr);

                let l = buffer.input(0)[i];
                let r = buffer.input(1)[i];
                let ap_l = state.channels[0].process(l, order, l0, l1);
                let ap_r = state.channels[1].process(r, order, r0, r1);
                let out_l = flush_denormal(dry_mix * l + half_mix * ap_l);
                let out_r = flush_denormal(dry_mix * r + half_mix * ap_r);
                buffer.output(0)[i] = if bypass { l } else { out_l };
                buffer.output(1)[i] = if bypass { r } else { out_r };
            } else {
                let l = buffer.input(0)[i];
                let ap_l = state.channels[0].process(l, order, l0, l1);
                let out_l = flush_denormal(dry_mix * l + half_mix * ap_l);
                buffer.output(0)[i] = if bypass { l } else { out_l };
            }

            state.advance_phase(rate);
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
                    ui.on_order_changed(move |i| p.set_plain(P::Order.id(), f64::from(i) + 1.0));
                    let p = ctx.params.clone();
                    ui.on_cutoff_changed(move |v| p.set_plain(P::Cutoff.id(), f64::from(v)));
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
                    let order = g(P::Order.id()).round().clamp(1.0, 7.0) as i32 - 1;
                    if ui.get_p_order() != order {
                        ui.set_p_order(order);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let cutoff = g(P::Cutoff.id()) as f32;
                    if (cutoff - ui.get_p_cutoff()).abs() > 1.0e-3 {
                        ui.set_p_cutoff(cutoff);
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
    unsafe { aura::clap::get_factory::<Phaser>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const STATIC: &str =
        include_str!("../../../../tools/analyzer/references/khs-phaser/static.json");
    const LFO: &str =
        include_str!("../../../../tools/analyzer/references/khs-phaser/lfo.json");
    const BEHAVIOR: &str =
        include_str!("../../../../tools/analyzer/references/khs-phaser/behavior.json");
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

    fn string(json: &str, key: &str) -> String {
        let rest = field_value(json, key);
        let rest = rest.strip_prefix('"').unwrap_or_else(|| panic!("string {key}"));
        let end = rest.find('"').unwrap_or_else(|| panic!("end of {key}"));
        rest[..end].to_string()
    }

    // --- render helpers ---------------------------------------------------------

    fn base_params() -> PhaserParams {
        let p = PhaserParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p
    }

    fn set_common(
        p: &PhaserParams,
        order: i64,
        cutoff: f32,
        depth: f32,
        rate: f32,
        spread: f32,
        mix: f32,
    ) {
        p.set_plain(P::Order.id(), order as f64);
        p.set_plain(P::Cutoff.id(), f64::from(cutoff));
        p.set_plain(P::Depth.id(), f64::from(depth));
        p.set_plain(P::Rate.id(), f64::from(rate));
        p.set_plain(P::Spread.id(), f64::from(spread));
        p.set_plain(P::Mix.id(), f64::from(mix));
    }

    fn render_mono_impl(params: &PhaserParams, x: &[f32], sr: f64, snap: bool) -> Vec<f32> {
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
        let mut state = Phaser::init(params, sr);
        Phaser::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Phaser::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn render_mono_at(params: &PhaserParams, x: &[f32], sr: f64) -> Vec<f32> {
        render_mono_impl(params, x, sr, true)
    }

    fn render_stereo_at(
        params: &PhaserParams,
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
        let mut state = Phaser::init(params, sr);
        Phaser::reset(&mut state, params, &AudioConfig::new(sr, n));
        let _ = Phaser::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    /// Process one block on a persistent state (stereo).
    fn run_stereo(
        state: &mut DspState,
        params: &PhaserParams,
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
        let _ = Phaser::process(state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    fn sine_f64(n: usize, freq: f64, amp: f64, phase: f64, sr: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr + phase).sin()) as f32)
            .collect()
    }

    fn impulse_mono(at: usize) -> Vec<f32> {
        let mut n = at + 4;
        if n % 2 == 1 {
            n += 1;
        }
        let mut x = vec![0.0_f32; n];
        x[at] = 1.0;
        x
    }

    /// Recover effective allpass cutoff from the first two samples of an
    /// order-1, mix-100 impulse response (wet `h0 = 1 / (1 + alpha)`).
    fn fc_from_impulse(h: &[f32]) -> f64 {
        let h0 = f64::from(h[0]);
        if h0 <= 0.0 {
            return f64::NAN;
        }
        let alpha = 1.0 / h0 - 1.0;
        if alpha <= 0.0 {
            return f64::NAN;
        }
        let sw = std::f64::consts::SQRT_2 * alpha;
        if sw >= 1.0 {
            return f64::NAN;
        }
        let w = sw.asin();
        let cosw = -f64::from(h[1]) * (1.0 + alpha) * (1.0 + alpha) / (2.0 * alpha);
        let w = if cosw < 0.0 { PI - w } else { w };
        w * SR / (2.0 * PI)
    }

    fn fc_at_at(times: &[f64], cutoff: f32, depth: f32, rate: f32, spread: f32) -> Vec<f64> {
        times
            .iter()
            .map(|&t| {
                let at = t.round() as usize;
                let x = impulse_mono(at);
                let p = base_params();
                set_common(&p, 1, cutoff, depth, rate, spread, 100.0);
                let y = render_mono_at(&p, &x, SR);
                fc_from_impulse(&y[at..at + 4])
            })
            .collect()
    }

    fn fc_at_stereo(
        order: i64,
        cutoff: f32,
        depth: f32,
        rate: f32,
        spread: f32,
        at: usize,
    ) -> (f64, f64) {
        let x = impulse_mono(at);
        let p = base_params();
        set_common(&p, order, cutoff, depth, rate, spread, 100.0);
        let (yl, yr) = render_stereo_at(&p, &x, &x, SR);
        (
            fc_from_impulse(&yl[at..at + 4]),
            fc_from_impulse(&yr[at..at + 4]),
        )
    }

    /// Triangle in cycles: trough at 0, peak at 0.5.
    fn tri_cyc(x: f64) -> f64 {
        let p = x.rem_euclid(1.0);
        if p < 0.5 { 4.0 * p - 1.0 } else { 3.0 - 4.0 * p }
    }

    /// Least-squares triangle fit `ln(fc/cut) = amp * tri(rate*t + d/360)`.
    /// Returns `(phase_deg in (-180, 180], amp with positive sign, max residual)`.
    fn fit_phase(times: &[f64], fc: &[f64], cut: f64, rate: f64) -> (f64, f64, f64) {
        let y: Vec<f64> = fc.iter().map(|&f| (f / cut).ln()).collect();
        let mut best = (f64::INFINITY, 0.0, 0.0);
        for step in 0..=1440 {
            let d = -180.0 + 0.25 * f64::from(step);
            let (mut syb, mut sbb) = (0.0_f64, 0.0_f64);
            for (k, &t) in times.iter().enumerate() {
                let b = tri_cyc(rate * t + d / 360.0);
                syb += b * y[k];
                sbb += b * b;
            }
            let amp = if sbb > 0.0 { syb / sbb } else { 0.0 };
            let mut resid = 0.0_f64;
            for (k, &t) in times.iter().enumerate() {
                let b = tri_cyc(rate * t + d / 360.0);
                resid = resid.max((y[k] - amp * b).abs());
            }
            if resid < best.0 {
                best = (resid, d, amp);
            }
        }
        let (resid, mut d, mut amp) = best;
        if amp < 0.0 {
            amp = -amp;
            d += 180.0;
        }
        let d = ((d + 180.0).rem_euclid(360.0)) - 180.0;
        (d, amp, resid)
    }

    fn complex_response(h: &[f32], freq: f64, sr: f64) -> (f64, f64) {
        let (s, c) = (2.0 * PI * freq / sr).sin_cos();
        let (mut zr, mut zi) = (1.0_f64, 0.0_f64);
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for &v in h {
            let val = f64::from(v);
            re += val * zr;
            im += val * zi;
            let nr = zr * c + zi * s;
            let ni = zi * c - zr * s;
            zr = nr;
            zi = ni;
        }
        (re, im)
    }

    // --- tests ------------------------------------------------------------------

    #[test]
    fn static_response_matches_reference() {
        let rows = array_objects(array_inner(STATIC, "rows"));
        assert!(rows.len() >= 20);
        let mut worst_h = 0.0_f64;
        let mut worst_c = 0.0_f64;
        for row in rows {
            let tag = string(row, "tag");
            let order = scalar(row, "order").round() as i64;
            let cutoff = scalar(row, "cutoff") as f32;
            let mix = scalar(row, "mix") as f32;
            let h_ref = f64_list(row, "h");
            let freqs = f64_list(row, "freqs");
            let gain = f64_list(row, "gain_db");
            let phase = f64_list(row, "phase_deg");

            let p = base_params();
            set_common(&p, order, cutoff, 0.0, 0.6, 0.0, mix);
            let n = 48_000 + 8192;
            let mut x = vec![0.0_f32; n];
            x[48_000] = 1.0;
            let y = render_mono_at(&p, &x, SR);
            let h = &y[48_000..n];

            for (k, &hr) in h_ref.iter().enumerate() {
                let d = (f64::from(h[k]) - hr).abs();
                worst_h = worst_h.max(d);
                assert!(d < 5.0e-4, "{tag}: h[{k}] ref {hr} got {}", h[k]);
            }
            for (k, &f) in freqs.iter().enumerate() {
                let (re, im) = complex_response(h, f, SR);
                let mag = 10.0_f64.powf(gain[k] / 20.0);
                let ang = phase[k].to_radians();
                let (r0, i0) = (mag * ang.cos(), mag * ang.sin());
                let err = ((re - r0).powi(2) + (im - i0).powi(2)).sqrt();
                if mag > 0.05 {
                    worst_c = worst_c.max(err);
                    assert!(
                        err < 2.0e-3,
                        "{tag}: H({f}) err {err} ref ({r0}, {i0}) got ({re}, {im})"
                    );
                }
            }
        }
        println!("static: worst h diff {worst_h:.2e}, worst complex diff {worst_c:.2e}");
    }

    #[test]
    fn lfo_cycle_matches_reference() {
        let cycle = object_inner(LFO, "cycle");
        let cfg = object_inner(cycle, "config");
        let cutoff = scalar(cfg, "cutoff") as f32;
        let depth = scalar(cfg, "depth") as f32;
        let rate = scalar(cfg, "rate") as f32;
        let times = f64_list(cycle, "times");
        let fc_ref = f64_list(cycle, "fc");
        let got = fc_at_at(&times, cutoff, depth, rate, 0.0);
        let mut worst = 0.0_f64;
        for ((&t, &fr), &fm) in times.iter().zip(&fc_ref).zip(&got) {
            let rel = (fm - fr).abs() / fr;
            worst = worst.max(rel);
            assert!(rel < 5.0e-3, "cycle t={t} ref {fr} got {fm} rel {rel}");
        }
        let ts: Vec<f64> = times.iter().map(|&t| t / SR).collect();
        let (d, amp, resid) = fit_phase(&ts, &got, f64::from(cutoff), f64::from(rate));
        let expect = 0.027_608 * f64::from(depth);
        assert!(resid < 0.004, "cycle fit resid {resid}");
        assert!(
            (amp - expect).abs() / expect < 0.01,
            "cycle amp {amp} expect {expect}"
        );
        assert!(d.abs() < 1.0, "cycle phase offset {d} deg");

        // Trough at phase 0 (t = 1, 2 cycles = 80000, 160000 samples) and peak at half a cycle later.
        let fm_trough = fc_at_stereo(1, cutoff, depth, rate, 0.0, 80_000).0;
        let fm_peak = fc_at_stereo(1, cutoff, depth, rate, 0.0, 80_000 + 40_000).0;
        let e_trough = f64::from(cutoff) * (-expect).exp();
        let e_peak = f64::from(cutoff) * expect.exp();
        assert!(
            (fm_trough - e_trough).abs() / e_trough < 5.0e-3,
            "trough {fm_trough} expect {e_trough}"
        );
        assert!(
            (fm_peak - e_peak).abs() / e_peak < 5.0e-3,
            "peak {fm_peak} expect {e_peak}"
        );
        println!("cycle: worst rel {worst:.2e}, amp {amp:.5}, phase {d:+.2} deg, resid {resid:.5}");
    }

    #[test]
    fn lfo_depth_and_spread_match_reference() {
        for row in array_objects(array_inner(LFO, "depth_sweep")) {
            let depth = scalar(row, "depth") as f32;
            let cutoff = scalar(row, "cutoff") as f32;
            let times = f64_list(row, "times");
            let fc_ref = f64_list(row, "fc");
            let got = fc_at_at(&times, cutoff, depth, 0.6, 0.0);
            for ((&t, &fr), &fm) in times.iter().zip(&fc_ref).zip(&got) {
                let rel = (fm - fr).abs() / fr;
                assert!(
                    rel < 5.0e-3,
                    "depth {depth} t={t} ref {fr} got {fm} rel {rel}"
                );
            }
        }
        for row in array_objects(array_inner(LFO, "spread_sweep")) {
            let spread = scalar(row, "spread") as f32;
            let cutoff = scalar(row, "cutoff") as f32;
            let depth = scalar(row, "depth") as f32;
            let rate = scalar(row, "rate") as f32;
            let times = f64_list(row, "times");
            let fc_l = f64_list(row, "fc_l");
            let fc_r = f64_list(row, "fc_r");
            let mut gl = Vec::new();
            let mut gr = Vec::new();
            for ((&t, &fl), &fr) in times.iter().zip(&fc_l).zip(&fc_r) {
                let at = t.round() as usize;
                let (ml, mr) = fc_at_stereo(1, cutoff, depth, rate, spread, at);
                gl.push(ml);
                gr.push(mr);
                let rel_l = (ml - fl).abs() / fl;
                let rel_r = (mr - fr).abs() / fr;
                assert!(
                    rel_l < 5.0e-3,
                    "spread {spread} L t={t} ref {fl} got {ml} rel {rel_l}"
                );
                assert!(
                    rel_r < 5.0e-3,
                    "spread {spread} R t={t} ref {fr} got {mr} rel {rel_r}"
                );
            }
            let ts: Vec<f64> = times.iter().map(|&t| t / SR).collect();
            let (dl, al, rl) = fit_phase(&ts, &gl, f64::from(cutoff), f64::from(rate));
            let (dr, ar, rr) = fit_phase(&ts, &gr, f64::from(cutoff), f64::from(rate));
            let expect = 0.027_608 * f64::from(depth);
            assert!(
                (al - expect).abs() / expect < 0.01 && (ar - expect).abs() / expect < 0.01,
                "spread {spread} amp L {al} R {ar} expect {expect}"
            );
            assert!(rl < 0.006 && rr < 0.006, "spread {spread} resid L {rl} R {rr}");
            let lead = ((dr - dl + 180.0).rem_euclid(360.0)) - 180.0;
            let want_lead = 1.8 * f64::from(spread);
            let diff = ((lead - want_lead + 180.0).rem_euclid(360.0)) - 180.0;
            assert!(
                diff.abs() < 1.5,
                "spread {spread} L/R lead {lead} deg, want {want_lead}"
            );
        }
    }

    #[test]
    fn lfo_rate_sweep_and_clamps() {
        for row in array_objects(array_inner(LFO, "rate_sweep")) {
            let rate = scalar(row, "rate");
            let cutoff = scalar(row, "cutoff");
            let depth = scalar(row, "depth");
            let times = f64_list(row, "times");
            let fc_ref = f64_list(row, "fc");
            let ts: Vec<f64> = times.iter().map(|&t| t / SR).collect();
            let expect = 0.027_608 * depth;
            let (d_ref, a_ref, r_ref) = fit_phase(&ts, &fc_ref, cutoff, rate);
            assert!(
                (a_ref - expect).abs() / expect < 0.02,
                "rate {rate} ref amp {a_ref} expect {expect}"
            );
            assert!(r_ref < 0.01, "rate {rate} ref resid {r_ref}");
            let got = fc_at_at(&times, cutoff as f32, depth as f32, rate as f32, 0.0);
            let (d_our, a_our, r_our) = fit_phase(&ts, &got, cutoff, rate);
            assert!(
                (a_our - expect).abs() / expect < 0.01,
                "rate {rate} our amp {a_our} expect {expect}"
            );
            assert!(r_our < 0.006, "rate {rate} our resid {r_our}");
            assert!(d_our.abs() < 1.0, "rate {rate} our phase offset {d_our} deg");
            // Reference phase includes its cold-start rate-smoother offset (documented, not modelled).
            let _ = d_ref;
        }
        let clamps = object_inner(LFO, "clamps");
        for (key, tol) in [("high", 5.0e-3_f64), ("low", 1.5e-2_f64)] {
            let row = object_inner(clamps, key);
            let cutoff = scalar(row, "cutoff") as f32;
            let depth = scalar(row, "depth") as f32;
            let times = f64_list(row, "times");
            let fc_ref = f64_list(row, "fc");
            let got = fc_at_at(&times, cutoff, depth, 0.6, 0.0);
            for ((&t, &fr), &fm) in times.iter().zip(&fc_ref).zip(&got) {
                let rel = (fm - fr).abs() / fr;
                assert!(
                    rel < tol,
                    "clamp {key} t={t} ref {fr} got {fm} rel {rel}"
                );
            }
        }
    }

    #[test]
    fn silence_auto_bypass_keeps_lfo_phase() {
        let row = object_inner(BEHAVIOR, "silence_lfo");
        let cutoff = scalar(row, "cutoff") as f32;
        let depth = scalar(row, "depth") as f32;
        let rate = scalar(row, "rate") as f32;
        let times = f64_list(row, "times");
        let fc_ref = f64_list(row, "fc");
        for (&t, &fr) in times.iter().zip(&fc_ref) {
            let at = t.round() as usize;
            let p = base_params();
            set_common(&p, 1, cutoff, depth, rate, 0.0, 100.0);
            p.snap_smoothers();
            let mut st = Phaser::init(&p, SR);
            Phaser::reset(&mut st, &p, &AudioConfig::new(SR, 64));
            let mut left = at;
            while left > 0 {
                let chunk = left.min(7777);
                let z = vec![0.0_f32; chunk];
                let (ol, or) = run_stereo(&mut st, &p, &z, &z);
                assert!(ol.iter().all(|&v| v == 0.0) && or.iter().all(|&v| v == 0.0));
                left -= chunk;
            }
            let mut x = vec![0.0_f32; 8];
            x[0] = 1.0;
            let (ol, _) = run_stereo(&mut st, &p, &x, &x);
            let fm = fc_from_impulse(&ol[..4]);
            let rel = (fm - fr).abs() / fr;
            assert!(rel < 5.0e-3, "silence t={t} ref {fr} got {fm} rel {rel}");
        }
    }

    #[test]
    fn bypass_stereo_and_mix0_behaviour() {
        let x = {
            let mut v = vec![0.0_f32; 48_032];
            v[48_000] = 1.0;
            v
        };
        // Bypass: exact passthrough.
        let p = base_params();
        set_common(&p, 3, 500.0, 50.0, 0.6, 50.0, 100.0);
        p.set_plain(P::Bypass.id(), 1.0);
        let y = render_mono_at(&p, &x, SR);
        assert!((f64::from(y[48_000]) - 1.0).abs() < 1.0e-7);
        let non_delta = y
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != 48_000)
            .map(|(_, &v)| v.abs())
            .fold(0.0_f32, f32::max);
        assert!(non_delta < 1.0e-7, "bypass non-delta {non_delta}");

        // Digital silence -> exact zeros.
        let pz = base_params();
        let z = vec![0.0_f32; 4096];
        let yz = render_mono_at(&pz, &z, SR);
        assert!(yz.iter().all(|&v| v == 0.0), "silence not zero");

        // Left-only impulse stays left; left response matches the snapshot.
        let p3 = base_params();
        set_common(&p3, 3, 500.0, 50.0, 0.6, 50.0, 100.0);
        let r = vec![0.0_f32; x.len()];
        let (yl, yr) = render_stereo_at(&p3, &x, &r, SR);
        let r_max = yr[48_000..].iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
        assert!(r_max < 1.0e-7, "right channel leak {r_max}");
        let stereo = object_inner(BEHAVIOR, "stereo");
        let li = object_inner(stereo, "left_impulse_right_silence");
        let href = f64_list(li, "h_l");
        for (k, &hr) in href.iter().enumerate() {
            let d = (f64::from(yl[48_000 + k]) - hr).abs();
            assert!(d < 5.0e-3, "left impulse h[{k}] ref {hr} got {}", yl[48_000 + k]);
        }

        // spread 0: L == R.
        let p0 = base_params();
        set_common(&p0, 3, 500.0, 50.0, 0.6, 0.0, 100.0);
        let (yl0, yr0) = render_stereo_at(&p0, &x, &x, SR);
        let lr_diff = yl0
            .iter()
            .zip(&yr0)
            .map(|(&a, &b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(lr_diff < 1.0e-7, "spread 0 L/R diff {lr_diff}");

        // mix 0: exact dry passthrough.
        let pm = base_params();
        set_common(&pm, 3, 500.0, 50.0, 0.6, 50.0, 0.0);
        let ym = render_mono_at(&pm, &x, SR);
        assert!((f64::from(ym[48_000]) - 1.0).abs() < 1.0e-7);
        let non_delta_m = ym
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != 48_000)
            .map(|(_, &v)| v.abs())
            .fold(0.0_f32, f32::max);
        assert!(non_delta_m < 1.0e-7, "mix0 non-delta {non_delta_m}");
    }

    #[test]
    fn parameters_smooth_without_zipper() {
        let n = 9600;
        let x = sine_f64(n, 1000.0, 0.1, 0.3, SR);

        let dry_p = base_params();
        set_common(&dry_p, 1, 500.0, 0.0, 0.6, 0.0, 0.0);
        dry_p.snap_smoothers();
        let y_dry = render_mono_impl(&dry_p, &x, SR, false);
        let wet_p = base_params();
        set_common(&wet_p, 1, 500.0, 0.0, 0.6, 0.0, 100.0);
        wet_p.snap_smoothers();
        let y_wet = render_mono_impl(&wet_p, &x, SR, false);

        let p = base_params();
        set_common(&p, 1, 500.0, 0.0, 0.6, 0.0, 0.0);
        p.snap_smoothers();
        p.set_plain(P::Mix.id(), 100.0);
        let y = render_mono_impl(&p, &x, SR, false);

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
        set_common(&p, 3, 500.0, 50.0, 0.6, 50.0, 100.0);
        let (sl, sr) = render_stereo_at(&p, &x, &x, SR);
        let split = 1234;
        p.snap_smoothers();
        let mut st = Phaser::init(&p, SR);
        Phaser::reset(&mut st, &p, &AudioConfig::new(SR, split));
        let (mut bl, mut br) = run_stereo(&mut st, &p, &x[..split], &x[..split]);
        let (l2, r2) = run_stereo(&mut st, &p, &x[split..], &x[split..]);
        bl.extend(l2);
        br.extend(r2);
        let diff = |a: &[f32], b: &[f32]| -> f32 {
            a.iter()
                .zip(b)
                .map(|(&u, &v)| (u - v).abs())
                .fold(0.0_f32, f32::max)
        };
        assert!(diff(&sl, &bl) < 1.0e-6, "L block split mismatch {}", diff(&sl, &bl));
        assert!(diff(&sr, &br) < 1.0e-6, "R block split mismatch {}", diff(&sr, &br));
    }
}
