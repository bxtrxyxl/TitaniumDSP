//! Stereo.T (kHs Stereo reference): M/S width, mid gain, equal-power balance pan.
//!
//! Reference measurements (`tools/analyzer/references/khs-stereo/`):
//! - width 0 % collapses to mono `L = R = (L + R) / 2`;
//! - width `w %` scales the side signal by `w / 100` (`L = M + w·S`, `R = M − w·S`);
//! - mid `m %` scales the mid signal by `m / 100`;
//! - pan is equal-power balance: `L' = L·cos((p+1)·π/4)·√2`, `R' = R·sin((p+1)·π/4)·√2`.
//!
//! The reference was measured black-box with `tools/analyzer` (pedalboard VST3
//! host, 48 kHz, 1 kHz sine probes); see `NOTES.md` for the numbers.

use aura::prelude::*;
use dsp_core::{flush_denormal, pan_balance, width_mid_pan};

#[cfg(feature = "backend-wgpu")]
slint::include_modules!();

use StereoParamsParamId as P;

#[derive(Params)]
pub struct StereoParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(
        id = 2,
        name = "Width",
        range = "linear(0, 600)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub width: FloatParam,
    #[param(
        id = 3,
        name = "Pan",
        range = "linear(-1, 1)",
        default = 0.0,
        unit = "pan",
        smooth = "exp(20)"
    )]
    pub pan: FloatParam,
    #[param(
        id = 4,
        name = "Mid",
        range = "linear(0, 100)",
        default = 100.0,
        unit = "%",
        smooth = "exp(20)"
    )]
    pub mid: FloatParam,
}

pub struct KhStereo;

pub struct DspState {
    sample_rate: f32,
    silent_blocks: u32,
}

