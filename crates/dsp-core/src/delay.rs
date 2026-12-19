//! Preallocated circular delay line with fractional read.

/// Fixed-capacity delay line. `delay` is in samples: 0 = most recently pushed sample.
pub struct DelayLine {
    buf: Vec<f32>,
    write: usize,
}

impl DelayLine {
    #[must_use]
    pub fn new(max_samples: usize) -> Self {
        let cap = max_samples.max(2) + 2;
        Self { buf: vec![0.0; cap], write: 0 }
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.write = 0;
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        let v = if x.is_finite() { x } else { 0.0 };
        self.buf[self.write] = v;
        self.write += 1;
        if self.write == self.buf.len() {
            self.write = 0;
        }
    }

    #[inline]
    fn tap(&self, back: usize) -> f32 {
        let len = self.buf.len();
        let idx = (self.write + len - 1 - (back % len)) % len;
        self.buf[idx]
    }

    /// Integer delay in samples (0 = last pushed).
    #[inline]
    pub fn read(&self, delay: usize) -> f32 {
        self.tap(delay)
    }

    /// Linear-interpolated read; `delay` clamped to available capacity.
    #[inline]
    pub fn read_linear(&self, delay: f32) -> f32 {
        let max = (self.buf.len() - 1) as f32;
        let d = delay.clamp(0.0, max);
        let i = d.floor() as usize;
        let frac = d - i as f32;
        let a = self.tap(i);
        let b = self.tap(i + 1);
        a + (b - a) * frac
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_delayed_exactly() {
        let mut d = DelayLine::new(16);
        d.push(1.0);
        for _ in 0..4 {
            d.push(0.0);
        }
        assert!((d.read(4) - 1.0).abs() < 1.0e-6);
        assert!(d.read(0).abs() < 1.0e-6);
    }

    #[test]
    fn linear_interpolation_midpoint() {
        let mut d = DelayLine::new(8);
        d.push(0.0);
        d.push(1.0);
        d.push(0.0);
        assert!((d.read_linear(1.5) - 0.5).abs() < 1.0e-6);
    }
}
