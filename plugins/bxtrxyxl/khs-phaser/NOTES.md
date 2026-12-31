# khs-phaser — reverse-engineering notes (Phaser.T)

Reference: installed `kHs Phaser.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, impulse / single-tone probes at raw parameter
values). Docs checked: https://kilohearts.com/docs/snapins (kHs Phaser, accessed 2026-12-31).
Snapshots in `tools/analyzer/references/khs-phaser/` — regenerate with
`tools/analyzer/phaser_refs.py all`.
All probes place the impulse at t >= 1 s, so the reference's cold-start ramp is out of the way
(it is not modelled, see Limitations).

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Bypass | on/off | off | exact passthrough |
| Order | 1..7 | 3 | number of cascaded RBJ all-pass sections |
| Cutoff | 40..10000 Hz (log) | 500 Hz | LFO centre frequency |
| Depth | 0..100 % | 50 % | log-frequency LFO swing `0.027608 * depth` (ln units, +/-) |
| Rate | 0.05..6 Hz (log) | 0.6 Hz | LFO cycles per second |
| Spread | 0..100 % | 50 % | right-channel LFO lead `1.8 deg * spread` |
| Mix | 0..100 % | 100 % | `(1 - m/2) * x + (m/2) * AP^N(x)`, `m = mix / 100` |

All parameters are continuous in StudioBundle; the reference exposes coarse display grids
(`params.json.valid_values`), so snapshots set exact values through raw CLAP values.

## Signal model (static.json)

Each stage is the RBJ 2nd-order all-pass with `Q = 1/sqrt(2)`:

```
w0 = 2*pi*fc/SR, alpha = sin(w0)/sqrt(2)
c0 = (1 - alpha)/(1 + alpha), c1 = -2*cos(w0)/(1 + alpha)
y[n] = c0*x[n] + c1*x[n-1] + x[n-2] - c1*y[n-1] - c0*y[n-2]
```

`order` stages are cascaded; the output is `(1 - m/2) * x + (m/2) * AP^N(x)`, so at mix 100 the
wet path is a 50/50 all-pass mix (notch at `fc` for odd orders, unity for even orders) and the
first-tap wet gain is `h0 = 1/(1 + alpha)`. No latency (impulse at index 0).

Static snapshot rows (20): order 1..7 at cutoff 500 Hz, order 1 cutoff sweep 40..10000 Hz,
mix 0/25/50/75 at order 3 (plus order 3 mix 50 at cutoff 500), order 7 cutoff 2000 Hz mix 100;
all with depth 0. Model vs reference:

- impulse head `h[0..24]`: worst |diff| 6.1e-7
- complex response at 22 log-spaced frequencies 10 Hz..23 kHz: worst error 8.2e-4 (test
  tolerance 2e-3 for |H| > 0.05; the notch rows of odd orders have |H| ~ 1e-6 and are covered
  by the impulse-head check instead)

## LFO (`lfo.json`)

Triangle in log-frequency, trough at t = 0, peak half a cycle later:

```
p = frac(rate * t),  T = (p < 0.5) ? 4p - 1 : 3 - 4p
fc = min(cutoff * exp(0.027608 * depth * T), 0.49 * SR)
```

- `cycle` (cutoff 500, depth 50, rate 0.6): `fc` at 24 points fits `A = 0.027608 * 50 = 1.38040`
  (theoretical 4*ln2/100 would be 1.38629; the reference is 0.42 % narrower), phase offset
  0.00 deg, worst relative error 3.95e-4, linear-triangle residual < 1e-3.
- `depth_sweep` 10/25/50/75/100 %: amplitude scales linearly (0.27608 / 0.69021 / 1.38042 /
  2.07063 / 2.76086 ln units), worst fc error < 5e-3 relative (measured ~1e-3), fit phase 0.
- `spread_sweep` 25/50/75/100 %: left channel unchanged; right channel leads by
  `1.8 deg * spread` (25 -> +45 deg, 50 -> +90 deg, 75 -> +135 deg, 100 -> +180 deg i.e.
  inversion); same amplitude. Test tolerance 1.5 deg on the lead, 5e-3 relative on `fc`.
- `rate_sweep` 0.2/1/2/6 Hz: amplitude and triangular shape identical, worst relative fc error
  < 5e-3 and fit residual < 6e-3. The absolute LFO phase measured by the snapshot shifts with
  rate because the reference's cold-start rate ramp is phase-integrating (`phase_deg` in the
  snapshot: +10, -13.25, -51, -43 deg); that offset is a host-start artifact, not modelled.
  Our plugin keeps a continuous f64 phase accumulator, so after a normal load the phase is
  always `rate * t` and automation of rate is phase-continuous (rate smoother 75 ms).
- `clamps`: high side clamps at exactly `0.49 * SR` (23520 Hz at 48 kHz; cutoff 10000 depth 100
  reaches it on the positive half-cycle), test tolerance 5e-3 relative; low side has no clamp
  (cutoff 40 depth 100 reaches 2.53 Hz), tolerance 1.5e-2 relative.

## Behaviour (`behavior.json`)

- Bypass: bit-exact passthrough (reference `delta_err` 0.0, non-delta 0.0; ours < 1e-7).
- Mix 0: exact dry passthrough (reference `h_l = [1, 0, ...]`; ours < 1e-7).
- Digital silence: output exactly 0.0; the LFO still free-runs with t (reference `silence_lfo`:
  fc measured at impulse positions 1.0..2.39 s matches the model at each t). Our auto-bypass
  flushes the all-pass states to zero but keeps advancing phase and smoothers every sample.
- Channels are independent: left impulse with silent right gives right output 0 (reference and
  ours < 1e-7), and left-channel impulse response equals the mono response.
- Spread 0: left == right exactly (diff 0.0 reference, < 1e-7 ours).
- Spread 50 at default order 3/cut 500: `h_l = [0.765167, -0.335095, ...]` matches within 5e-3.

## Smoothing / edge cases

- Cutoff (20 ms log-domain smoother) and depth/mix/spread (20 ms exponential); rate 75 ms —
  `smooth="log(20)"`, `"exp(20)"`, `"log(75)"`.
- Order is a stepped `IntParam` (1..7); unused stage states are cleared when order drops.
- Audible zipper check: mix stepped 0 -> 100 over a 1 kHz tone starts near dry and settles to
  wet in ~8 ms, no jump on the first sample (`parameters_smooth_without_zipper` test).
- Block-size invariance: split processing equals single-block processing within 1e-6.

## Known limitations / approximations

1. **Reference cold start**: loading the reference instantiates a short fade/rate ramp that
   phase-shifts the LFO for non-default rates (see `rate_sweep.phase_deg`); not modelled.
2. **Coarse reference grid**: the reference rounds displayed values; our continuous ranges can
   land between its grid rows, so snapshots drive exact raw values.
3. **Upper clamp**: implemented as `0.49 * SR`; at other sample rates the clamp follows SR while
   coefficient recomputation stays per sample.
4. **Above 10 kHz**: filter is evaluated per sample with the reference's `Q = 1/sqrt(2)` and
   matches to < 1e-6 at 23 kHz; no extra top-end taper is modelled.

## UI

Ghost Precision OLED, 620x286 (`ui/main.slint`): OledTopBar (title "Phaser.T", subtitle
"ALLPASS PHASER", BYPASS toggle, settings gear), ORDER panel with OledSegmented 1..7 and hint
line, five OledEncoders (CUTOFF 40..10000 Hz, DEPTH 0..100 %, RATE 0.05..6 Hz, SPREAD 0..100 %,
MIX 0..100 %). Bypass dims the body to 0.35 (200 ms). Settings overlay shows author bxtrxyxl,
version 0.1.0, description and UI SCALE 75/100/125 % (`LxSlintEditor::new_with_zoom` + `UiZoom`
+ `apply_ui_zoom`).
