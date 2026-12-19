//! Sample-rate-aware linear parameter ramp (fallback for non-AURA DSP use).

#[derive(Clone, Copy, Debug)]
pub struct Smoothed {
    current: f32,
    target: f32,
    step: f32,
    samples_left: u32,
    ramp_len: u32,
}

impl Smoothed {
    #[must_use]
    pub fn new(sample_rate: f32, time_ms: f32, initial: f32) -> Self {
        let n = ((sample_rate.max(1.0) * time_ms.max(0.0)) / 1000.0).round() as u32;
        Self {
            current: initial,
            target: initial,
            step: 0.0,
            samples_left: 0,
            ramp_len: n.max(1),
        }
    }

    pub fn snap(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.samples_left = 0;
        self.step = 0.0;
    }

    pub fn set_target(&mut self, target: f32) {
        if (target - self.target).abs() <= f32::EPSILON {
            return;
        }
        self.target = target;
        let total = self.ramp_len.max(1);
        self.samples_left = total;
        self.step = (target - self.current) / total as f32;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.samples_left > 0 {
            self.current += self.step;
            self.samples_left -= 1;
            if self.samples_left == 0 {
                self.current = self.target;
            }
        }
        self.current
    }

    #[inline]
    pub fn current(&self) -> f32 {
        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramp_reaches_target_in_configured_time() {
        let mut s = Smoothed::new(1_000.0, 10.0, 0.0); // 10 samples
        s.set_target(1.0);
        let mut last = 0.0;
        for _ in 0..10 {
            last = s.next();
        }
        assert!((last - 1.0).abs() < 1.0e-5, "last={last}");
        assert!((s.next() - 1.0).abs() < 1.0e-5);
    }

    #[test]
    fn snap_jumps_immediately() {
        let mut s = Smoothed::new(48_000.0, 20.0, 0.0);
        s.snap(0.7);
        assert!((s.next() - 0.7).abs() < 1.0e-6);
    }
}
