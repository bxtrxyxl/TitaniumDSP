//! MicroShift.T — stereo micro pitch-shift / delay widener.
//!
//! The Soundtoys MicroShift plug-in is not installed in this environment, so
//! there is no black-box snapshot for it. The model follows the published
//! control set and description (Soundtoys MicroShift manual, controls page:
//! <https://www.soundtoys.com/wp-content/uploads/MicroShift-Manual.pdf>):
//! - **Style I / II / III**: three classic micro pitch-shift recipes ("H3000
//!   preset 231", "H3000 preset 519", "AMS DMX 15-80"); each style has its own
//!   detune amounts, delay times, delay variation, saturation and de-glitch
//!   window. The constants below are model values (not measured).
//! - **Detune** 0..200 %: scales the micro pitch-shift amounts (50 % halves,
//!   200 % doubles).
//! - **Delay** 0..200 %: scales the delay times and the delay variation
//!   (50 % halves, 200 % doubles).
//! - **Mix** 0..100 %: dry vs processed blend; 100 % is fully wet.
//! - **Focus** 20 Hz..10 kHz: 2-band Linkwitz-Riley crossover. Only the high
//!   band gets the pitch/delay effect, the low band passes through dry.
//!
//! Signal flow per channel:
//! ```text
//! x -> [LR2 crossover @ Focus] -> low --------------------------+
//!                                high -> [pitched delay] -> [sat] -> [wet HP] -> + -> wet
//! x  -> [latency comp] ---------------------------------------- (dry)
//! out = (1 - mix) * dry + mix * (low_comp + wet_high)
//! ```
//!
//! - Pitched delay: one read tap over a ring buffer with a saw delay
//!   `d = d0 + D * u`, `u` advancing by `(1 - 2^(cents/1200)) / D` per sample
//!   (the pitch shift comes from the delay slope). A second tap half a period
//!   away is crossfaded with a `sin^(2g) / cos^(2g)` window so the wrap is
//!   click-free; Style III uses a harder window.
//! - Saturation: `tanh(drive * x) / drive` at 4x oversampling
//!   (`dsp_core::Oversampler`), always in the path so the latency is constant;
//!   Style II has `drive = 0` (identity), Styles I and III add analog-style
//!   saturation (III harder).
//! - Wet high band: one-pole high-pass per style ("different frequency
//!   response"), unity gain at high frequencies.
//! - Latency: the oversampler delay is reported (`LATENCY_OS`) and the dry/low
//!   paths are delayed by the same amount so dry and wet stay aligned.
//! - Bypass copies the input bit-exactly, advances the smoothers and leaves
//!   the filter/delay state untouched.
//! - Silence auto-bypass: after a signal followed by silence the full DSP runs
//!   for `ring_size + 0.35 s` (delay line and crossover decay), then the block
//!   loop skips the DSP, advances the smoothers in bulk and outputs exact zeros.
//!
//! Channel handling: stereo buffers process L through the left recipe and R
//! through the right recipe; a mono buffer uses the left recipe only.

use aura::prelude::*;
use dsp_core::{Oversampler, flush_denormal};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use MicroShiftParamsParamId as P;

const PI: f64 = std::f64::consts::PI;
const SQRT_2: f64 = std::f64::consts::SQRT_2;

/// Oversampler group delay in samples at the host rate, rounded to the
/// nearest sample (measured ~9.75 in a unit test; declared latency = 10).
const LATENCY_OS: u32 = 10;

/// Maximum delay allocated in the ring: 40 ms covers the widest style
/// (`(d0 + range) * 200 %` = 34 ms in Style III).
const MAX_DELAY_MS: f64 = 40.0;

/// Style recipe (model constants, see NOTES.md).
#[derive(Clone, Copy)]
struct StyleCfg {
    cents_l: f64,
    cents_r: f64,
    d0_l_ms: f64,
    d0_r_ms: f64,
    range_l_ms: f64,
    range_r_ms: f64,
    /// Saturation drive; 0 = identity (always through the oversampler).
    drive: f64,
    /// De-glitch window exponent: 2 = Hann (`sin^2 / cos^2`), 3, 6 harder.
    win_exp: u8,
    /// Wet high-band one-pole high-pass frequency.
    hp_hz: f64,
}

const STYLES: [StyleCfg; 3] = [
    // Style I: subtle H3000-style micro shift, soft saturation.
    StyleCfg {
        cents_l: 7.0,
        cents_r: -7.0,
        d0_l_ms: 9.0,
        d0_r_ms: 13.5,
        range_l_ms: 4.0,
        range_r_ms: 4.0,
        drive: 0.08,
        win_exp: 2,
        hp_hz: 25.0,
    },
    // Style II: brighter, wider delay variation, no saturation.
    StyleCfg {
        cents_l: 11.0,
        cents_r: -11.0,
        d0_l_ms: 6.0,
        d0_r_ms: 10.0,
        range_l_ms: 6.0,
        range_r_ms: 6.0,
        drive: 0.0,
        win_exp: 3,
        hp_hz: 60.0,
    },
    // Style III: widest delay variation, harder saturation and de-glitch.
    StyleCfg {
        cents_l: 16.0,
        cents_r: -13.0,
        d0_l_ms: 4.0,
        d0_r_ms: 8.0,
        range_l_ms: 9.0,
        range_r_ms: 9.0,
        drive: 0.25,
        win_exp: 6,
        hp_hz: 35.0,
    },
];

/// MicroShift style selector.
#[derive(Debug, ParamEnum)]
pub enum ShiftStyle {
    #[name = "Style I"]
    StyleI,
    #[name = "Style II"]
    StyleII,
    #[name = "Style III"]
    StyleIII,
}

fn style_index(s: ShiftStyle) -> usize {
    match s {
        ShiftStyle::StyleI => 0,
        ShiftStyle::StyleII => 1,
        ShiftStyle::StyleIII => 2,
    }
}

#[derive(Params)]
pub struct MicroShiftParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(id = 2, name = "Style", default = 0)]
    pub style: EnumParam<ShiftStyle>,
    #[param(
        id = 3,
        name = "Detune",
        range = "linear(0, 200)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub detune: FloatParam,
    #[param(
        id = 4,
        name = "Delay",
        range = "linear(0, 200)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub delay: FloatParam,
    #[param(
        id = 5,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
    #[param(
        id = 6,
        name = "Focus",
        range = "log(20, 10000)",
        default = 20.0,
        unit = "Hz",
        smooth = "log(20)"
    )]
    pub focus: FloatParam,
}

