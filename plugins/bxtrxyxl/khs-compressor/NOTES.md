# khs-compressor — reverse-engineering notes (Compressor.T)

Reference: installed `kHs Compressor.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, DC step / sine / burst probes at raw parameter
values). Docs checked: https://kilohearts.com/docs/snapins (kHs Compressor, accessed 2026-12-31).
Snapshots in `tools/analyzer/references/khs-compressor/` — regenerate with
`tools/analyzer/compressor_refs.py [static|modes|dynamics|bursts]`.
All probes use a 0.5–0.8 s pre-roll (the reference has a cold-start gain ramp that is not modelled).

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Bypass | on/off | off | dry passthrough |
| Attack | 1…500 ms | 23 ms | gain portamento attack (mode-specific, see below) |
| Release | 1…500 ms | 23 ms | gain portamento release (mode-specific, see below) |
| Mode | RMS / Peak / Fast | Peak | detector law + smoother constants |
| Ratio | 1.0:1…29.9:1, `Inf:1` | 2:1 | `slope = 1 / ratio − 1`, `Inf:1` → `−1` |
| Threshold | −40…+6 dB | −6 dB | gain computer; the reference snaps it to a 0.03 dB stream (−6 → −6.01) |
| Makeup | 0…100 % | 0 % | `makeup_dB = 0.01 · makeup · slope · threshold_dB` |

Reference metadata: ratio `'Inf:1'` is the valid string for infinite ratio (slope −1); ratio
1.0…29.9 snaps to 0.1 steps rendered as `'x.y:1'`. Latency is 0 samples in every mode
(impulse offset 0). Stereo-linked: detector on `max(|L|, |R|)`, identical gain on both channels,
no bleed into a silent channel.

## Model

Everything is computed in the gain-dB domain (`GAIN_dB = slope · (LEVEL_dB − threshold)`,
clamped to 0 below threshold); the output is `x · 10^(GAIN_dB/20)`, plus the makeup gain.
`target` uses the detector level; `g1` follows `target` with an asymmetric one-pole smoother.

| Mode | Detector | Gain portamento |
| --- | --- | --- |
| Peak | one-pole on `max(|L|, |R|)`, attack 2.75 ms, release 72.24 ms | attack `1.747 · A` ms, release `0.555 + 1.244 · R` ms |
| Fast | same follower, attack instant (coefficient 1), release 72.4 ms | attack `1.208 · A^1.099` ms, release `3.133 + 1.183 · R` ms |
| RMS | one-pole on `max(|L|, |R|)²` with a fixed 71 ms window, level `10·log10` | single stage, attack `0.5 + 1.65 · A` ms, release `1.25 + 1.26 · R` ms |

(A = attack ms, R = release ms; all smoothers clamp τ ≥ 0.02 ms; silent blocks decay the
detector and `g1` toward 0 with the release constants and skip the per-sample loop.)

Why these values: the DC step responses (`dynamics.json`, ratio 29.9, threshold −6 dB) uniquely
pin the detector + smoother split — the peak detector averages the rectified waveform over its
release, which also reproduces the waveform-dependent static compression (`modes.json`).

## Measured behaviour

- Static (`static.json`, 1 kHz sine, threshold −6 dB snapped to −6.01 by the reference): gain 0 dB
  below threshold (amps 0.1–0.5), then per ratio (amp 1.0):
  −1.5 ratio −1.7768; 2:1 −2.665; 4:1 −3.9976; 10:1 −4.7971; 20:1 −5.0638; 29.9:1 −5.1518;
  `Inf:1` −5.33 dB (model: slope · (0 − (−6)) = −5.799 at ratio 29.9, −6.0 at Inf:1; the test
  compares at ratio 30 → slope −1 and allows 0.10 dB).
- Makeup (`makeup_steps` 0/25/50/100 %, ratio 4, amp 1.0): −3.9976 / −2.8715 / −1.7453 / +0.5069 dB —
  +1.125 dB per 25 %, matched to 0.004 dB by `makeup_dB = 0.01 · makeup · slope · thr`
  (0.01 · 100 · (−0.75) · (−6) = +4.5 dB at 100 %). Below threshold (thr +6, amp 0.1, makeup 100 %)
  the ratios 2 / 4 / 10 / 29.9 give −3.0 / −4.5 / −5.4 / −5.7993 dB: the auto-makeup is a function
  of threshold and ratio only and applies to the whole signal, even when no compression occurs.
- Threshold scan (ratio 4, amp 1.0, thr −20/−12/−6/−3/0): −14.4855 / −8.4825 / −3.9976 / −1.7551 /
  −0.0004 dB → slope · (20log10(0.9255) − thr) with slope −0.75 (threshold snapped by the reference).
- Waveform effective levels `L` at ratio 2, threshold −6 dB (`modes.json`, gain = −0.5·(20log10 L + 6)):
  | waveform | Peak L | Fast L | RMS L |
  | --- | --- | --- | --- |
  | sine 1 kHz | 0.9258 | 0.9994 | 0.7076 |
  | sine 100 Hz | 0.9264 | 0.9894 | 0.7075 |
  | sine 20 Hz | 0.9151 | 0.9507 | 0.7061 |
  | tri 1 kHz / 100 Hz | 0.8342 / 0.8335 | 0.9990 / 0.9838 | 0.5787 / 0.5777 |
  | square 1 kHz | 1.0006 | 1.0006 | 1.0005 |
  | saw 1 kHz | 0.8342 | 0.9972 | 0.5780 |
  | half-rect 1 kHz | 0.8315 | 0.9961 | 0.5012 |
  | pulse 10 % / 50 % | 0.7471 / 0.9625 | 0.9951 / 0.9990 | 0.5012 / 0.7078 |
  | 0.3 + 0.7 sin | 0.8752 | 0.9972 | 0.5792 |
  | 0.5/0.5 1k+1.5k | 0.7897 | 0.9475 | 0.5012 |
  | 0.5/0.5 1k+3k | 0.6962 | 0.7662 | 0.5012 |
  | 0.5/0.5 1k+1.25k | 0.7832 | 0.9702 | 0.5015 |
  Peak averages the rectified wave (4/100-style follower); Fast tracks the peak envelope;
  RMS is exact true RMS (steady values 0.7071 / 0.5774 / 1.0).
- DC step dynamics (`dynamics.json`, 0.3 → 1.0 attack and 1.0 → 0.3 release, ratio 29.9,
  threshold −6 dB, 5–800 ms): fitted with the table above. Fit residuals: Peak ≤ 0.10 dB,
  RMS ≤ 0.08 dB, Fast ≤ 0.14 dB; `Fast` attack is slightly non-exponential (hence the 1.099
  power), `Peak` attack on DC is `1.747·A` with 2.75 ms detector; `RMS` is a single 71 ms
  RMS window + single smoother (the earlier two-stage cascade idea was a worse local fit).
- Bursts (`bursts.json`, 5/20/50 ms 1 kHz sine): Peak −0.025 / −0.670 / −2.981 dB; Fast
  −4.437 / −4.471 / −4.488 dB (instant detector, already compressed); RMS 0 dB up to 50 ms.
- Single-sample impulse (amp 1.0, ratio 4, attack 1 ms, `comp_impulse` probe): reference Peak and
  RMS pass at 0 dB (their detectors cannot react in one sample); Fast passes at 0.99969
  (−0.0005 dB). The model matches Peak/RMS exactly; in Fast the instant detector moves the gain
  smoother by ~0.08 dB on the impulse sample (`1.208 ms` attack at attack 1) — a documented
  approximation for isolated single-sample spikes (bursts are within 0.12 dB).

## Test tolerances (`src/lib.rs`)

| Test | Reference file | Tolerance |
| --- | --- | --- |
| static curve, ratio / threshold scan | static.json | 0.08 / 0.10 / 0.12 dB |
| makeup above and below threshold | static.json | 0.08 dB |
| waveform modes (14 waveforms × 3 modes) | modes.json | 0.08 dB |
| DC steps (19 cases × 8 times) | dynamics.json | 0.20 dB Peak, 0.20 RMS, 0.30 Fast |
| bursts (3 durations × 3 modes) | bursts.json | 0.12 dB |
| stereo link (L 1.0 / R 0.3, and L-only) | static.json | 0.08 dB, R bleed < 1e-6 |
| sample rate 44.1 / 96 kHz | static.json | 0.12 dB |

## Known approximations

- The exact detector/gain-smoothed topology of kHs is not published; constants are black-box fits
  to the DC-step and waveform data. `Fast`'s attack curve is mildly non-exponential (power-law fit);
  `Peak`'s follower under-reads a steady 1 kHz sine to 0.9255 by design of the 2.75/72.24 ms
  follower — only ~0.04 dB error on all 14 waveforms.
- The reference quantizes threshold to 0.03 dB (−6 → −6.01); the model uses the plain dB value
  (≤ 0.01 dB effect at ratio 30).
- Cold start: the reference has a ~170 ms gain ramp on first audio after load; not modelled
  (probes pre-roll ≥ 0.5 s).
- Parameter smoothing uses AURA's `exp(20)` smoothers, so rapid automation is smoother than the
  reference's internal steps.
- Observed extreme corners (e.g. attack 500 ms with release 1 ms, sustained DC release) are
  within ~0.3 dB of the reference; the tests only assert the measured snapshot points above.
