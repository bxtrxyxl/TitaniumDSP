//! Minimal realtime filters: DC blocker, one-pole, RBJ biquad.

use std::f32::consts::PI;

/// First-order DC blocker: `y[n] = x[n] - x[n-1] + r * y[n-1]`.
#[derive(Clone, Copy, Debug)]
pub struct DcBlocker {
    r: f32,
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    #[must_use]
    pub fn new(sample_rate: f32, cutoff_hz: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let fc = cutoff_hz.clamp(0.1, sr * 0.45);
        let r = (1.0 - 2.0 * PI * fc / sr).clamp(0.0, 0.999_999);
        Self { r, x1: 0.0, y1: 0.0 }
    }

    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            self.reset();
            return 0.0;
        }
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = if y.abs() < 1.0e-25 { 0.0 } else { y };
        y
    }
}

/// One-pole lowpass with per-sample coefficient update (for modulated cutoff).
#[derive(Clone, Copy, Debug)]
pub struct OnePole {
    z: f32,
    a: f32,
}

impl OnePole {
    #[must_use]
    pub fn new() -> Self {
        Self { z: 0.0, a: 1.0 }
    }

    pub fn reset(&mut self) {
        self.z = 0.0;
    }

    /// Set smoothing coefficient for cutoff `hz` at `sample_rate`.
    pub fn set_cutoff(&mut self, sample_rate: f32, hz: f32) {
        let sr = sample_rate.max(1.0);
        let fc = hz.clamp(1.0, sr * 0.49);
        self.a = 1.0 - (-2.0 * PI * fc / sr).exp();
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            self.z = 0.0;
            return 0.0;
        }
        self.z += self.a * (x - self.z);
        if self.z.abs() < 1.0e-25 { self.z = 0.0; }
        self.z
    }

    #[inline]
    pub fn lowpass(&mut self, x: f32) -> f32 {
        let lp = self.process(x);
        lp
    }

    /// Highpass output given the lowpass state.
    #[inline]
    pub fn highpass(&mut self, x: f32) -> f32 {
        let lp = self.process(x);
        x - lp
    }
}

impl Default for OnePole {
    fn default() -> Self {
        Self::new()
    }
}

/// RBJ biquad, transposed direct form II.
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[must_use]
    pub fn identity() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }

    fn from_rbj(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        let inv = if a0.abs() > 1.0e-12 { 1.0 / a0 } else { 1.0 };
        Self {
            b0: b0 * inv,
            b1: b1 * inv,
            b2: b2 * inv,
            a1: a1 * inv,
            a2: a2 * inv,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn omega(sample_rate: f32, hz: f32) -> (f32, f32) {
        let sr = sample_rate.max(1.0);
        let f = hz.clamp(5.0, sr * 0.49);
        let w = 2.0 * PI * f / sr;
        (w.cos(), w.sin())
    }

    #[must_use]
    pub fn lowpass(sample_rate: f32, hz: f32, q: f32) -> Self {
        let (cw, sw) = Self::omega(sample_rate, hz);
        let alpha = sw / (2.0 * q.max(0.05));
        let b1 = 1.0 - cw;
        let b0 = b1 * 0.5;
        Self::from_rbj(b0, b1, b0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    #[must_use]
    pub fn highpass(sample_rate: f32, hz: f32, q: f32) -> Self {
        let (cw, sw) = Self::omega(sample_rate, hz);
        let alpha = sw / (2.0 * q.max(0.05));
        let b1 = -(1.0 + cw);
        let b0 = -b1 * 0.5;
        Self::from_rbj(b0, b1, b0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    #[must_use]
    pub fn peaking(sample_rate: f32, hz: f32, q: f32, gain_db: f32) -> Self {
        let (cw, sw) = Self::omega(sample_rate, hz);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let alpha = sw / (2.0 * q.max(0.05));
        Self::from_rbj(1.0 + alpha * a, -2.0 * cw, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cw, 1.0 - alpha / a)
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        if !x.is_finite() {
            self.reset();
            return 0.0;
        }
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        if y.abs() < 1.0e-25 { 0.0 } else { y }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_blocker_removes_constant() {
        let mut dc = DcBlocker::new(48_000.0, 10.0);
        let mut last = 0.0;
        for _ in 0..48_000 {
            last = dc.process(0.5);
        }
        assert!(last.abs() < 1.0e-4, "dc leak {last}");
    }

    #[test]
    fn lowpass_passes_dc_highpass_blocks_dc() {
        let mut lp = Biquad::lowpass(48_000.0, 1_000.0, 0.707);
        let mut hp = Biquad::highpass(48_000.0, 1_000.0, 0.707);
        let mut lp_last = 0.0;
        let mut hp_last = 0.0;
        for _ in 0..24_000 {
            lp_last = lp.process(1.0);
            hp_last = hp.process(1.0);
        }
        assert!((lp_last - 1.0).abs() < 1.0e-3, "lp={lp_last}");
        assert!(hp_last.abs() < 1.0e-3, "hp={hp_last}");
    }

    #[test]
    fn one_pole_highpass_tracks_input() {
        let mut op = OnePole::new();
        op.set_cutoff(48_000.0, 5.0);
        let mut y = 0.0;
        for _ in 0..24_000 {
            y = op.highpass(0.25);
        }
        assert!(y.abs() < 1.0e-3, "hp dc leak {y}");
    }
}
