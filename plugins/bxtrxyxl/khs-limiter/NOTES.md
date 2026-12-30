# khs-limiter — reverse-engineering notes (Limiter.T)

Reference: installed `kHs Limiter.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, impulse / step / burst / sine probes at raw
parameter values). Docs checked: https://kilohearts.com/docs/snapins (kHs Limiter, accessed
2026-12-31). Snapshots in `tools/analyzer/references/khs-limiter/`.

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Input Gain | −20…+20 dB | 0 dB | pre-gain before the detector/limiter (`10^(dB/20)`) |
| Output Gain | −20…+20 dB | 0 dB | post-gain after the limiter |
| Threshold | −20…+6 dB | 0 dB | ceiling `T = 10^(dB/20)` |
| Release | 1…500 ms | 23 ms | exponential release of `A − 1`, half-life = release ms |
| Bypass | on/off | off | dry passthrough |

## Measured behaviour (warm = after 0.5 s pre-roll)

- `harm_thr-6.json` (threshold −6, snapped by the reference to −6.01 dB, release 1 ms):
  amp 0.05 / 0.1 / 0.25 / 0.5 pass at 0 dB gain (fund = amp); amp 0.75 and 1.0 both clamp to
  fund 0.500610 (= −6.010 dB); THD < 0.0001 % (output is a pure scaled sine, THD < −158 dB).
- `harm_thr0.json`: default threshold 0 dB → amp 1.2 clamps to 0.999308 (the reference's
  threshold stream is quantised to 0.03 dB steps, giving a ≤ 0.006 dB bias; our threshold is
  continuous, tolerance 0.006 dB ≈ 2·10⁻³ amplitude).
- `freq_flat.json`: amp 0.01 is flat (0 dB, no phase) 20 Hz…20 kHz below threshold.
- Stereo link: gain reduction follows `max(|L|, |R|)`.
- Latency: the reference reports `round(2 ms · sr) − 1` samples (48 k: 95, 44.1 k: 87,
  96 k: 191). Pedalboard compensates it, so all snapshots below are time-aligned.
- Attack (`warm_aligned.json`, `step_up`, 0.05 → 2.0, release 500): in the aligned view the
  gain reduction `A = x / y` ramps from 1.0 to the target `A_t = 2.0 / T ≈ 3.995` across
  `W = round(2 ms · sr) = 96` samples ending exactly at the step (`s − 95 … s`), with an exact
  smoothstep `p(k/W) = 3x² − 2x³` applied to `A` (not dB, not linear gain). Causal raw-time
  interpretation: output is delayed by `W − 1` samples, the detector target is the sliding
  maximum of `max(1, |x| / T)` over the last `W` raw samples, and the envelope chases it with
  this smoothstep ramp.
- Release (`step_down`, 2.0 → 0.1, release 23): in the aligned view the release starts exactly
  at the step sample (no lookahead on release) and `A − 1` decays geometrically with
  `2^(−t / release)`, i.e. half-life = release ms. Verified for release 1 / 5 / 23 / 50 / 100 /
  200 / 500 ms.
- Steady sine (`sine100_r{1,23,500}`, 100 Hz amp 2.0, threshold −6.01): the envelope holds
  almost constantly at `A ≈ 3.995`, dipping to 3.945 (release 23) / 3.993 (500) / 3.32 (1 ms)
  around the troughs.
- `ir.json` / `burst_r23.json` / `burst_r100.json` were captured without pre-roll and are
  dominated by the reference's power-on artefact: right after instantiation its threshold
  ramps from the 0 dB default to the set value over ~170 ms (e.g. IR peak 0.99 at thr −6
  instead of 0.50). This is an initialisation artefact, not limiter behaviour, and is not
  modelled; the warm traces above replace it (`limiter_warm.py` regenerates them).

## Model accuracy (unit tests in `src/lib.rs`)

| Trace | Tolerance / observed max abs error (`A`) |
| --- | --- |
| `warm_aligned.json` step up | < 0.01 (observed < 0.001) |
| `warm_aligned.json` step down + half-life | < 0.01 (observed < 0.001) |
| `sine100_r500` | < 0.003 (observed ~5·10⁻⁵) |
| `sine100_r23` | < 0.01 (observed ~0.002) |
| `sine100_r1` | < 0.2 (observed ~0.15, extreme corner) |
| static ceiling vs `harm_thr-6/0` | < 2·10⁻³ amplitude |

## Known approximations

- The `sine100_r1` corner (1 ms release) deviates by up to ~4 % of `A` between peaks: the
  reference's very fast release on periodic material is slightly slower than our closed-form
  release-toward-target rule. Default (23 ms) and musical settings (≥ 5 ms) match to < 0.1 %.
- Threshold is continuous in dB; the reference quantises it to 0.03 dB steps (≤ 0.006 dB bias).
- The 170 ms power-on threshold ramp of the reference is not reproduced.
- Release time-smoothing is applied per sample through the AURA smoother (`exp(20)`), while
  the reference updates block-wise; inaudible, within the test tolerances.
