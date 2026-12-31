# khs-chorus — reverse-engineering notes (Chorus.T)

Reference: installed `kHs Chorus.vst3` (kiloHearts), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, single-impulse probes at raw parameter
values). Docs checked: https://kilohearts.com/docs/snapins (kHs Chorus, accessed 2026-12-31).
Snapshots in `tools/analyzer/references/khs-chorus/` — regenerate with
`tools/analyzer/chorus_refs.py all`.
All probes place the impulse at t >= 1 s (80 000 samples = one 0.6 Hz LFO period), so the
reference's cold-start ramp is out of the way (it is not modelled, see Limitations).

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Bypass | on/off | off | exact passthrough |
| Taps | 2 / 3 | 2 | number of modulated delay voices per channel |
| Delay | 0.5..100 ms (log) | 4 ms | base delay, taps 2: `base = delay`; taps 3: voices at `0, 0.5·delay, delay` |
| Rate | 0.05..10 Hz (log) | 0.6 Hz | LFO cycles per second (`ms = 0.5·200^raw`, `hz = 0.05·200^raw`) |
| Depth | 0.5..100 ms (log) | 4 ms | peak modulation `A = depth/2` ms |
| Spread | 0..100 % | 100 % | taps 2: right LFO phase `π·spread/100`; taps 3: gains only |
| Mix | 0..100 % | 100 % | dry/wet split, see below |

`taps` is a stepped `IntParam` 0/1 (0 → 2 taps, 1 → 3 taps; the reference switches at raw 0.5).
All other parameters are continuous in StudioBundle; the reference exposes display grids, so
snapshots drive exact values through raw CLAP values.

## Signal model (static.json / lfo.json)

Modulated delay per channel with 4-tap Catmull-Rom fractional read:

```
theta(n) = 2*pi*rate*n/SR                 (phase 0 at n = 0; f64 accumulator)
A        = depth/2 * SR/1000              (samples)
base     = delay * SR/1000                (samples)
f        = frac(p), p = n - d(n)
CR(x0,x1,x2,x3) = x1 + 0.5 f (x2 - x0 + f(2x0 - 5x1 + 4x2 - x3 + f(3(x1 - x2) + x3 - x0)))
```

Each channel has its own delay line (channels are independent), the input sample is written
before the delayed read, so a voice with delay `d` samples contributes an echo at
`n = t0 + d` (rounded through CR).

**taps = 2** (`m = mix/100`, `s = spread/100`):

```
dry  = 1 - m/2
wet  = (m/2) * CR_channel(delay)
d_L  = base + 1 + A*(1 + sin(theta))          psi_L = 0
d_R  = base + 1 + A*(1 + sin(theta + pi*s))   psi_R = pi*s
```

At spread 100 the right LFO is inverted (spread 0 → L == R). The `+1` sample and the `+A`
offset are part of the reference: the modulation spans `[delay, delay + depth]` ms.

**taps = 3** (`g = 0.6 * m`):

```
dry = 1 - m
voice A: base 0 ms,   psi  0      , gains L = g      R = g
voice B: base 0.5*delay, psi +120, gains L = g      R = (1-s)*g
voice C: base 1.0*delay, psi -120, gains L = (1-s)*g R = g
d = base_voice + 1 + A*(1 + sin(theta + psi))
out = dry*x + sum(gain_v * CR_v)
```

Unlike taps 2, all three taps 3 voices are modulated relative to their own base by
`A*(1 + sin)` (no extra offset), so the dry signal stays dry and the three echoes sit at
`0, 0.5, 1.0 × delay` (before modulation). Spread only crossfades B/C gains between the
channels.

Model vs reference (snapshot windows of 12 samples around each echo centre):

- Static rows (mix sweeps, spread sweeps, min delay 0.5/0.5, large delays): worst |diff|
  2.54e-4 for base delay <= 20 ms (mix/spread sweeps), 7.41e-4 at delay 20/depth 4 taps 3,
  2.62e-3 at delay 100/depth 4 taps 2 and 1.17e-2 at delay 100/depth 4 taps 3.
  Test tolerances: 2e-3 (base delay < 100 ms), 2e-2 (delay 100 ms rows).
- LFO cycles: `taps2_cycle` (delay 4, depth 4, 16 phases) worst 1.57e-3 (tol 2e-3);
  `spread50_cycle` worst 1.91e-3 (tol 2.5e-3); `delay20_depth4` worst 5.69e-3 (tol 7e-3);
  `depth10` (delay 4, depth 10) worst 7.96e-3 (tol 1e-2); `taps3_delay20_depth4` worst
  1.02e-2 (tol 1.3e-2); `taps3_cycle` worst 3.52e-3 (tol 4.5e-3) except phase 67.5 deg
  (3.99e-2, tol 5e-2) where taps 3 voices A and B land 7 samples apart and their 12-sample
  windows overlap — each window then contains the neighbour echo and sub-0.1-sample timing
  wander of the reference shows up amplified.
