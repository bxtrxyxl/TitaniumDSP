//! Shared realtime-safe DSP primitives for StudioBundle.
//!
//! Everything here is allocation-free after construction. Buffers are sized in
//! `new` (called from `PluginLogic::init`), never in per-sample / per-block code.

pub mod delay;
pub mod filters;
pub mod lfo;
pub mod oversample;
pub mod shape;
pub mod smooth;
pub mod stereo;

pub use delay::DelayLine;
pub use filters::{Biquad, DcBlocker, OnePole};
pub use lfo::Lfo;
pub use oversample::Oversampler;
pub use shape::{foldback, hard_clip, quantize_bits, sine_shape, soft_clip};
pub use smooth::Smoothed;
pub use stereo::{pan_balance, width_mid_pan};

/// Flush denormals to zero (scalar fallback; AURA also sets FTZ/DAZ per callback).
#[inline]
pub fn flush_denormal(x: f32) -> f32 {
    if x.abs() < 1.0e-25 { 0.0 } else { x }
}

/// `-60 dB` linear gain.
pub const MINUS_60_DB: f32 = 0.001;

#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1.0e-12).log10()
}