/// MicroShift.T plugin logic marker type.
pub struct MicroShift;

/// Per-channel DSP state: delay ring, pitch saw phase, LR2 SVF crossover,
/// wet high-pass, oversampled saturation and latency compensation rings.
struct ChannelState {
    ring: Vec<f64>,
    write: usize,
    u: f64,
    ic1: f64,
    ic2: f64,
    fc_cached: f64,
    a1: f64,
    a2: f64,
    a3: f64,
    hp_x1: f64,
    hp_y1: f64,
    os: Oversampler,
    comp_x: Vec<f64>,
    comp_low: Vec<f64>,
    comp_w: usize,
}

pub struct DspState {
    sr: f64,
    #[allow(dead_code)]
    ring_size: usize,
    ring_mask: usize,
    tail: usize,
    tail_len: usize,
    ch: [ChannelState; 2],
}

/// 4-point Catmull-Rom interpolation of the delay ring at fractional delay
/// `delay` samples behind the current write index.
#[inline]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn read_tap(ring: &[f64], mask: usize, write: usize, delay: f64) -> f64 {
    let pos = write as f64 - delay;
    let fl = pos.floor();
    let i = fl as isize;
    let f = pos - fl;
    let at = |k: isize| ring[(k as usize) & mask];
    let p0 = at(i - 1);
    let p1 = at(i);
    let p2 = at(i + 1);
    let p3 = at(i + 2);
    0.5 * (2.0 * p1
        + (-p0 + p2) * f
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * f * f
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * f * f * f)
}

impl ChannelState {
    fn new(ring_size: usize, comp_len: usize, u: f64) -> Self {
        Self {
            ring: vec![0.0; ring_size],
            write: 0,
            u,
            ic1: 0.0,
            ic2: 0.0,
            fc_cached: 0.0,
            a1: 0.0,
            a2: 0.0,
            a3: 0.0,
            hp_x1: 0.0,
            hp_y1: 0.0,
            os: Oversampler::new(4),
            comp_x: vec![0.0; comp_len],
            comp_low: vec![0.0; comp_len],
            comp_w: 0,
        }
    }
}

impl DspState {
    fn new(sr: f64) -> Self {
        let sr = sr.max(1.0);
        let need = (sr * MAX_DELAY_MS / 1000.0).ceil() as usize + 8;
        let ring_size = need.next_power_of_two();
        let comp_len = (LATENCY_OS as usize + 1).next_power_of_two().max(2);
        let tail_len = ring_size + (0.35 * sr).ceil() as usize;
        Self {
            sr,
            ring_size,
            ring_mask: ring_size - 1,
            tail: 0,
            tail_len,
            ch: [
                ChannelState::new(ring_size, comp_len, 0.0),
                ChannelState::new(ring_size, comp_len, 0.5),
            ],
        }
    }

