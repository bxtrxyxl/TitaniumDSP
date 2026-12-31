# khs-air — reverse-engineering notes (Air.T)

Reference: `C:\Program Files\Common Files\VST3\Slate Digital\Fresh Air.vst3`, measured
black-box through `tools/analyzer/freshair_refs.py` (pedalboard VST3 host, 48 kHz, raw
parameter strings such as `"@1.0"`). Snapshots live in
`tools/analyzer/references/fresh-air/` (`params.json`, `static.json`, `behavior.json`)
and are regenerated with `python tools/analyzer/freshair_refs.py [all|params|static|behavior]`.

Official product page (control set only): <https://slatedigital.com/fresh-air/>
(checked 2026-12-31). Fresh Air is a two-band high-frequency exciter ("Mid Air" and
"High Air" knobs plus an output "Trim"); it is known as a dynamic high-shelf enhancer.
No algorithm details are published; everything below is measured.

## Controls and mapping

| Reference control | Kind | Raw range | Model parameter | Mapping |
|---|---|---|---|---|
| Mid Air | float | 0..1 (default 0) | `Mid Air` 0..100 % | `knob = plain / 100` |
| High Air | float | 0..1 (default 0) | `High Air` 0..100 % | `knob = plain / 100` |
| Trim | float | 0..1 (default 1) | `Trim` -12..0 dB | reference `raw` ≡ model dB: `raw = (db + 12) / 12`; gain `10^(db/20)` relative to trim = 0 dB |
| Bypass | bool | 0/1 | `Bypass` | bit-exact passthrough (measured max abs diff 0.0) |
| MIDI | int | 0 | — | inert (no audio effect, no modulation) |

Reported latency is 0. The model exposes Trim directly in dB (-12..0, default 0, the
reference default raw 1.0 shows "0.0 dB"); the measured trim line is
`db = 12 * raw - 11.9794` relative to the input, i.e. the reference's untrimmed path
already carries a fixed +0.0206 dB (`G0_BASE = 1.0023749`).

All three floats use AURA `smooth = "exp(20)"` (20 ms one-pole), which replaces the
reference's parameter ramp (one process block, ≈170.7 ms at 8192 samples).

## Static response (48 kHz, knobs = 1, low level)

At low level the reference is linear (THD ≈ -130 dB). For each band `b` the measured
64-tap kernel is rank-1 in the knob:

```
k_b(knob) = G0_b(knob) * delta + a_b(knob) * E1_b
```

- `E1_MID`, `E1_HIGH`: fixed 64-tap zero-sum shapes (`static.json` `e1`,
  rank-1 fit residual < 2e-7).
- `G0_b`, `a_b`: DC gain and air amount on a 17-point knob grid (0, 1/16, ..., 1),
  reproduced in `src/kernels.rs`; interpolated with Catmull-Rom (end points clamped).
- Cross-band: the two bands are independent and additive; with
  `base = G0_mid(k_m) + G0_high(k_h) - G0_BASE` the static path is

```
y = G_trim * (base * x + g_mid * a_mid * E1_mid(x) + g_high * a_high * E1_high(x))
```

Measured cross-band residual relative to the output RMS: 9.1e-6; `g0_zero = 1.002375`.

## Dynamics (detector)

Sidechain per channel: `d_b = E1_b(x) / Hmag_b`, where
`Hmag_mid = |E1_mid(12 kHz)| = 3.63706`, `Hmag_high = |E1_high(12 kHz)| = 11.30083`
(48 kHz constants, also used at other rates). Stereo link is a per-sample MAX of
`|d_b|` across channels; mono uses the single channel.

Gain is `g = 2^(-rs * ln(10)/20/ln(2))` (dB-domain gain reduction, `rs` in dB).

- **Mid** (measured with a 12 kHz probe): peak follower on `u = |d_mid|`
  (`env += (u-env)*c_a` if `u > env`, else `* c_r`), `tau_a = 5.6953125e-6 s`,
  `tau_r = 0.07 s`; calibration `cn = 0.9552331` (steady peak follower for a unit
  sine). Level `L = 20 log10(max(env/cn, 1e-9))` dB; target reduction
  `rt = 0.7521059 * max(0, L + 29.46)`; `rs` follows `rt` in dB with
  `tau_att = 5.6953125e-6 s`, `tau_rel = 0.0468 s`.
- **High**: RMS detector on `u^2` with one-pole `tau = 0.008858 s` (attack = release),
  `cn = 1/sqrt(2)`, `L = 20 log10(max(sqrt(env)/cn, 1e-9))`; target reduction
  `rt = 0.75 * max(0, L + 37.85) + 0.188 * max(0, L - T2(k_high))`; `rs` follows in dB
  with `tau_att = 0.003277 s`, `tau_rel = 0.118104 s`. The second knee `T2` depends on
  the High Air knob (piecewise linear in dB between the measured knots):
  `(0.125, -8.05) (0.25, -8.05) (0.375, -13.75) (0.5, -20.85) (0.625, -27.25)
  (0.75, -33.2) (0.875, -38.75) (1.0, -44.0)`; below 0.125 it stays at -8.05 dB.