impl PluginLogic for KhStereo {
    type Params = StereoParams;
    type DspState = DspState;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new(
            "Stereo.T",
            "bxtrxyxl",
            env!("CARGO_PKG_VERSION"),
            "khs-stereo",
        );
        info.clap_id = "com.bxtrxyxl.studio.khs-stereo";
        info.vst3_id = "com.bxtrxyxl.studio.khs-stereo";
        info.url = "https://github.com/bxtrxyxl/studio-bundle";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_params: &Self::Params, sample_rate: f64) -> Self::DspState {
        DspState {
            sample_rate: sample_rate as f32,
            silent_blocks: 0,
        }
    }

    fn reset(state: &mut Self::DspState, _params: &Self::Params, config: &AudioConfig) {
        state.sample_rate = config.sample_rate as f32;
        state.silent_blocks = 0;
    }

    fn process(
        state: &mut Self::DspState,
        params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        _context: &mut ProcessContext,
    ) -> ProcessStatus {
        let _ = state.sample_rate;
        let n = buffer.num_samples();
        let inputs = buffer.num_inputs();
        let outputs = buffer.num_outputs();
        let bypass = params.bypass.value();

        // Silence auto-bypass: memoryless processor → silent input gives silent
        // output; advance smoothers to the end of the block without per-sample work.
        let mut peak = 0.0_f32;
        for c in 0..inputs {
            for &x in &buffer.input(c)[..n] {
                peak = peak.max(x.abs());
            }
        }
        if peak < 1.0e-20 || bypass {
            for _ in 0..n {
                let _ = params.width.raw_smoothed_next();
                let _ = params.mid.raw_smoothed_next();
                let _ = params.pan.raw_smoothed_next();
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

        if inputs >= 2 && outputs >= 2 {
            for i in 0..n {
                let l = buffer.input(0)[i];
                let r = buffer.input(1)[i];
                let w = params.width.raw_smoothed_next() * 0.01;
                let m = params.mid.raw_smoothed_next() * 0.01;
                let p = params.pan.raw_smoothed_next();
                let (yl, yr) = width_mid_pan(l, r, w, m, p);
                buffer.output(0)[i] = flush_denormal(yl);
                buffer.output(1)[i] = flush_denormal(yr);
            }
            for c in 2..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
        } else if inputs >= 1 && outputs >= 1 {
            // Mono: width/mid are no-ops on a single channel; balance pan folds
            // the channel to the attenuated side of the equal-power law.
            for i in 0..n {
                let x = buffer.input(0)[i];
                let w = params.width.raw_smoothed_next();
                let m = params.mid.raw_smoothed_next();
                let p = params.pan.raw_smoothed_next();
                let _ = (w, m);
                let (yl, _) = pan_balance(x, x, p);
                buffer.output(0)[i] = flush_denormal(yl);
            }
            for c in 1..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
        } else {
            for _ in 0..n {
                let _ = params.width.raw_smoothed_next();
                let _ = params.mid.raw_smoothed_next();
                let _ = params.pan.raw_smoothed_next();
            }
            for c in 0..outputs {
                buffer.output(c)[..n].fill(0.0);
            }
        }
        ProcessStatus::Continue
    }

    #[cfg(feature = "backend-wgpu")]
    fn editor(params: std::sync::Arc<Self::Params>) -> Option<Box<dyn Editor>> {
        use aura_editor::typed::LxSlintEditor;
        use aura_editor::ui_zoom::{UiZoom, apply_ui_zoom};

        let zoom = UiZoom::new(520, 244);
        let build_zoom = zoom.clone();
        let sync_zoom = zoom.clone();
        Some(
            LxSlintEditor::new_with_zoom(
                params,
                zoom,
                move |ctx| {
                    let ui = AppWindow::new().expect("slint component");
                    let p = ctx.params.clone();
                    ui.on_width_changed(move |v| p.set_plain(P::Width.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_pan_changed(move |v| p.set_plain(P::Pan.id(), f64::from(v)));
                    let p = ctx.params.clone();
                    ui.on_mid_changed(move |v| p.set_plain(P::Mid.id(), f64::from(v)));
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
                    let w = ctx.params.get_plain(P::Width.id()).unwrap_or(100.0) as f32;
                    if (w - ui.get_p_width()).abs() > 1.0e-3 {
                        ui.set_p_width(w);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let pan = ctx.params.get_plain(P::Pan.id()).unwrap_or(0.0) as f32;
                    if (pan - ui.get_p_pan()).abs() > 1.0e-4 {
                        ui.set_p_pan(pan);
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let m = ctx.params.get_plain(P::Mid.id()).unwrap_or(100.0) as f32;
                    if (m - ui.get_p_mid()).abs() > 1.0e-3 {
                        ui.set_p_mid(m);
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
    unsafe { aura::clap::get_factory::<KhStereo>(c"clap.plugin-factory".as_ptr()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(params: &StereoParams, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let n = l.len();
        let in_buf = vec![l.to_vec(), r.to_vec()];
        let mut out_buf = vec![vec![0.0_f32; n]; 2];
        let in_refs: Vec<&[f32]> = in_buf.iter().map(Vec::as_slice).collect();
        let mut out_refs: Vec<&mut [f32]> = out_buf.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&in_refs, &mut out_refs, n);
        let mut ctx = ProcessContext::new(48_000.0, n);
        let mut state = KhStereo::init(params, 48_000.0);
        KhStereo::reset(&mut state, params, &AudioConfig::new(48_000.0, n));
        let _ = KhStereo::process(&mut state, params, &mut buffer, &mut ctx);
        (out_buf[0].clone(), out_buf[1].clone())
    }

    fn sine(n: usize, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin())
            .collect()
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0_f32, |a, &v| a.max(v.abs()))
    }

    #[test]
    fn info_uses_display_name_stereo_t_with_stable_ids() {
        let info = KhStereo::info();
        assert_eq!(info.name, "Stereo.T");
        assert_eq!(info.clap_id, "com.bxtrxyxl.studio.khs-stereo");
        assert_eq!(info.vst3_id, "com.bxtrxyxl.studio.khs-stereo");
    }

    #[test]
    fn defaults_are_unity() {
        let p = StereoParams::default();
        p.snap_smoothers();
        let s = sine(4800, 0.25);
        let (l, r) = render(&p, &s, &s);
        assert!((l[4000] - s[4000]).abs() < 1.0e-5);
        assert!((r[4000] - s[4000]).abs() < 1.0e-5);
    }

    #[test]
    fn width_scales_side_signal() {
        // Reference: L=0.25, R=0 → width 200 % gives L=0.375, R=0.125 (amp).
        let p = StereoParams::default();
        p.set_plain(2, 200.0);
        p.snap_smoothers();
        let s = sine(4800, 0.25);
        let z = vec![0.0_f32; 4800];
        let (l, r) = render(&p, &s, &z);
        assert!((peak(&l[4000..]) - 0.375).abs() < 0.01, "L peak {}", peak(&l));
        assert!((peak(&r[4000..]) - 0.125).abs() < 0.01, "R peak {}", peak(&r));
        // Width 0 % → mono.
        p.set_plain(2, 0.0);
        p.snap_smoothers();
        let (l, r) = render(&p, &s, &z);
        assert!((l[4000] - r[4000]).abs() < 1.0e-5);
        assert!((peak(&l[4000..]) - 0.125).abs() < 0.005);
    }

    #[test]
    fn mid_scales_mid_signal() {
        // Reference: L=0.25, R=0, mid 50 % → L=0.1875, R=0.0625 (amp).
        let p = StereoParams::default();
        p.set_plain(4, 50.0);
        p.snap_smoothers();
        let s = sine(4800, 0.25);
        let z = vec![0.0_f32; 4800];
        let (l, r) = render(&p, &s, &z);
        assert!((peak(&l[4000..]) - 0.1875).abs() < 0.01);
        assert!((peak(&r[4000..]) - 0.0625).abs() < 0.01);
    }

    #[test]
    fn pan_is_equal_power_balance() {
        // Reference: L=R=0.25, pan 50 % L → L=0.3266, R=0.1353; 100 % L → L=0.3536, R=0.
        let s = sine(4800, 0.25);
        let p = StereoParams::default();
        p.set_plain(3, -0.5);
        p.snap_smoothers();
        let (l, r) = render(&p, &s, &s);
        assert!((peak(&l[4000..]) - 0.3266).abs() < 0.01, "L {}", peak(&l));
        assert!((peak(&r[4000..]) - 0.1353).abs() < 0.01, "R {}", peak(&r));
        p.set_plain(3, -1.0);
        p.snap_smoothers();
        let (l, r) = render(&p, &s, &s);
        assert!((peak(&l[4000..]) - 0.3536).abs() < 0.01);
        assert!(peak(&r[4000..]) < 1.0e-5);
    }

    #[test]
    fn bypass_copies_input() {
        let p = StereoParams::default();
        p.set_plain(2, 0.0);
        p.set_plain(3, -1.0);
        p.set_plain(1, 1.0);
        p.snap_smoothers();
        let s = sine(4800, 0.25);
        let z = vec![0.0_f32; 4800];
        let (l, r) = render(&p, &s, &z);
        assert!((l[4000] - s[4000]).abs() < 1.0e-6);
        assert!(r[4000].abs() < 1.0e-6);
    }
}
