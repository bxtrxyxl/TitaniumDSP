//! kHs Bitcrush reference: sample-rate reduction (sample & hold), bit-depth
//! quantization with TPDF dither, optional ADC anti-alias / DAC reconstruction
//! filters, dry/wet mix.
//!
//! Reference measurements (`tools/analyzer/references/khs-bitcrush/`, 48 kHz):
//! - default (rate 6 kHz, bits 16): ZOH images of a 1 kHz tone at 5/7/11/13 kHz,
//!   5 kHz image ≈ −14 dB relative to the fundamental (ZOH sinc envelope);
//! - rate 2 kHz with a 1 kHz tone: output ≈ 0 (samples land on zero crossings);
//! - rate 44.1 kHz, bits 16: transparent; lower `bits` adds quantization noise;
//! - `quantize` 0 % disables the quantizer, `dither` adds TPDF noise before rounding;
//! - `adc_quality` 100 % = 12th-order Butterworth anti-alias low-pass at rate/2
//!   before S&H (blended with dry by the quality amount), `dac_quality` 100 % =
//!   the same filter after S&H (0 % = raw zero-order hold).

use aura::prelude::*;
use dsp_core::{Biquad, flush_denormal};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use BitcrushParamsParamId as P;

#[derive(Params)]
pub struct BitcrushParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Rate",
        range = "log(172, 44100)",
        default = 6000.0,
        unit = "Hz",
        smooth = "exp(20)"
    )]
    pub rate: FloatParam,
    #[param(
        id = 3,
        name = "Bits",
        range = "linear(1, 16)",
        default = 16.0,
        smooth = "exp(20)"
    )]
    pub bits: FloatParam,
    #[param(
        id = 4,
        name = "ADC Quality",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub adc_quality: FloatParam,
    #[param(
        id = 5,
        name = "DAC Quality",
        range = "linear(0, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub dac_quality: FloatParam,
    #[param(
        id = 6,
        name = "Dither",
        range = "linear(0, 100)",
        default = 0.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub dither: FloatParam,
    #[param(
        id = 7,
        name = "Quantize",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub quantize: FloatParam,
    #[param(
        id = 8,
        name = "Mix",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mix: FloatParam,
}

pub struct KhsBitcrush;

/// 12th-order Butterworth low-pass = 6 cascaded RBJ biquads (phase at the
/// cutoff is 6 × −90° = −180°, which reproduces the reference behaviour at
/// rate 2 kHz / 1 kHz input: the tone lands on zero crossings → silence).
const FILTER_QS: [f32; 6] = [3.830_649, 1.306_563, 0.821_340, 0.630_236, 0.541_196, 0.504_314];

/// Per-channel converter state. All fields are plain values → no allocation.
#[derive(Clone, Copy)]
struct ChannelState {
    adc: [Biquad; 6],
    dac: [Biquad; 6],
    phase: f32,
    held: f32,
}