Mid gain reduction does not depend on the Mid Air knob (measured), but the mid
filter path is still scaled by `a_mid(k)`; the high gain reduction and its `T2` knee
depend on the High Air knob.

## Other sample rates

The reference keeps the DC gain `G0` and the air response magnitude at
44.1 kHz and 96 kHz close to 48 kHz (measured in `static.json` `sr_other`, 7
frequencies 1..20 kHz). Host-rate kernels are fitted offline by least squares to the
complex 48 kHz E1 DTFT over `f in [0, min(24 kHz, SR/2)]` on a 700-point grid, tap
count `round(64 * SR / 48000)`, and forced zero-sum. Fits exist for 8, 11.025, 16,
22.05, 32, 44.1, 64, 88.2, 96, 128, 176.4 and 192 kHz (`SR_KERNELS`). Agreement with
the measured 44.1 kHz reference magnitudes: mid max 0.054 (of ≈3.6), high max 0.356
(of ≈12.3, ~3 %); at 96 kHz: mid 0.021, high 0.422 (~3.5 %). The reference itself
independently designs its filters at each rate; below 44.1 kHz no reference
measurement exists and the fit is approximate near Nyquist (no error signal, only the
48 kHz shape is matched). Unknown sample rates use the nearest tabulated kernel.

## Bypass and silence

- Bypass copies input to output bit-exactly (mono and stereo), advances the three
  parameter smoothers by the block length and leaves the filter history and detectors
  untouched (so un-bypassing resumes with the pre-bypass state).
- Silence: the measured FIR tail after a hard stop vanishes within 64 taps (reference:
  51 samples above 1e-8, max after 64 taps 1.23e-10, first-tap tail peak 0.0657).
  When a block's raw input peak is below 1e-20 the model processes the first `taps`
  samples with the full DSP (flushes the FIR tail, keeps detector trajectories exact),
  then runs detector-only steps with zero input for the remaining samples and writes
  exact zeros.

## Approximations and known deviations

- Parameter smoothing: AURA `exp(20)` versus the reference's one-block ramp; steady
  results are identical, transients differ during knob changes.
- Sidechain shape: the model uses `E1 / |H_E1(12 kHz)|`, so the high-band knee around
  3 kHz is crossed slightly earlier than in the reference (`w_sweep` high at 3 kHz
  differs by up to 0.077 in projection gain; all other sweep points agree within 0.01).
- Hold at very low high-band amplitude: the model stays 0.31 dB below the reference
  around amp 0.012 (`steady` high max diff 0.032), ≤ 0.017 elsewhere on the curve.
- Step/probe trajectories agree within 0.06 (max) / 0.04 (RMS).
- Non-48 kHz kernels are LS fits, not a recovered reference algorithm.

## Tests (`src/lib.rs`, against `tools/analyzer/references/fresh-air/`)

- `static_tables_match_snapshot`, `kgrid9_kernels_match_reference`,
  `static_curves_match_snapshot`, `other_sr_kernels_match_snapshot`: snapshot tables,
  kernels on the 9-point grid (< 2e-6 per tap), dynamics constants, T2 knots, and
  44.1/96 kHz response magnitudes (mid < 0.08, high < 0.60 absolute).
- `trim_table_matches_reference`: 7-point trim table within 0.05 dB.
- `bypass_is_bit_exact_and_matches_reference`: bit-exact mono/stereo bypass.
- `steady_curves_match_reference`: 16 amplitudes 0.012..0.9 at 12 kHz, projection
  gain mid within 0.012, high within 0.05.
- `knob_half_curves_match_reference`: 6 amplitudes at knob 0.5, within 0.012.
- `step_trajectories_match_reference`: 4 step scenarios (win 64, hops 8/32), max
  diff < 0.10, RMS < 0.06.
- `probe28_matches_reference`: 28-tone probe sequence, max < 0.09, RMS < 0.04.
- `stereo_link_matches_reference`: L/R/both masker and mono within 0.01.
- `w_sweep_matches_reference`: masker sweep 200 Hz..12 kHz, mid < 0.012, high < 0.12.
- `silence_tail_matches_reference`, `silence_fast_path_matches_full_processing`:
  tail length/peak/decay and fast-path equivalence (`< 1e-9`, exact zeros).
- `parameter_smoothing_ramps`: smoother ramps in and converges.

## Files

- `src/kernels.rs`: E1 shapes, G0/A tables (17 points), host-rate LS kernels.
- `src/lib.rs`: AURA params, DSP, editor glue (Slint 620×286), tests.
- `ui/main.slint`: Ghost Precision editor (Mid Air / High Air / Trim encoders,
  bypass toggle, settings overlay with UI scale 75/100/125 %).
