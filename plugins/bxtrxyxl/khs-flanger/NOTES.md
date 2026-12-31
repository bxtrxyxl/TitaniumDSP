# khs-flanger — reverse-engineering notes (Flanger.T)

Reference: installed `kHs Flanger.vst3` (kiloHearts), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, single-impulse probes at raw parameter
values). Docs checked: https://kilohearts.com/docs/snapins (kHs Flanger, accessed 2026-12-31).
Snapshots in `tools/analyzer/references/khs-flanger/` (params, static, lfo, behavior) —
regenerate with `tools/analyzer/flanger_refs.py all`.
All probes place the impulse at warm t0 >= 48 000 (rate 0.3 Hz, period 160 000), so the
reference's cold-start phase ramp is out of the way (not modelled, see Limitations).

## Parameters

| UI | Range | Default | Model (display value) |
| --- | --- | --- | --- |
| Bypass | on/off | off | exact passthrough delayed by 32 samples |
| Delay | 0.1..10 ms (log) | 1.0 ms | base delay `D = delay·SR/1000 − 1` samples |
| Depth | 0..10 ms | 1.0 ms | peak sweep `A = depth/2` ms |
| Rate | 0.1..10 Hz (log) | 0.3 Hz | LFO `w = 2π·rate/SR` |
| Offset | −360..360° | 0° | scroll rotation offset (ignored when Scroll is off) |
| Motion | −10..10 Hz | 0.5 Hz | scroll dry/wet counter-rotation `±0.5·motion` Hz (ignored when Scroll is off) |
| Feedback | −98..98 % | 0 % | linear gain `g = feedback/100` |
| Spread | 0..100 % | 25 % | LFO phase split `±(π/2)·spread/100` / scroll angle split |
| Mix | 0..100 % | 100 % | equal-power `dry = cos(π/4·m)`, `wet = sin(π/4·m)` |
| Scroll | off/on | off | Hilbert "scroll" rotation mode |

The reference exposes display grids: `delay = 0.1·100^raw`, `depth = 10·(101^raw − 1)/100`,
`rate = 0.1·100^raw`, `offset = 720·raw − 360`, `motion = 10·sign(x)·|x|^2.5` (x = 2·raw − 1),
`feedback = 98·sign(x)·sqrt(|x|)`, `spread = 100·raw`, `mix = 100·raw`; the `midi` parameter is
ignored. Our parameters are continuous over the same display ranges; snaps drive exact raw values.

## Signal model (scroll off)

Fractional delay with a 33-tap kernel over a Hann-windowed 32-point sinc table:

```
D    = delay_ms * SR / 1000 - 1
c    = floor(D + 0.5), f = D - c
w(m) = sinc(m - 15.5) * 0.5 * (1 + cos(pi*(m - 15.5)/16.5)), m = 0..31, normalised (sum = 1)
p0(m) = w(m+16), p2(m) = w(m+15), p1 = [m == 0], p3 = [m == 1]      (m = -16..16, 0 outside)
h(m; f) = p1 + f*(p2 - p0) + f^2*(4p0 - 10p1 + 8p2 - 2p3) + f^3*(-4p0 + 12p1 - 12p2 + 4p3)
```

For `f < 0` the weights use `|f|` and the tap offsets mirror (`c - |m|` ordering); the table
itself is not mirrored (verified at delay 0.35 / 0.4 ms).

```
A      = depth/2 * SR/1000                       (samples)
s      = spread/100,  m = mix/100,  g = feedback/100
psi_L  = -(pi/2)*s,   psi_R = +(pi/2)*s
d_ch(t)= D + A * (1 + sin(phase(t) - 16*w + psi_ch)),  phase(t) = w*t,  w = 2*pi*rate/SR
wet_raw(t) = 33-tap kernel read of the ring at delay d_ch(t)
ring[ch][t] = x[ch][t] + g * wet_raw(t)          (feedback written after the read)
out[ch][t] = cos(pi/4*m) * x[ch][t] + sin(pi/4*m) * wet_raw(t)
```

The `-16·w` phase look-ahead compensates our 16-sample kernel group delay so the sweep
phase lines up with the host timeline. `phase` integrates in f64 from 0 and keeps running
in silence.

## Scroll mode (approximation, structurally matched)

Scroll replaces the plain dry/wet with a Hilbert-pair rotation:

- Input (after the delay line) feeds a quadrature allpass pair `A` (H1 = 4 sections + z⁻¹)
  and `B` (H2 = 4 sections), Olli Niemitalo's coefficients
  (<https://yehar.com/blog/?p=368>, 2011), section `y = c·x − x[n−2] + c·y[n−2]`, c = a².
  |H| = 1, phase(H2/H1) = 90° ± 0.7° from 50 Hz to 12 kHz.
- `alpha_ch = (offset_rad ∓ 90°·s)/2` (L uses −, R uses +).
- Dry: `cos(alpha_ch + rot)·A + sin(alpha_ch + rot)·B`.
- Wet: each component A/B is delayed by its own ring (`ringA = A + g·WA`,
  `ringB = B + g·WB`), same LFO delay `d_ch` and `phase − 16w + psi_ch`;
  `wet = cos(beta_ch − rot)·WA + sin(beta_ch − rot)·WB`, `beta_ch = −alpha_ch − 8.657°`.
- Motion: `rot` advances by `π·motion/SR` per sample; dry rotates at `+0.5·motion` Hz,
  wet at `−0.5·motion` Hz (measured on the reference at motion ±1).
- Mix, latency and bypass are the same as in the non-scroll path; the wet gain is applied
  after the rotation.

Verified against `behavior.json`: 12-point rotation grid (offset/spread): dry angle
`alpha_ch ± 0.05°`, dry mag ± 0.02, wet angle `beta_ch ± 0.05°`, wet mag ± 0.02, fit residual
< 1e-4; dry path independent of depth/rate/delay/feedback; motion ±0.03 Hz of reference;
feedback echoes: magnitudes `g^(k−1)` ± 0.02, k = 1 angle −8.657° ± 0.1°, residual < 1e-3
with 10 echo columns.

## Model vs reference

- Static rows (`static.json`, 21 rows: delay 0.35..10, mix 0..100, feedback −98..98,
  offset180_ignored, motion5_ignored, delay/depth where applicable): worst |diff| 8.6e-4
  (nonzero only on the offset/motion rows where the reference is flat to ~1e-3), dry sample
  at t0 matched to ±1e-6. Test tolerance: 2e-3.
- LFO cycles (`lfo.json`, 72 rows across depth 0.5..10, spread 50/100, delay 1/5/10, 36-sample
  windows): worst |diff| 4.5e-3 (depth 10). Test tolerance: 1e-2.
- Linearity: echo window scales exactly with amplitude (peak/amp ≤ 2e-3 spread across
  amp 0.25..4, dry ± 1e-5).
- Bypass: exact delayed passthrough (ours < 1e-7; reference delta 1.0).
- Silence: output exactly 0 in both modes; auto-bypass advances smoothers, phase, rot and
  writes zeros into the delay rings.
- Stereo: left impulse with silent right gives right output 0 (< 1e-7), left response
  independent of right input; spread 0 → L == R; mono = stereo left channel.

## Approximations / limitations

1. **Reported latency 32 vs reference 16.** We report 32 samples (`PluginLogic::latency`)
   and delay the input by 32 so the host-compensated timeline matches; the reference reports
   16. Host alignment is identical, the extra 16 samples only lengthen the plugin's own
   input-to-output path (no pre-ringing issues).
2. **Hilbert pair dispersion.** The reference's A/B pair is its own quadrature allpass
   network (group delay ~182 samples at 50 Hz); ours is the standard Olli Niemitalo pair.
   Amplitudes are flat (|H| = 1) and quadrature holds ±0.7° (50 Hz..12 kHz), so dry/wet
   rotation magnitudes and angles match the reference grid, but the fine transient shape of
   the Hilbert impulse response differs; that is why `lfo.json` / `static.json` windows do
   not cover scroll mode and why the scroll modulation fit residual is larger than ours.
3. **Feedback drift in scroll mode.** The reference rotates the feedback signal again on
   every pass, so echo k angle drifts ≈ −4.33°/pass (−8.658°, −12.987°, −17.32°, −21.676° for
   k = 1..4 at feedback 50 %, delay 10 ms). We rotate only at the output, so echoes stay at
   −8.657°; k >= 2 is checked with a graded drift tolerance (4.6·(k − 1) + 0.5°).
4. **Cold start.** The reference has a rate ramp on load for non-default rate values; not
   modelled (same as Chorus/Phaser). All snapshots use warm t0 and rate 0.3 Hz.
5. **Reference silent-echo anomalies.** At delay 5–10 ms with depth 8–10 ms the reference
   occasionally drops the wet echo entirely (e.g. rows `ext_d10_D10_t72k/t96k` in
   `static.json["anomalies"]`, `lfo.json["anomalies"]`); treated as reference bugs and not
   modelled (the tests skip those rows).
6. **Short delays.** Below ~0.35 ms the reference's windowed-sinc kernel starts to
   pre-ring (the 32-sample half-width reaches past the impulse); our kernel reproduces the
   same taps (rows delay 0.35..0.5 roll into `static.json["short_delay"]`), worst 1e-5 in
   range but the sub-0.1 ms extremes (`ext_d0.1_D10`) are only approximate (tolerance 2e-2,
   not asserted by the unit test).
7. **Reference sample-rate scaling.** 96 kHz not verified (the reference produced silent
   echoes at 96 kHz for the `ext_d10_D10` row too); our model is SR-scalable.

## Smoothing / edge cases

- Smoothers: delay log 20 ms, rate log 75 ms, depth/offset/motion/feedback/spread/mix
  exp 20 ms; scroll is a stepped `IntParam` (switches on the next sample, rings keep state).
- Mix stepped 0 → 100 over a 1 kHz tone starts near dry and settles to wet (~8 ms) without a
  first-sample jump (`parameters_smooth_without_zipper` test).
- Block-size invariance within 1e-6, including leading silent blocks that take the
  auto-bypass path (`block_split_matches_single_call`, `silence_auto_bypass_matches_full_render`).
- Bypass outputs the delayed input (`x[n − 32]`) and keeps rings/phase/rot running.

## UI

Ghost Precision OLED, 620×428 (`ui/main.slint`): OledTopBar (title "Flanger.T", subtitle
"MODULATED DELAY", BYPASS toggle, settings gear), SCROLL panel with OledSegmented ["Off","On"],
two rows of four OledEncoders: DELAY 0.1..10 ms, RATE 0.1..10 Hz, DEPTH 0..10 ms,
OFFSET −360..360°, MOTION −10..10 Hz, FEEDBACK −98..98 %, SPREAD 0..100 %, MIX 0..100 %.
Bypass dims the body to 0.35 (200 ms). Settings overlay shows author bxtrxyxl, version
0.1.0, description and UI SCALE 75/100/125 % (`LxSlintEditor::new_with_zoom` + `UiZoom` +
`apply_ui_zoom`).