    /// Drop the working state after the silence tail has fully decayed.
    fn clear_state(&mut self) {
        for (i, c) in self.ch.iter_mut().enumerate() {
            c.ring.fill(0.0);
            c.write = 0;
            c.ic1 = 0.0;
            c.ic2 = 0.0;
            c.hp_x1 = 0.0;
            c.hp_y1 = 0.0;
            c.os.reset();
            c.comp_x.fill(0.0);
            c.comp_low.fill(0.0);
            c.comp_w = 0;
            c.u = if i == 0 { 0.0 } else { 0.5 };
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_channel(
        &mut self,
        style: &StyleCfg,
        ch: usize,
        x: f64,
        detune_pct: f64,
        delay_pct: f64,
        mix: f64,
        focus: f64,
    ) -> f64 {
        let sr = self.sr;
        let mask = self.ring_mask;
        let c = &mut self.ch[ch];

        // 1. LR2 crossover (TPT state-variable filter, k = sqrt(2)).
        let fc = focus.clamp(10.0, 0.45 * sr);
        if (fc - c.fc_cached).abs() > 1.0e-9 {
            let g = (PI * fc / sr).tan();
            let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
            c.a1 = a1;
            c.a2 = g * a1;
            c.a3 = g * c.a2;
            c.fc_cached = fc;
        }
        let v3 = x - c.ic2;
        let v1 = c.a1 * c.ic1 + c.a2 * v3;
        let v2 = c.ic2 + c.a2 * c.ic1 + c.a3 * v3;
        c.ic1 = 2.0 * v1 - c.ic1;
        c.ic2 = 2.0 * v2 - c.ic2;
        let low = v2;
        let high = x - SQRT_2 * v1 - v2;

        // 2. Pitch-shifted read of the high band.
        let sc = (delay_pct * 0.01).clamp(0.0, 2.0);
        let (d0_ms, range_ms, cents) = if ch == 0 {
            (style.d0_l_ms, style.range_l_ms, style.cents_l)
        } else {
            (style.d0_r_ms, style.range_r_ms, style.cents_r)
        };
        let d0s = d0_ms * sc * sr / 1000.0;
        let ds = range_ms * sc * sr / 1000.0;
        let cents_eff = cents * detune_pct * 0.01;
        let ratio = (cents_eff / 1200.0).exp2();
        // Delay slope in samples per sample: d grows -> pitch goes down.
        let slope = 1.0 - ratio;
        if ds >= 2.0 {
            c.u += slope / ds;
            if c.u >= 1.0 {
                c.u -= 1.0;
            } else if c.u < 0.0 {
                c.u += 1.0;
            }
        }
        c.ring[c.write] = high;

        let ua = c.u;
        let mut ub = ua + 0.5;
        if ub >= 1.0 {
            ub -= 1.0;
        }
        let ta = read_tap(&c.ring, mask, c.write, d0s + ds * ua);
        let tb = read_tap(&c.ring, mask, c.write, d0s + ds * ub);
        let (sa, ca) = (PI * ua).sin_cos();
        let (wa, wb) = match style.win_exp {
            2 => (sa * sa, ca * ca),
            3 => (sa * sa * sa.abs(), ca * ca * ca.abs()),
            _ => {
                let s2 = sa * sa;
                let c2 = ca * ca;
                (s2 * s2 * s2, c2 * c2 * c2)
            }
        };
        let den = wa + wb;
        let (wa, wb) = if den > 1.0e-12 {
            (wa / den, wb / den)
        } else {
            (0.0, 1.0)
        };
        let pitched = wa * ta + wb * tb;
        c.write = (c.write + 1) & mask;

        // 3. Oversampled saturation (identity when drive is zero, same latency).
        let d = style.drive as f32;
        let sat = if d > 0.0 {
            f64::from(
                c.os
                    .process_sample(pitched as f32, move |v| (d * v).tanh() / d),
            )
        } else {
            f64::from(c.os.process_sample(pitched as f32, |v| v))
        };

        // 4. Style high-pass on the wet high band.
        let hp_c = 1.0 / (1.0 + 2.0 * PI * style.hp_hz / sr);
        let hp = hp_c * (c.hp_y1 + sat - c.hp_x1);
        c.hp_x1 = sat;
        c.hp_y1 = hp;

        // 5. Latency compensation for the dry and low paths.
        let cmask = c.comp_x.len() - 1;
        c.comp_x[c.comp_w] = x;
        c.comp_low[c.comp_w] = low;
        let rd = (c.comp_w + c.comp_x.len() - LATENCY_OS as usize) & cmask;
        let x_d = c.comp_x[rd];
        let low_d = c.comp_low[rd];
        c.comp_w = (c.comp_w + 1) & cmask;

        // 6. Mix: low band stays dry, high band carries the effect.
        let wet = low_d + hp;
        (1.0 - mix) * x_d + mix * wet
    }

    fn step_sample(
        &mut self,
        params: &MicroShiftParams,
        xl: f64,
        xr: f64,
        stereo: bool,
    ) -> [f64; 2] {
        // AURA smoothed values are plain units: % for Detune/Delay/Mix, Hz for Focus.
        let detune = f64::from(params.detune.raw_smoothed_next());
        let delay = f64::from(params.delay.raw_smoothed_next());
        let mix = f64::from(params.mix.raw_smoothed_next()) * 0.01;
        let focus = f64::from(params.focus.raw_smoothed_next());
        let style = STYLES[style_index(params.style.value())];
        let yl = self.step_channel(&style, 0, xl, detune, delay, mix, focus);
        let yr = if stereo {
            self.step_channel(&style, 1, xr, detune, delay, mix, focus)
        } else {
            0.0
        };
        [yl, yr]
    }
}

impl PluginLogic for MicroShift {
    type Params = MicroShiftParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "MicroShift.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-microshift",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-microshift";
        info.vst3_id = "com.bxtrxyxl.studio.khs-microshift";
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
        LATENCY_OS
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
            // Bit-exact passthrough; smoothers keep time, DSP state is untouched.
            let _ = params.detune.raw_smoothed_next_after(n);
            let _ = params.delay.raw_smoothed_next_after(n);
            let _ = params.mix.raw_smoothed_next_after(n);
            let _ = params.focus.raw_smoothed_next_after(n);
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

        if silent && state.tail == 0 {
            // Fully silent and the delay/high-pass tail has decayed: skip the DSP.
            let _ = params.detune.raw_smoothed_next_after(n);
            let _ = params.delay.raw_smoothed_next_after(n);
            let _ = params.mix.raw_smoothed_next_after(n);
            let _ = params.focus.raw_smoothed_next_after(n);
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
            return ProcessStatus::Continue;
        }

        if !silent {
            state.tail = state.tail_len;
        }
        // When the block is silent only the remaining tail samples run the full
        // DSP; the rest of the block is exact zeros with the smoothers advanced.
        let pre = if silent { n.min(state.tail) } else { n };

        for i in 0..pre {
            let (xl, xr) = if stereo {
                (
                    f64::from(buffer.input(0)[i]),
                    f64::from(buffer.input(1)[i]),
                )
            } else {
                (f64::from(buffer.input(0)[i]), 0.0)
            };
            let y = state.step_sample(params, xl, xr, stereo);
            buffer.output(0)[i] = flush_denormal(y[0] as f32);
            if stereo {
                buffer.output(1)[i] = flush_denormal(y[1] as f32);
            }
        }

        if pre < n {
            let rem = n - pre;
            let _ = params.detune.raw_smoothed_next_after(rem);
            let _ = params.delay.raw_smoothed_next_after(rem);
            let _ = params.mix.raw_smoothed_next_after(rem);
            let _ = params.focus.raw_smoothed_next_after(rem);
            buffer.output(0)[pre..n].fill(0.0);
            if stereo {
                buffer.output(1)[pre..n].fill(0.0);
            }
        }

        state.tail = state.tail.saturating_sub(pre);
        if silent && state.tail == 0 {
            state.clear_state();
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
                    ui.on_detune_changed(move |v| p.set_plain(P::Detune.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_delay_changed(move |v| p.set_plain(P::Delay.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_focus_changed(move |v| p.set_plain(P::Focus.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_style_changed(move |v| p.set_plain(P::Style.id(), f64::from(v)));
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
                    let style = g(P::Style.id()).round().clamp(0.0, 2.0) as i32;
                    if ui.get_p_style() != style {
                        ui.set_p_style(style);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let detune = g(P::Detune.id()) as f32;
                    if (detune - ui.get_p_detune()).abs() > 1.0e-3 {
                        ui.set_p_detune(detune);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let delay = g(P::Delay.id()) as f32;
                    if (delay - ui.get_p_delay()).abs() > 1.0e-3 {
                        ui.set_p_delay(delay);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let mix = g(P::Mix.id()) as f32;
                    if (mix - ui.get_p_mix()).abs() > 1.0e-3 {
                        ui.set_p_mix(mix);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let focus = g(P::Focus.id()) as f32;
                    if (focus - ui.get_p_focus()).abs() > 1.0e-3 {
                        ui.set_p_focus(focus);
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
    unsafe { aura::clap::get_factory::<MicroShift>(c"clap.plugin-factory".as_ptr()) }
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

    const SR: f64 = 48_000.0;

    // --- test helpers -----------------------------------------------------------

    fn base_params() -> MicroShiftParams {
        let p = MicroShiftParams::default();
        p.set_plain(P::Bypass.id(), 0.0);
        p.set_plain(P::Style.id(), 0.0);
        p.set_plain(P::Detune.id(), 100.0);
        p.set_plain(P::Delay.id(), 100.0);
        p.set_plain(P::Mix.id(), 100.0);
        p.set_plain(P::Focus.id(), 20.0);
        p
    }

    fn params(style: f64, detune: f64, delay: f64, mix: f64, focus: f64) -> MicroShiftParams {
        let p = base_params();
        p.set_plain(P::Style.id(), style);
        p.set_plain(P::Detune.id(), detune);
        p.set_plain(P::Delay.id(), delay);
        p.set_plain(P::Mix.id(), mix);
        p.set_plain(P::Focus.id(), focus);
        p
    }

    fn render_blocks_mono(params: &MicroShiftParams, x: &[f32], block: usize, sr: f64) -> Vec<f32> {
        let mut st = MicroShift::init(params, sr);
        let mut out = vec![0.0_f32; x.len()];
        let mut pos = 0usize;
        while pos < x.len() {
            let blk = block.min(x.len() - pos);
            let mut y = vec![0.0_f32; blk];
            let mut ctx = ProcessContext::new(sr, blk);
            let inp: [&[f32]; 1] = [&x[pos..pos + blk]];
            let mut outp: [&mut [f32]; 1] = [y.as_mut_slice()];
            let mut buffer = AudioBuffer::from_slices_checked(&inp, &mut outp, blk);
            let _ = MicroShift::process(&mut st, params, &mut buffer, &mut ctx);
            out[pos..pos + blk].copy_from_slice(&y);
            pos += blk;
        }
        out
    }

    fn render_mono(params: &MicroShiftParams, x: &[f32]) -> Vec<f32> {
        params.snap_smoothers();
        render_blocks_mono(params, x, 4096, SR)
    }

    fn render_blocks_stereo(
        params: &MicroShiftParams,
        xl: &[f32],
        xr: &[f32],
        block: usize,
        sr: f64,
    ) -> (Vec<f32>, Vec<f32>) {
        let mut st = MicroShift::init(params, sr);
        let n = xl.len();
        let mut out_l = vec![0.0_f32; n];
        let mut out_r = vec![0.0_f32; n];
        let mut pos = 0usize;
        while pos < n {
            let blk = block.min(n - pos);
            let mut yl = vec![0.0_f32; blk];
            let mut yr = vec![0.0_f32; blk];
            let mut ctx = ProcessContext::new(sr, blk);
            let inp: [&[f32]; 2] = [&xl[pos..pos + blk], &xr[pos..pos + blk]];
            let mut outp: [&mut [f32]; 2] = [yl.as_mut_slice(), yr.as_mut_slice()];
            let mut buffer = AudioBuffer::from_slices_checked(&inp, &mut outp, blk);
            let _ = MicroShift::process(&mut st, params, &mut buffer, &mut ctx);
            out_l[pos..pos + blk].copy_from_slice(&yl);
            out_r[pos..pos + blk].copy_from_slice(&yr);
            pos += blk;
        }
        (out_l, out_r)
    }

    fn render_stereo(
        params: &MicroShiftParams,
        xl: &[f32],
        xr: &[f32],
    ) -> (Vec<f32>, Vec<f32>) {
        params.snap_smoothers();
        render_blocks_stereo(params, xl, xr, 4096, SR)
    }

    /// Full-DSP reference render: every sample goes through `step_sample`
    /// (no silence fast path, no bypass). Smoothers start snapped.
    fn render_full_mono(params: &MicroShiftParams, x: &[f32]) -> Vec<f32> {
        params.snap_smoothers();
        let mut st = MicroShift::init(params, SR);
        let mut out = vec![0.0_f32; x.len()];
        for (i, &v) in x.iter().enumerate() {
            let y = st.step_sample(params, f64::from(v), 0.0, false);
            out[i] = flush_denormal(y[0] as f32);
        }
        out
    }

    fn sine(n: usize, freq: f64, amp: f64, sr: f64) -> Vec<f32> {
        (0..n)
            .map(|i| (amp * (2.0 * PI * freq * i as f64 / sr).sin()) as f32)
            .collect()
    }

    fn noise(n: usize, amp: f64, seed: u64) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let u = ((s >> 11) as f64) / ((1u64 << 53) as f64); // 0..1
                ((u * 2.0 - 1.0) * amp) as f32
            })
            .collect()
    }

    fn rms(v: &[f32]) -> f64 {
        (v.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / v.len().max(1) as f64).sqrt()
    }

    fn max_abs_diff(a: &[f32], b: &[f32]) -> f32 {
        a.iter()
            .zip(b)
            .map(|(&x, &y)| (x - y).abs())
            .fold(0.0_f32, f32::max)
    }

    fn correlation(a: &[f32], b: &[f32]) -> f64 {
        let mut ab = 0.0;
        let mut aa = 0.0;
        let mut bb = 0.0;
        for (&x, &y) in a.iter().zip(b) {
            let (x, y) = (f64::from(x), f64::from(y));
            ab += x * y;
            aa += x * x;
            bb += y * y;
        }
        ab / (aa * bb).sqrt().max(1.0e-30)
    }

    /// Mean frequency from interpolated rising zero crossings in `[start, start+len)`.
    fn mean_freq_zero_crossings(x: &[f32], start: usize, len: usize, sr: f64) -> f64 {
        let mut first: Option<f64> = None;
        let mut last = 0.0_f64;
        let mut count = 0usize;
        let mut prev = f64::from(x[start]);
        for i in 1..len {
            let cur = f64::from(x[start + i]);
            if prev <= 0.0 && cur > 0.0 {
                let frac = -prev / (cur - prev);
                let t = (i - 1) as f64 + frac;
                if let Some(f0) = first
                    && t > f0
                {
                    count += 1;
                    last = t;
                }
                if first.is_none() {
                    first = Some(t);
                }
            }
            prev = cur;
        }
        let f0 = first.expect("no zero crossings");
        count as f64 * sr / (last - f0)
    }

    /// Hann-windowed DFT amplitude at `freq` (2 |X| / sum(w)).
    fn amp_at(x: &[f32], start: usize, len: usize, freq: f64, sr: f64) -> f64 {
        let mut re = 0.0;
        let mut im = 0.0;
        let mut wsum = 0.0;
        let n = len as f64;
        for i in 0..len {
            let w = 0.5 - 0.5 * (2.0 * PI * i as f64 / n).cos();
            let v = f64::from(x[start + i]) * w;
            let ang = 2.0 * PI * freq * i as f64 / sr;
            let (s, c) = ang.sin_cos();
            re += v * c;
            im -= v * s;
            wsum += w;
        }
        2.0 * (re * re + im * im).sqrt() / wsum
    }

    fn argmax_abs(x: &[f32]) -> usize {
        let mut best = 0usize;
        let mut bv = 0.0_f32;
        for (i, &v) in x.iter().enumerate() {
            if v.abs() > bv {
                bv = v.abs();
                best = i;
            }
        }
        best
    }

    // --- metadata / latency -----------------------------------------------------

    #[test]
    fn oversampler_latency_matches_reported() {
        let mut os = Oversampler::new(4);
        let n = 64;
        let mut y = vec![0.0_f32; n];
        for (i, out) in y.iter_mut().enumerate() {
            let x = if i == 8 { 1.0_f32 } else { 0.0 };
            *out = os.process_sample(x, |v| v);
        }
        let mut num = 0.0;
        let mut den = 0.0;
        for (i, &v) in y.iter().enumerate() {
            let e = f64::from(v) * f64::from(v);
            num += i as f64 * e;
            den += e;
        }
        let centroid = num / den - 8.0;
        assert!(
            (centroid - f64::from(LATENCY_OS)).abs() <= 0.51,
            "oversampler group delay {centroid} vs LATENCY_OS {LATENCY_OS}"
        );
    }

    fn run_into(
        st: &mut DspState,
        params: &MicroShiftParams,
        x: &[f32],
        out: &mut [f32],
        block: usize,
    ) {
        let mut pos = 0usize;
        while pos < x.len() {
            let blk = block.min(x.len() - pos);
            let mut y = vec![0.0_f32; blk];
            let mut ctx = ProcessContext::new(SR, blk);
            {
                let inp: [&[f32]; 1] = [&x[pos..pos + blk]];
                let mut outp: [&mut [f32]; 1] = [y.as_mut_slice()];
                let mut buf = AudioBuffer::from_slices_checked(&inp, &mut outp, blk);
                let _ = MicroShift::process(st, params, &mut buf, &mut ctx);
            }
            out[pos..pos + blk].copy_from_slice(&y);
            pos += blk;
        }
    }

    #[test]
    fn metadata_defaults_and_layout() {
        let info = MicroShift::info();
        assert_eq!(info.name, "MicroShift.T");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-microshift");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-microshift");
        let p = MicroShiftParams::default();
        assert!(!p.bypass.value());
        assert_eq!(style_index(p.style.value()), 0);
        assert_eq!(p.detune.value(), 100.0);
        assert_eq!(p.delay.value(), 100.0);
        assert_eq!(p.mix.value(), 100.0);
        assert_eq!(p.focus.value(), 20.0);
        let st = MicroShift::init(&p, SR);
        assert_eq!(MicroShift::latency(&st), LATENCY_OS);
        // Ring covers the widest style at 200 % delay on every channel.
        let widest_ms = 2.0 * (STYLES[2].d0_r_ms + STYLES[2].range_r_ms);
        let need = (widest_ms * SR / 1000.0).ceil() as usize + 4;
        assert!(st.ring_size >= need, "ring {} < {}", st.ring_size, need);
        // 96 kHz: the ring scales with the sample rate.
        let st96 = MicroShift::init(&p, 96_000.0);
        let need96 = (widest_ms * 96_000.0 / 1000.0).ceil() as usize + 4;
        assert!(st96.ring_size >= need96);
    }

    // --- bypass / mix / latency -------------------------------------------------

    #[test]
    fn bypass_is_bit_exact_and_keeps_state() {
        let n = 4000usize;
        let xl = noise(n, 0.5, 7);
        let xr = noise(n, 0.5, 99);
        let p = params(2.0, 150.0, 130.0, 80.0, 800.0);
        p.set_plain(P::Bypass.id(), 1.0);
        p.snap_smoothers();
        let (yl, yr) = render_blocks_stereo(&p, &xl, &xr, 512, SR);
        assert_eq!(max_abs_diff(&yl, &xl), 0.0);
        assert_eq!(max_abs_diff(&yr, &xr), 0.0);
        // Mono bypass.
        let ym = render_blocks_mono(&p, &xl, 333, SR);
        assert_eq!(max_abs_diff(&ym, &xl), 0.0);

        // The bypass block must not disturb the DSP state: inserting a bypass
        // block between two active blocks gives the same result as skipping it
        // when parameters are constant.
        let pa = params(1.0, 100.0, 100.0, 100.0, 20.0);
        pa.snap_smoothers();
        let pb = params(1.0, 100.0, 100.0, 100.0, 20.0);
        pb.set_plain(P::Bypass.id(), 1.0);
        pb.snap_smoothers();
        let x1 = noise(1500, 0.4, 1);
        let x2 = noise(1200, 0.4, 2);

        let mut s_ref = MicroShift::init(&pa, SR);
        let mut o1 = vec![0.0_f32; x1.len()];
        let mut o_ref = vec![0.0_f32; x2.len()];
        run_into(&mut s_ref, &pa, &x1, &mut o1, 256);
        run_into(&mut s_ref, &pa, &x2, &mut o_ref, 256);

        let mut s_byp = MicroShift::init(&pa, SR);
        let mut o1b = vec![0.0_f32; x1.len()];
        run_into(&mut s_byp, &pa, &x1, &mut o1b, 256);
        let mut yb = vec![0.0_f32; 777];
        run_into(&mut s_byp, &pb, &x1[..777], &mut yb, 256);
        assert_eq!(max_abs_diff(&yb, &x1[..777]), 0.0);
        let mut o_byp = vec![0.0_f32; x2.len()];
        run_into(&mut s_byp, &pa, &x2, &mut o_byp, 256);
        assert_eq!(max_abs_diff(&o_ref, &o_byp), 0.0);
    }

    #[test]
    fn mix_zero_is_exactly_latency_compensated_dry() {
        let n = 5000usize;
        let x = noise(n, 0.6, 3);
        let p = params(2.0, 180.0, 160.0, 0.0, 700.0);
        let y = render_mono(&p, &x);
        let l = LATENCY_OS as usize;
        for (i, &v) in y[..l].iter().enumerate() {
            assert_eq!(v, 0.0, "lead-in sample {i}");
        }
        for i in l..n {
            assert!((y[i] - x[i - l]).abs() < 1.0e-7, "dry sample {i}");
        }
    }

    #[test]
    fn mix_is_linear_between_dry_and_wet() {
        let n = 6000usize;
        let x = sine(n, 1500.0, 0.35, SR);
        let p0 = params(2.0, 130.0, 110.0, 0.0, 400.0);
        let p50 = params(2.0, 130.0, 110.0, 50.0, 400.0);
        let p100 = params(2.0, 130.0, 110.0, 100.0, 400.0);
        let y0 = render_mono(&p0, &x);
        let y50 = render_mono(&p50, &x);
        let y100 = render_mono(&p100, &x);
        for i in 0..n {
            let want = 0.5 * f64::from(y0[i]) + 0.5 * f64::from(y100[i]);
            assert!(
                (f64::from(y50[i]) - want).abs() < 1.0e-5,
                "mix linearity sample {i}: {} vs {want}",
                y50[i]
            );
        }
        // 50 % output has lower level than full wet on this broadband tone?
        // Only check it lies between dry and wet in RMS terms.
        let (r0, r50, r100) = (rms(&y0), rms(&y50), rms(&y100));
        // RMS is a norm, so the blend cannot exceed the louder endpoint.
        assert!(r50 > 0.0 && r50 <= r0.max(r100) * 1.0001, "r50 {r50} vs {r0} / {r100}");
    }

    // --- pitch / delay engine ---------------------------------------------------

    #[test]
    fn detune_scales_pitch_both_channels() {
        let sr = SR;
        let n = (2.0 * sr) as usize;
        let x = sine(n, 1000.0, 0.3, sr);
        let expect = |cents: f64| 1000.0 * (cents / 1200.0).exp2();
        for (detune, scale) in [(0.0, 0.0), (100.0, 1.0), (200.0, 2.0)] {
            let p = params(0.0, detune, 100.0, 100.0, 20.0);
            let (yl, yr) = render_stereo(&p, &x, &x);
            let start = (0.3 * sr) as usize;
            let len = n - start - 64;
            let fl = mean_freq_zero_crossings(&yl, start, len, sr);
            let fr = mean_freq_zero_crossings(&yr, start, len, sr);
            let wl = expect(7.0 * scale);
            let wr = expect(-7.0 * scale);
            assert!(
                (fl - wl).abs() < 0.6,
                "L detune {detune}: freq {fl} vs {wl}"
            );
            assert!(
                (fr - wr).abs() < 0.6,
                "R detune {detune}: freq {fr} vs {wr}"
            );
        }
    }

    #[test]
    fn delay_scales_delay_at_zero_detune() {
        let sr = SR;
        let n = 4096usize;
        let mut x = vec![0.0_f32; n];
        x[100] = 1.0;
        let l = LATENCY_OS as usize;
        for (sc, name) in [(50.0, "50"), (100.0, "100"), (200.0, "200")] {
            // Style II has no saturation; both channels read d0 + 0.5 * range.
            let p = params(1.0, 0.0, sc, 100.0, 20.0);
            p.snap_smoothers();
            let (yl, yr) = render_blocks_stereo(&p, &x, &x, 4096, sr);
            let pl = argmax_abs(&yl);
            let pr = argmax_abs(&yr);
            // Impulse sits at sample 100; add the declared latency + delay.
            let el = 100
                + l
                + ((STYLES[1].d0_l_ms + 0.5 * STYLES[1].range_l_ms) * sc / 100.0 * sr / 1000.0)
                    .round() as usize;
            let er = 100
                + l
                + ((STYLES[1].d0_r_ms + 0.5 * STYLES[1].range_r_ms) * sc / 100.0 * sr / 1000.0)
                    .round() as usize;
            assert!(
                (pl as isize - el as isize).abs() <= 1,
                "L delay {name}%: peak {pl} vs {el}"
            );
            assert!(
                (pr as isize - er as isize).abs() <= 1,
                "R delay {name}%: peak {pr} vs {er}"
            );
        }
    }

    #[test]
    fn other_sample_rates_keep_pitch_and_delay() {
        for sr in [44_100.0_f64, 96_000.0_f64] {
            let n = (2.0 * sr) as usize;
            let x = sine(n, 1000.0, 0.3, sr);
            let p = params(0.0, 100.0, 100.0, 100.0, 20.0);
            let yl = render_blocks_mono(&p, &x, 1024, sr);
            let start = (0.3 * sr) as usize;
            let fl = mean_freq_zero_crossings(&yl, start, n - start - 64, sr);
            let wl = 1000.0 * (7.0_f64 / 1200.0).exp2();
            assert!(
                (fl - wl).abs() < 0.6,
                "sr {sr}: freq {fl} vs {wl}"
            );
            // Delay at zero detune on this rate.
            let mut imp = vec![0.0_f32; 4096];
            imp[64] = 1.0;
            let p0 = params(1.0, 0.0, 100.0, 100.0, 20.0);
            p0.snap_smoothers();
            let y = render_blocks_mono(&p0, &imp, 1024, sr);
            let l = LATENCY_OS as usize;
            let e = 64
                + l
                + ((STYLES[1].d0_l_ms + 0.5 * STYLES[1].range_l_ms) * sr / 1000.0).round()
                    as usize;
            let peak = argmax_abs(&y);
            assert!(
                (peak as isize - e as isize).abs() <= 1,
                "sr {sr}: delay peak {peak} vs {e}"
            );
        }
    }

    // --- focus crossover --------------------------------------------------------

    #[test]
    fn focus_passes_low_band_dry_and_effects_high_band() {
        let sr = SR;
        let n = (1.2 * sr) as usize;
        let x = sine(n, 100.0, 0.3, sr);
        let start = (0.3 * sr) as usize;
        let len = n - start - 64;
        // Focus 10 kHz: 100 Hz sits in the low band -> passes dry (frequency unchanged).
        let p_hi = params(0.0, 100.0, 100.0, 100.0, 10_000.0);
        let y_hi = render_mono(&p_hi, &x);
        let f_hi = mean_freq_zero_crossings(&y_hi, start, len, sr);
        assert!((f_hi - 100.0).abs() < 0.05, "low band freq {f_hi} at 10 kHz focus");
        let r_hi = rms(&y_hi[start..start + len]);
        assert!(
            (r_hi - rms(&x[start..start + len])).abs() < 0.01 * rms(&x),
            "low band level changed: {r_hi}"
        );
        // Focus 20 Hz: the 500 Hz tone is in the high band -> pitch shifted
        // (+7 cents). 500 Hz puts the crossfade taps one full period apart
        // (D/2 = 4 ms at 48 kHz), so the zero-crossing count is not wobbled
        // by the crossfade phase.
        let x5 = sine(n, 500.0, 0.3, sr);
        let p_lo = params(0.0, 100.0, 100.0, 100.0, 20.0);
        let y_lo = render_mono(&p_lo, &x5);
        let f_lo = mean_freq_zero_crossings(&y_lo, start, len, sr);
        let want = 500.0 * (7.0_f64 / 1200.0).exp2();
        assert!(
            (f_lo - want).abs() < 0.2,
            "high band freq {f_lo} vs {want} at 20 Hz focus"
        );
        // High band (6 kHz) is always above the Focus crossover, so it is
        // shifted at both Focus 20 Hz and Focus 1 kHz.
        let p_mid = params(0.0, 100.0, 100.0, 100.0, 1000.0);
        let x6 = sine(n, 6000.0, 0.3, sr);
        let y6_mid = render_mono(&p_mid, &x6);
        let y6_lo = render_mono(&p_lo, &x6);
        let want6 = 6000.0 * (7.0_f64 / 1200.0).exp2();
        for (tag, y) in [("1k", &y6_mid), ("20", &y6_lo)] {
            let f6 = mean_freq_zero_crossings(y, start, len, sr);
            assert!(
                (f6 - want6).abs() < 1.0,
                "6 kHz at focus {tag}: freq {f6} vs {want6}"
            );
        }
    }

    #[test]
    fn focus_value_is_log_mapped_by_aura() {
        let p = params(0.0, 100.0, 100.0, 100.0, 1000.0);
        assert!((p.get_plain(P::Focus.id()).unwrap() - 1000.0).abs() < 1.0e-9);
    }

    // --- styles / saturation ----------------------------------------------------

    #[test]
    fn styles_differ_and_saturation_shapes_harmonics() {
        let sr = SR;
        let n = (0.5 * sr) as usize;
        let x = sine(n, 1200.0, 0.9, sr);
        let start = (0.2 * sr) as usize;
        let len = (0.25 * sr) as usize;
        let outputs: Vec<Vec<f32>> = (0..3)
            .map(|s| render_mono(&params(s as f64, 100.0, 100.0, 100.0, 20.0), &x))
            .collect();
        // Styles are audibly distinct.
        for a in 0..3 {
            for b in (a + 1)..3 {
                let d = rms(&outputs[a][start..start + len])
                    - rms(&outputs[b][start..start + len]);
                let diff: Vec<f32> = outputs[a]
                    .iter()
                    .zip(&outputs[b])
                    .map(|(&u, &v)| u - v)
                    .collect();
                assert!(
                    rms(&diff[start..start + len]) > 0.01,
                    "styles {a} and {b} too similar (rms diff {d})"
                );
            }
        }
        // Third harmonic of 1 kHz with Detune = 0 (static tap, no crossfade
        // sidebands): Style III (drive 0.25) much stronger than Style I
        // (drive 0.08), Style II has no saturation (drive 0).
        let xh = sine(n, 1000.0, 0.9, sr);
        let hstart = (0.2 * sr) as usize;
        let hlen = (0.2 * sr) as usize; // integer number of 1 kHz cycles
        let third = |style: usize| {
            let p = params(style as f64, 0.0, 100.0, 100.0, 20.0);
            let y = render_mono(&p, &xh);
            let f = amp_at(&y, hstart, hlen, 1000.0, sr);
            let h3 = amp_at(&y, hstart, hlen, 3000.0, sr);
            h3 / f.max(1.0e-9)
        };
        let t1 = third(0);
        let t2 = third(1);
        let t3 = third(2);
        assert!(t3 > 1.0e-3, "Style III 3rd harmonic {t3}");
        assert!(t3 > t2 * 5.0, "Style III {t3} vs II {t2}");
        assert!(t3 > t1 * 5.0, "Style III {t3} vs I {t1}");
        assert!(t1 > t2 * 5.0, "Style I saturation {t1} vs II {t2}");
    }

    #[test]
    fn stereo_widens_mono_source() {
        let sr = SR;
        let n = (1.0 * sr) as usize;
        let x = sine(n, 500.0, 0.4, sr);
        let p = params(0.0, 100.0, 100.0, 100.0, 20.0);
        let (yl, yr) = render_stereo(&p, &x, &x);
        let start = (0.2 * sr) as usize;
        let l = &yl[start..];
        let r = &yr[start..];
        assert!(max_abs_diff(l, r) > 0.05, "L and R should differ");
        let corr = correlation(l, r);
        assert!(corr < 0.9, "L/R correlation {corr} should drop");
        let rl = rms(l);
        let rr = rms(r);
        assert!(
            (rl - rr).abs() < 0.08 * rl.max(rr),
            "L/R balance: {rl} vs {rr}"
        );
    }

    #[test]
    fn focus_jump_and_style_change_stay_stable() {
        let n = 24_000usize;
        let x = sine(n, 700.0, 0.3, SR);
        let p = params(0.0, 120.0, 110.0, 90.0, 20.0);
        p.snap_smoothers();
        let mut st = MicroShift::init(&p, SR);
        let mut ctx = ProcessContext::new(SR, 128);
        let mut out = Vec::with_capacity(n);
        let mut pos = 0usize;
        let mut block = 0usize;
        while pos < n {
            if block == 40 {
                p.set_plain(P::Focus.id(), 10_000.0);
                p.set_plain(P::Style.id(), 2.0);
            } else if block == 80 {
                p.set_plain(P::Focus.id(), 200.0);
                p.set_plain(P::Style.id(), 1.0);
            } else if block == 120 {
                p.set_plain(P::Focus.id(), 20.0);
                p.set_plain(P::Style.id(), 0.0);
            }
            let blk = 128.min(n - pos);
            let mut y = vec![0.0_f32; blk];
            let inp: [&[f32]; 1] = [&x[pos..pos + blk]];
            let mut outp: [&mut [f32]; 1] = [y.as_mut_slice()];
            let mut buf = AudioBuffer::from_slices_checked(&inp, &mut outp, blk);
            let _ = MicroShift::process(&mut st, &p, &mut buf, &mut ctx);
            for &v in &y {
                assert!(v.is_finite(), "non-finite output");
                assert!(v.abs() < 4.0, "output spike {v}");
            }
            out.extend_from_slice(&y);
            pos += blk;
            block += 1;
        }
        assert_eq!(out.len(), n);
    }

    // --- smoothing / silence / block split --------------------------------------

    #[test]
    fn parameter_smoothing_is_gradual() {
        let p = params(0.0, 100.0, 100.0, 100.0, 20.0);
        p.snap_smoothers();
        p.set_plain(P::Detune.id(), 200.0);
        let mut st = MicroShift::init(&p, SR);
        for _ in 0..480 {
            let _ = st.step_sample(&p, 0.0, 0.0, false);
        }
        let mid = p.detune.raw_smoothed_current();
        assert!(mid > 100.0 && mid < 200.0, "detune midpoint {mid}");
        for _ in 0..48_000 {
            let _ = st.step_sample(&p, 0.0, 0.0, false);
        }
        let end = p.detune.raw_smoothed_current();
        assert!((end - 200.0).abs() < 0.01, "detune settled {end}");
        // A hard parameter change does not create output discontinuities.
        let x = sine(4000, 800.0, 0.35, SR);
        let p2 = params(1.0, 100.0, 100.0, 100.0, 20.0);
        p2.snap_smoothers();
        let mut st2 = MicroShift::init(&p2, SR);
        let mut prev = 0.0_f64;
        for (i, &v) in x.iter().enumerate() {
            if i == 2000 {
                p2.set_plain(P::Delay.id(), 200.0);
                p2.set_plain(P::Detune.id(), 200.0);
            }
            let y = st2.step_sample(&p2, f64::from(v), 0.0, false)[0];
            assert!(y.is_finite() && y.abs() < 3.0);
            assert!((y - prev).abs() < 1.2, "step at {i}: {}", y - prev);
            prev = y;
        }
    }

    #[test]
    fn silence_auto_bypass_matches_full_dsp() {
        let sr = SR;
        // Worst case delays: Style III, Detune 200, Delay 200.
        let p = params(2.0, 200.0, 200.0, 100.0, 20.0);
        let tone = sine((0.3 * sr) as usize, 1000.0, 0.5, sr);
        let st0 = MicroShift::init(&p, sr);
        let tail_len = st0.tail_len;
        let silence_len = tail_len + 3 * 777 + 128;
        let mut x = tone.clone();
        x.extend(std::iter::repeat_n(0.0_f32, silence_len));
        let n = x.len();

        let full = render_full_mono(&p, &x);
        let fast = render_blocks_mono(&p, &x, 512, sr);
        let mut max_pre = 0.0_f32;
        for i in 0..(tone.len() + tail_len) {
            max_pre = max_pre.max((full[i] - fast[i]).abs());
        }
        assert!(max_pre < 1.0e-9, "fast path diverged before tail end: {max_pre}");
        // Once the tail counter has expired, the output must be exact zeros;
        // the full DSP reference is already tiny there.
        let zero_from = tone.len() + tail_len + 512;
        for i in zero_from..n {
            assert_eq!(fast[i], 0.0, "non-zero output at silence sample {i}");
            assert!(full[i].abs() < 1.0e-9, "tail not decayed at {i}: {}", full[i]);
        }
    }

    #[test]
    fn silence_block_sizes_agree() {
        let sr = SR;
        let p = params(0.0, 100.0, 100.0, 100.0, 20.0);
        let mut x = sine((0.1 * sr) as usize, 440.0, 0.4, sr);
        x.extend(std::iter::repeat_n(0.0_f32, 25_000));
        let a = {
            p.snap_smoothers();
            render_blocks_mono(&p, &x, 4096, sr)
        };
        let b = {
            p.snap_smoothers();
            render_blocks_mono(&p, &x, 61, sr)
        };
        let d = max_abs_diff(&a, &b);
        assert!(d < 1.0e-6, "block split diff {d}");
        // All-zero input from the start stays silent.
        let z = vec![0.0_f32; 5000];
        let yz = render_blocks_mono(&p, &z, 128, sr);
        assert!(yz.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn block_split_matches_single_call() {
        let n = 6000usize;
        let xl = noise(n, 0.4, 11);
        let xr = noise(n, 0.4, 12);
        let p = params(2.0, 150.0, 130.0, 80.0, 800.0);
        p.snap_smoothers();
        let (al, ar) = render_blocks_stereo(&p, &xl, &xr, 6000, SR);
        p.snap_smoothers();
        let (bl, br) = render_blocks_stereo(&p, &xl, &xr, 53, SR);
        let dl = max_abs_diff(&al, &bl);
        let dr = max_abs_diff(&ar, &br);
        assert!(dl < 1.0e-6 && dr < 1.0e-6, "split diff {dl} / {dr}");
    }

    #[test]
    fn output_stays_finite_on_noise_and_all_styles() {
        let n = 12_000usize;
        let x = noise(n, 0.9, 4242);
        for style in 0..3 {
            for (detune, delay, focus) in [(0.0, 0.0, 20.0), (200.0, 200.0, 20.0), (150.0, 50.0, 10_000.0)]
            {
                let p = params(style as f64, detune, delay, 100.0, focus);
                let (yl, yr) = render_stereo(&p, &x, &x);
                for &v in yl.iter().chain(yr.iter()) {
                    assert!(v.is_finite(), "non-finite");
                    assert!(v.abs() < 4.0, "spike {v}");
                }
            }
        }
    }
}