- Max delay + max depth (`t2_max_delay`, `t3_max_delay`: delay 100, depth 100): the
  reference's random LFO timing wander reaches ~2 samples here, so sample-exact comparison
  fails (0.22 / 0.52). Tested by window centroid (worst 1.08 samples, tol 1.3) and window
  area (worst 0.012, tol 0.03); the theoretical echo positions and gains still match.

## Behaviour (`behavior.json`)

- Bypass: bit-exact passthrough (reference `delta_err` 0.0, `max_non_delta` 0.0; ours < 1e-7).
- Digital silence: output exactly 0.0; the LFO keeps free-running from t = 0. Our
  auto-bypass flushes to zero output, writes zeros into the delay lines and keeps advancing
  phase and all smoothers.
- Channels are independent: left impulse with silent right gives right output 0 (reference
  and ours < 1e-7); left-channel response equals the stereo response with both channels fed
  (`l_max_diff` 0.0).
- Spread 0: L == R exactly (reference 0.0; ours < 1e-7).
- Mono input: 1-channel buffer accepted (shape [1, N]); response equals stereo L
  (`max_diff_to_default_l` 0.0), differs from stereo R (0.4975); dry sample at t0 = 0.5.
- Linearity: no saturation inside the plugin. taps 2 (spread 0): echo peak/amp =
  0.4426748 for amp 0.25..4, dry = 0.5·amp; taps 3: peak 0.5269064 at amp 1 and
  1.0538129 at amp 2, head (dry/tail) exactly 0 for the first 6 samples (mix 100 → dry 0,
  shortest echo ~200 samples).
- latency 0.

## Approximations / limitations

1. **Reference cold start**: a short fade/rate ramp on load shifts the LFO phase when a
   non-default rate is loaded; treated as a host-start artifact and not modelled. Our rate
   smoother (`log(75)`) gives phase-continuous automation instead.
2. **Reference LFO timing wander**: at large depth/delay the reference's echo positions
   deviate from the exact average curve by random amounts that grow with depth (about
   ±0.05 sample at depth 4, ~0.1 at depth 10, up to +2.1 samples at depth 100; window
   differences 2e-3 / 1.7e-2 / 7.3e-2 / 0.52 respectively). The average curve is exact
   (`d = 7201.8 - 2399.84·sin(θ)` fit at delay 100/depth 100, phase error ~3e-5 rad), and
   the deviation depends on absolute time (not a constant phase offset), most likely from
   the reference quantizing its raw parameter to an internal rate value. It is not
   reproducible and not modelled; our LFO is the exact analytic `theta = 2π·rate·n/SR`.
3. **Coarse reference grid**: snapshots set exact values via raw CLAP values; our continuous
   ranges can land between the reference's display steps.
4. **Buffer size**: delay lines are allocated in `init`/`reset` for
   `200 ms × sample_rate` (max voice delay = 100 ms base + 2·A at depth 100) rounded up to a
   power of two, so the model scales with the host sample rate.

## Smoothing / edge cases

- Delay (log 20 ms), rate (log 75 ms), depth/spread/mix (exp 20 ms) smoothers;
  taps switches instantly (voice gains/wiring only, no state reset).
- Bypass keeps the delay lines and LFO running, output is the exact input.
- Audible zipper check: mix stepped 0 → 100 over a 1 kHz tone starts near dry and settles
  to wet in ~8 ms, no jump on the first sample (`parameters_smooth_without_zipper` test).
- Block-size invariance: split processing equals single-block processing within 1e-6,
  including leading silent blocks that take the auto-bypass path
  (`block_split_matches_single_call`, `silence_auto_bypass_matches_full_render` tests).

## UI

Ghost Precision OLED, 620x286 (`ui/main.slint`): OledTopBar (title "Chorus.T", subtitle
"MODULATED DELAY", BYPASS toggle, settings gear), TAPS panel with OledSegmented ["2", "3"]
and hint line, five OledEncoders (DELAY 0.5..100 ms, RATE 0.05..10 Hz, DEPTH 0.5..100 ms,
SPREAD 0..100 %, MIX 0..100 %). Bypass dims the body to 0.35 (200 ms). Settings overlay
shows author bxtrxyxl, version 0.1.0, description and UI SCALE 75/100/125 %
(`LxSlintEditor::new_with_zoom` + `UiZoom` + `apply_ui_zoom`).
