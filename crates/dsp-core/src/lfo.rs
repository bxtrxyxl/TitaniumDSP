//! Minimal phase-accumulator LFO.

use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug)]
pub struct Lfo {
    phase: f32,
    inc: f32,
}

impl Lfo {
    #[must_use]
    pub fn new(sample_rate: f32, rate_hz: f32) -> Self {
        let mut l = Self { phase: 0.0, inc: 0.0 };
        l.set_rate(sample_rate, rate_hz);
        l
    }

    pub fn set_rate(&mut self, sample_rate: f32, rate_hz: f32) {
        let sr = sample_rate.max(1.0);
        self.inc = (rate_hz.max(0.0) / sr).clamp(0.0, 0.5);
    }

    pub fn reset(&mut self, phase: f32) {
        self.phase = phase.rem_euclid(1.0);
    }

    pub fn set_phase(&mut self, phase: f32) {
        self.phase = phase.rem_euclid(1.0);
    }

    #[inline]
    pub fn advance(&mut self) -> f32 {
        let p = self.phase;
        self.phase += self.inc;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        p
    }

    /// Next sample in `[-1, 1]`.
    #[inline]
    pub fn next_sine(&mut self) -> f32 {
        let p = self.advance();
        (p * TAU).sin()
    }

    /// Next sample of a triangle in `[-1, 1]`.
    #[inline]
    pub fn next_tri(&mut self) -> f32 {
        let p = self.advance();
        4.0 * (p - 0.5).abs() - 1.0
    }

    /// Next sample in `[0, 1]` (unipolar).
    #[inline]
    pub fn next_unipolar(&mut self) -> f32 {
        self.advance()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_stays_bounded_and_advances() {
        let mut l = Lfo::new(48_000.0, 100.0);
        let mut max = 0.0_f32;
        for _ in 0..48_000 {
            let v = l.next_sine();
            assert!(v >= -1.0 && v <= 1.0);
            max = max.max(v);
        }
        assert!(max > 0.99);
    }

    #[test]
    fn tri_range() {
        let mut l = Lfo::new(1_000.0, 10.0);
        for _ in 0..1_000 {
            let v = l.next_tri();
            assert!((-1.0..=1.0).contains(&v));
        }
    }
}
