//! Polyphase half-band oversampler (2x / 4x / 8x).
//!
//! 15-tap Kaiser-windowed half-band FIR per stage, cascade of `log2(factor)`
//! stages for upsampling and the same count for downsampling. Zero allocation
//! in `process_sample`; the nonlinearity is applied at the oversampled rate.

const STAGES_MAX: usize = 3; // up to 8x
const HALF_LEN: usize = 7; // 15 taps total, center at index 7

#[derive(Clone, Copy)]
struct Coeffs {
    c1: f32,
    c3: f32,
    c5: f32,
    c7: f32,
}

impl Coeffs {
    fn design(beta: f32) -> Self {
        // Ideal half-band impulse response, odd offsets around the center tap.
        let ideal = |k: i32| -> f64 {
            let n = k as f64;
            (std::f64::consts::PI * n / 2.0).sin() / (std::f64::consts::PI * n)
        };
        let i0_beta = bessel_i0(beta as f64);
        let window = |k: i32| -> f64 {
            let r = k as f64 / HALF_LEN as f64;
            bessel_i0((beta as f64) * (1.0 - r * r).max(0.0).sqrt()) / i0_beta
        };
        let mut odd = [0.0_f64; 4];
        for (i, k) in [1_i32, 3, 5, 7].into_iter().enumerate() {
            odd[i] = ideal(k) * window(k);
        }
        let sum_odd: f64 = odd.iter().sum();
        // Normalize so h[7] + 2 * sum(odd) = 1 with h[7] = 0.5.
        let scale = if sum_odd.abs() > 1.0e-12 { 0.25 / sum_odd } else { 1.0 };
        Self {
            c1: (odd[0] * scale) as f32,
            c3: (odd[1] * scale) as f32,
            c5: (odd[2] * scale) as f32,
            c7: (odd[3] * scale) as f32,
        }
    }
}

/// Modified Bessel function of the first kind, order 0 (power series).
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let half_x = x * 0.5;
    for k in 1..40 {
        term *= (half_x / k as f64) * (half_x / k as f64);
        sum += term;
        if term < 1.0e-16 * sum {
            break;
        }
    }
    sum
}

/// 2x half-band interpolator. For input sample `x[n]` it returns the output
/// pair `(y[2n], y[2n+1])` of the zero-stuffed + filtered signal:
/// - `y[2n]` is the midpoint interpolation centred at `n − 3.5`;
/// - `y[2n+1]` is the delayed original sample `x[n − 3]` (half-band property).
/// History: `hist[0] = x[n]`, `hist[1] = x[n-1]`, … `hist[7] = x[n-7]`.
#[derive(Clone, Copy)]
struct HalfBandUp {
    hist: [f32; 8],
    c: Coeffs,
}

impl HalfBandUp {
    fn new(c: Coeffs) -> Self {
        Self { hist: [0.0; 8], c }
    }

    fn reset(&mut self) {
        self.hist = [0.0; 8];
    }

    #[inline]
    fn process(&mut self, x: f32) -> (f32, f32) {
        self.hist.copy_within(0..7, 1);
        self.hist[0] = x;
        let h = &self.hist;
        let c = &self.c;
        // Unity DC gain: 2·(c1+c3+c5+c7)·2 = 1.
        let interp = 2.0
            * (c.c7 * (h[0] + h[7])
                + c.c5 * (h[1] + h[6])
                + c.c3 * (h[2] + h[5])
                + c.c1 * (h[3] + h[4]));
        (interp, h[3])
    }
}

/// 2x half-band decimator: consumes two consecutive full-rate samples and
/// returns one base-rate sample (filter delay 7 full-rate samples).
#[derive(Clone, Copy)]
struct HalfBandDown {
    hist: [f32; 15],
    c: Coeffs,
}

impl HalfBandDown {
    fn new(c: Coeffs) -> Self {
        Self { hist: [0.0; 15], c }
    }

    fn reset(&mut self) {
        self.hist = [0.0; 15];
    }

    #[inline]
    fn process(&mut self, a: f32, b: f32) -> f32 {
        self.hist.copy_within(0..13, 2);
        self.hist[1] = a;
        self.hist[0] = b;
        let d = &self.hist;
        let c = &self.c;
        // Evaluate at the odd sample index (delay 7): d[7] is the centre tap.
        0.5 * d[7]
            + c.c1 * (d[8] + d[6])
            + c.c3 * (d[10] + d[4])
            + c.c5 * (d[12] + d[2])
            + c.c7 * (d[14] + d[0])
    }
}

