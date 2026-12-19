//! Stereo utilities: M/S width / mid gain / balance pan.

/// Encode L/R into mid/side (`M = (L+R)/2`, `S = (L-R)/2`).
#[inline]
pub fn ms_encode(l: f32, r: f32) -> (f32, f32) {
    ((l + r) * 0.5, (l - r) * 0.5)
}

/// Decode mid/side into L/R.
#[inline]
pub fn ms_decode(m: f32, s: f32) -> (f32, f32) {
    (m + s, m - s)
}

/// Balance pan in `[-1, 1]` (`0` = unity both channels, `-1` = hard left, `+1` = hard right).
/// Equal-power law on the attenuated side.
#[inline]
pub fn pan_balance(l: f32, r: f32, pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0);
    let angle = (p + 1.0) * 0.25 * std::f32::consts::PI; // 0..pi/2
    let gl = angle.cos() * std::f32::consts::SQRT_2;
    let gr = angle.sin() * std::f32::consts::SQRT_2;
    (l * gl, r * gr)
}

/// M/S stereo shaping: `width` = 1.0 keeps stereo, 0.0 = mono; `mid` = linear gain on M;
/// `pan` balance in `[-1, 1]`.
#[inline]
pub fn width_mid_pan(l: f32, r: f32, width: f32, mid: f32, pan: f32) -> (f32, f32) {
    let (m, s) = ms_encode(l, r);
    let (l2, r2) = ms_decode(m * mid, s * width);
    pan_balance(l2, r2, pan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_zero_sums_to_mono() {
        let (l, r) = width_mid_pan(0.8, -0.2, 0.0, 1.0, 0.0);
        assert!((l - r).abs() < 1.0e-6);
        assert!((l - 0.3).abs() < 1.0e-6);
    }

    #[test]
    fn width_one_mid_one_pan_center_is_unity() {
        let (l, r) = width_mid_pan(0.4, -0.1, 1.0, 1.0, 0.0);
        assert!((l - 0.4).abs() < 1.0e-6);
        assert!((r + 0.1).abs() < 1.0e-6);
    }

    #[test]
    fn pan_hard_left_silences_right() {
        // Equal-power balance: the surviving side is boosted by √2 at the extreme
        // (matches the kHs Stereo reference: 0.25 → 0.3536 at 100 % L).
        let (l, r) = pan_balance(0.5, 0.5, -1.0);
        assert!((l - 0.5 * std::f32::consts::SQRT_2).abs() < 1.0e-5);
        assert!(r.abs() < 1.0e-5);
        // Center is unity on both sides.
        let (l, r) = pan_balance(0.4, -0.1, 0.0);
        assert!((l - 0.4).abs() < 1.0e-6);
        assert!((r + 0.1).abs() < 1.0e-6);
    }
}