impl ChannelState {
    fn new() -> Self {
        Self {
            adc: [Biquad::identity(); 6],
            dac: [Biquad::identity(); 6],
            // 1.0 → the first sample is captured on the very first frame
            // (sample instants at n = 0, sr/rate, 2·sr/rate, …).
            phase: 1.0,
            held: 0.0,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn set_cutoff(&mut self, sample_rate: f32, rate_hz: f32) {
        let fc = (rate_hz * 0.5).clamp(20.0, sample_rate * 0.45);
        for (i, &q) in FILTER_QS.iter().enumerate() {
            self.adc[i] = Biquad::lowpass(sample_rate, fc, q);
            self.dac[i] = Biquad::lowpass(sample_rate, fc, q);
        }
    }

    #[inline]
    fn adc_process(&mut self, x: f32) -> f32 {
        let mut v = x;
        for f in &mut self.adc {
            v = f.process(v);
        }
        v
    }

    #[inline]
    fn dac_process(&mut self, x: f32) -> f32 {
        let mut v = x;
        for f in &mut self.dac {
            v = f.process(v);
        }
        v
    }
}

pub struct DspState {
    sample_rate: f32,
    channels: [ChannelState; 2],
    rng: u32,
    silent_blocks: u32,
}

/// xorshift32 → uniform [0, 1). Deterministic, allocation-free.
#[inline]
fn next_rand(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x >> 8) as f32 * (1.0 / 16_777_216.0)
}

impl PluginLogic for KhsBitcrush {
    type Params = BitcrushParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Bitcrush.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-bitcrush",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-bitcrush";
        info.vst3_id = "com.bxtrxyxl.studio.khs-bitcrush";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_params: &Self::Params, sample_rate: f64) -> Self::DspState {
        let mut state = DspState {
            sample_rate: sample_rate as f32,
            channels: [ChannelState::new(); 2],
            rng: 0x1234_5678,
            silent_blocks: 0,
        };
        for ch in &mut state.channels {
            ch.set_cutoff(state.sample_rate, 6000.0);
        }
        state
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, config: &AudioConfig) {
        state.sample_rate = config.sample_rate as f32;
        for ch in &mut state.channels {
            ch.reset();
        }
        state.rng = 0x1234_5678;
        state.silent_blocks = 0;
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

        // Silence auto-bypass: with zero input the held sample is zero and the
        // filters decay to zero; drop state and skip the block.
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }
        if peak < 1.0e-20 || bypass {
            for _ in 0..n {
                let _ = params.rate.raw_smoothed_next();
                let _ = params.bits.raw_smoothed_next();
                let _ = params.adc_quality.raw_smoothed_next();
                let _ = params.dac_quality.raw_smoothed_next();
                let _ = params.dither.raw_smoothed_next();
                let _ = params.quantize.raw_smoothed_next();
                let _ = params.mix.raw_smoothed_next();
            }
            if peak < 1.0e-20 {
                for ch in &mut state.channels {
                    ch.held = 0.0;
                    ch.phase = 1.0;
                    for f in &mut ch.adc {
                        f.reset();
                    }
                    for f in &mut ch.dac {
                        f.reset();
                    }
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
            state.silent_blocks = state.silent_blocks.saturating_add(1);
            return ProcessStatus::Continue;
        }
        state.silent_blocks = 0;

        // Filter coefficients once per block from the smoothed rate; the rate
        // itself still ramps per sample in the phase accumulator.
        #[allow(clippy::cast_possible_truncation)]
        let rate_block = params.rate.raw_smoothed_current();
        for ch in &mut state.channels {
            ch.set_cutoff(state.sample_rate, rate_block);
        }
        let sr = state.sample_rate.max(1.0);

        let active = inputs.min(2);
        let active_out = outputs.min(2);
        let DspState {
            channels,
            rng,
            ..
        } = state;
        for c in 0..active.min(active_out) {
            let ch_state = &mut channels[c];
            for i in 0..n {
                let dry = buffer.input(c)[i];
                let rate = params.rate.raw_smoothed_next().max(1.0);
                let bits = params.bits.raw_smoothed_next().clamp(1.0, 16.0);
                let adc_q = (params.adc_quality.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);
                let dac_q = (params.dac_quality.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);
                let dither = (params.dither.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);
                let quantize = (params.quantize.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);
                let mix = (params.mix.raw_smoothed_next() * 0.01).clamp(0.0, 1.0);

                // ADC: 12th-order anti-alias low-pass at rate/2 before the sample & hold.
                let filtered = ch_state.adc_process(dry);
                let src = dry + (filtered - dry) * adc_q;

                // Sample & hold at `rate` Hz (sample instants 0, sr/rate, …).
                if ch_state.phase >= 1.0 {
                    ch_state.phase -= 1.0;
                    ch_state.held = src;
                }
                ch_state.phase += rate / sr;
                let held = ch_state.held;

                // Bit-depth quantization with optional TPDF dither and depth blend.
                let steps = 2.0_f32.powf(bits - 1.0);
                let d = if dither > 0.0 {
                    let r1 = next_rand(rng);
                    let r2 = next_rand(rng);
                    (r1 - r2) * dither / steps
                } else {
                    0.0
                };
                let quantized = ((held + d) * steps).round() / steps;
                let shaped = held + (quantized - held) * quantize;

                // DAC: optional reconstruction filter (12th-order low-pass at rate/2).
                let recon = ch_state.dac_process(shaped);
                let wet = shaped + (recon - shaped) * dac_q;

                let out = dry + (wet - dry) * mix;
                buffer.output(c)[i] = flush_denormal(out);
            }
        }
        // Channels beyond the modelled pair: pass through input or silence.
        for c in active_out..outputs {
            if c < inputs {
                for i in 0..n {
                    let x = buffer.input(c)[i];
                    buffer.output(c)[i] = x;
                }
            } else {
                buffer.output(c)[..n].fill(0.0);
            }
        }
        ProcessStatus::Continue
    }

    #[cfg(feature = "backend-wgpu")]
    fn editor(params: std::sync::Arc<Self::Params>) -> Option<Box<dyn Editor>> {
        use aura_editor::typed::LxSlintEditor;
        use aura_editor::ui_zoom::{UiZoom, apply_ui_zoom};

        let zoom = UiZoom::new(656, 246);
        let build_zoom = zoom.clone();
        let sync_zoom = zoom.clone();
        Some(
            LxSlintEditor::new_with_zoom(
                params,
                zoom,
                move |ctx| {
                    let ui = AppWindow::new().expect("slint component");
                    let p = ctx.params.clone();
                    ui.on_rate_changed(move |v| p.set_normalized(P::Rate.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_bits_changed(move |v| p.set_plain(P::Bits.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_adc_changed(move |v| p.set_plain(P::AdcQuality.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_dac_changed(move |v| p.set_plain(P::DacQuality.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_dither_changed(move |v| p.set_plain(P::Dither.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_quantize_changed(move |v| p.set_plain(P::Quantize.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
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
                    #[allow(clippy::cast_possible_truncation)]
                    let rate_norm = ctx.params.get_normalized(P::Rate.id()).unwrap_or(0.5) as f32;
                    if (rate_norm - ui.get_p_rate_norm()).abs() > 1.0e-4 {
                        ui.set_p_rate_norm(rate_norm);
                    }
                    let rate_text = ctx
                        .params
                        .format_value(P::Rate.id(), g(P::Rate.id()))
                        .unwrap_or_default();
                    if ui.get_p_rate_text().as_str() != rate_text {
                        ui.set_p_rate_text(rate_text.into());
                    }
                    set(ui.get_p_bits(), g(P::Bits.id()), 0.01, &|v| ui.set_p_bits(v));
                    set(ui.get_p_adc(), g(P::AdcQuality.id()), 0.05, &|v| ui.set_p_adc(v));
                    set(ui.get_p_dac(), g(P::DacQuality.id()), 0.05, &|v| ui.set_p_dac(v));
                    set(ui.get_p_dither(), g(P::Dither.id()), 0.05, &|v| ui.set_p_dither(v));
                    set(ui.get_p_quantize(), g(P::Quantize.id()), 0.05, &|v| ui.set_p_quantize(v));
                    set(ui.get_p_mix(), g(P::Mix.id()), 0.05, &|v| ui.set_p_mix(v));
                },
            )
            .into_editor(),
        )
    }
}

/// Pointer to AURA's single-plugin CLAP factory, aggregated by `bundle-entry`.
#[cfg(feature = "clap")]
pub fn clap_factory() -> *const std::ffi::c_void {
    unsafe { aura::clap::get_factory::<KhsBitcrush>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(params: &BitcrushParams, input: &[f32]) -> Vec<f32> {
        let n = input.len();
        let in_buf = vec![input.to_vec(), input.to_vec()];
        let mut out_buf = vec![vec![0.0_f32; n]; 2];
        let in_refs: Vec<&[f32]> = in_buf.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out_buf.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(48_000.0, n);
        let mut state = KhsBitcrush::init(params, 48_000.0);
        KhsBitcrush::reset(&mut state, params, &AudioConfig::new(48_000.0, n));
        let _ = KhsBitcrush::process(&mut state, params, &mut buffer, &mut ctx);
        out_buf[0].clone()
    }

    fn sine(n: usize, amp: f32, hz: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin())
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn tone_mag(x: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &v) in x.iter().enumerate() {
            let ph = 2.0 * std::f64::consts::PI * f64::from(hz) * i as f64 / 48_000.0;
            re += f64::from(v) * ph.cos();
            im -= f64::from(v) * ph.sin();
        }
        2.0 * ((re * re + im * im).sqrt() / x.len() as f64) as f32
    }

    #[test]
    fn high_rate_high_bits_is_transparent() {
        let p = BitcrushParams::default();
        p.set_plain(2, 44_100.0);
        p.set_plain(3, 16.0);
        p.snap_smoothers();
        let s = sine(24_000, 0.5, 1000.0);
        let out = render(&p, &s);
        let (a, b) = (rms(&s[12_000..]), rms(&out[12_000..]));
        assert!((a - b).abs() / a < 0.02, "rms in {a} out {b}");
    }

    #[test]
    fn rate_reduction_kills_tone_at_sample_multiple() {
        // Reference: rate 2 kHz on a 1 kHz sine → ~0 output (samples at zero crossings).
        let p = BitcrushParams::default();
        p.set_plain(2, 2000.0);
        p.snap_smoothers();
        let s = sine(24_000, 0.5, 1000.0);
        let out = render(&p, &s);
        let r = rms(&out[12_000..]);
        assert!(r < 0.02, "expected near silence, rms {r}");
    }

    #[test]
    fn sample_hold_images_match_zoh_sinc() {
        // Reference: default 6 kHz rate on 1 kHz sine → 5 kHz image ≈ −14 dB vs fundamental.
        let p = BitcrushParams::default();
        p.set_plain(4, 0.0); // no ADC low-pass: pure ZOH (reference default has ADC at 100 %, close)
        p.snap_smoothers();
        let s = sine(48_000, 0.5, 1000.0);
        let out = render(&p, &s);
        let steady = &out[24_000..];
        let f = tone_mag(steady, 1000.0);
        let img = tone_mag(steady, 5000.0);
        let ratio_db = 20.0 * (img / f).log10();
        assert!(
            (-17.0..-11.0).contains(&ratio_db),
            "5 kHz image {ratio_db} dB (fund {f}, image {img})"
        );
    }

    #[test]
    fn mix_zero_is_dry_and_bypass_copies() {
        let s = sine(4800, 0.4, 1000.0);
        let p = BitcrushParams::default();
        p.set_plain(2, 2000.0);
        p.set_plain(8, 0.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        for i in 0..4800 {
            assert!((out[i] - s[i]).abs() < 1.0e-6);
        }
        p.set_plain(8, 100.0);
        p.set_plain(1, 1.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        for i in 0..4800 {
            assert!((out[i] - s[i]).abs() < 1.0e-6);
        }
    }

    #[test]
    fn low_bits_add_quantization_noise() {
        let s = sine(24_000, 0.5, 1000.0);
        let p = BitcrushParams::default();
        p.set_plain(2, 44_100.0);
        p.set_plain(3, 3.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        // A 3-bit grid is 0.25: all steady-state samples land on the grid.
        let steady = &out[12_000..];
        for &v in steady {
            let q = (v * 4.0).round() / 4.0;
            assert!((v - q).abs() < 1.0e-5, "not on 3-bit grid: {v}");
        }
        // Quantize 0 % disables the quantizer even at 3 bits.
        p.set_plain(7, 0.0);
        p.snap_smoothers();
        let out = render(&p, &s);
        assert!((rms(&out[12_000..]) - rms(&s[12_000..])).abs() < 0.02);
    }
}