/// Cascade half-band oversampler. `factor` is clamped to 1, 2, 4 or 8.
pub struct Oversampler {
    stages: usize,
    up: [HalfBandUp; STAGES_MAX],
    down: [HalfBandDown; STAGES_MAX],
    factor: usize,
}

impl Oversampler {
    #[must_use]
    pub fn new(factor: u8) -> Self {
        let factor = match factor {
            0 | 1 => 1,
            2 => 2,
            3 | 4 => 4,
            _ => 8,
        };
        let stages = match factor {
            1 => 0,
            2 => 1,
            4 => 2,
            _ => 3,
        };
        let c = Coeffs::design(8.0);
        Self {
            stages,
            up: [HalfBandUp::new(c); STAGES_MAX],
            down: [HalfBandDown::new(c); STAGES_MAX],
            factor,
        }
    }

    #[must_use]
    pub fn factor(&self) -> usize {
        self.factor
    }

    pub fn reset(&mut self) {
        for s in &mut self.up[..self.stages] {
            s.reset();
        }
        for s in &mut self.down[..self.stages] {
            s.reset();
        }
    }

    /// Process one sample through upsample -> `f` -> downsample.
    #[inline]
    pub fn process_sample(&mut self, x: f32, mut f: impl FnMut(f32) -> f32) -> f32 {
        if self.stages == 0 {
            return f(x);
        }
        let mut buf = [0.0_f32; 1 << STAGES_MAX];
        let mut n = 1usize;
        buf[0] = x;

        for stage in 0..self.stages {
            let mut tmp = [0.0_f32; 1 << STAGES_MAX];
            for i in 0..n {
                let (a, b) = self.up[stage].process(buf[i]);
                tmp[2 * i] = a;
                tmp[2 * i + 1] = b;
            }
            buf = tmp;
            n *= 2;
        }

        for v in &mut buf[..n] {
            *v = f(*v);
        }

        for stage in (0..self.stages).rev() {
            let mut tmp = [0.0_f32; 1 << STAGES_MAX];
            for i in 0..n / 2 {
                tmp[i] = self.down[stage].process(buf[2 * i], buf[2 * i + 1]);
            }
            buf = tmp;
            n /= 2;
        }
        buf[0]
    }

    /// Process a block in place (mono). Uses `process_sample` per frame.
    pub fn process_block(&mut self, samples: &mut [f32], mut f: impl FnMut(f32) -> f32) {
        for s in samples {
            *s = self.process_sample(*s, &mut f);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(n: usize, sr: f32, hz: f32) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / sr).sin() * 0.5).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn tone_mag(x: &[f32], sr: f32, hz: f32) -> f32 {
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        for (i, &v) in x.iter().enumerate() {
            let ph = 2.0 * std::f64::consts::PI * hz as f64 * i as f64 / sr as f64;
            re += v as f64 * ph.cos();
            im -= v as f64 * ph.sin();
        }
        2.0 * ((re * re + im * im).sqrt() / x.len() as f64) as f32
    }

    #[test]
    fn identity_preserves_rms_for_all_factors() {
        let sr = 48_000.0;
        let input = sine(24_000, sr, 1_000.0);
        let want = rms(&input[12_000..]);
        for factor in [1_u8, 2, 4, 8] {
            let mut os = Oversampler::new(factor);
            let out: Vec<f32> = input.iter().map(|&x| os.process_sample(x, |v| v)).collect();
            let got = rms(&out[12_000..]);
            assert!((got - want).abs() / want < 0.02, "factor {factor}: got {got}, want {want}");
        }
    }

    #[test]
    fn identity_preserves_dc() {
        let mut os = Oversampler::new(4);
        let mut last = 0.0;
        for _ in 0..4_000 {
            last = os.process_sample(0.25, |v| v);
        }
        assert!((last - 0.25).abs() < 1.0e-3, "dc={last}");
    }

    #[test]
    fn oversampling_reduces_inband_aliasing() {
        // 7 kHz at 48 kHz: 7th harmonic (49 kHz) folds to 1 kHz in naive processing.
        let sr = 48_000.0;
        let input = sine(24_000, sr, 7_000.0);
        let shape = |v: f32| (v * 8.0).tanh();
        let naive: Vec<f32> = input.iter().map(|&x| shape(x)).collect();
        let mut os = Oversampler::new(4);
        let over: Vec<f32> = input.iter().map(|&x| os.process_sample(x, shape)).collect();
        let alias_naive = tone_mag(&naive[8_000..], sr, 1_000.0);
        let alias_over = tone_mag(&over[8_000..], sr, 1_000.0);
        assert!(
            alias_over < alias_naive * 0.5,
            "alias not reduced: naive={alias_naive}, oversampled={alias_over}"
        );
    }
}
