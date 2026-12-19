//! Memoryless shaper functions (no allocation, no state).

use std::f32::consts::FRAC_PI_2;

#[inline]
pub fn soft_clip(x: f32) -> f32 {
    x.tanh()
}

#[inline]
pub fn hard_clip(x: f32) -> f32 {
    x.clamp(-1.0, 1.0)
}

/// Reflect the signal into `[-1, 1]` (triangle foldback).
#[inline]
pub fn foldback(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    // Period-4 triangle: identity on [-1, 1], reflects outside.
    let t = (x + 1.0).rem_euclid(4.0);
    if t <= 2.0 { t - 1.0 } else { 3.0 - t }
}

/// Sine wave-shaper: `sin(x * pi/2)` (naturally folds back).
#[inline]
pub fn sine_shape(x: f32) -> f32 {
    if !x.is_finite() { return 0.0; }
    (x * FRAC_PI_2).sin()
}

/// Mid-tread uniform quantization to `bits` bits over `[-1, 1]`.
/// `levels = 2^(bits-1)` steps per polarity (bits = 1 gives -1/0/1).
#[inline]
pub fn quantize_bits(x: f32, bits: f32) -> f32 {
    if !x.is_finite() { return 0.0; }
    let b = bits.clamp(1.0, 24.0);
    let steps = 2.0_f32.powf(b - 1.0);
    (x * steps).round() / steps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foldback_is_bounded_and_odd() {
        for x in [-3.7_f32, -1.5, -0.4, 0.0, 0.4, 1.5, 3.7] {
            let y = foldback(x);
            assert!(y >= -1.0 && y <= 1.0, "foldback({x}) = {y}");
            assert!((foldback(-x) + y).abs() < 1.0e-5, "not odd at {x}");
        }
        assert!((foldback(0.25) - 0.25).abs() < 1.0e-6);
        assert!((foldback(1.25) - 0.75).abs() < 1.0e-6);
    }

    #[test]
    fn quantize_reduces_levels() {
        let y = quantize_bits(0.3, 2.0);
        // steps = 2 → grid of 0.5
        assert!((y - 0.5).abs() < 1.0e-6, "y={y}");
    }

    #[test]
    fn sine_shape_folds() {
        assert!((sine_shape(1.0) - 1.0).abs() < 1.0e-6);
        assert!((sine_shape(3.0) + 1.0).abs() < 1.0e-6);
    }
}
