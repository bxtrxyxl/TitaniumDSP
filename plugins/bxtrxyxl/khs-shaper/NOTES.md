# khs-shaper — reverse-engineering notes (Shaper.T)

Reference: installed `kHs Shaper.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, DC levels / sine sweeps / harmonic analysis at raw
parameter values). Docs checked: https://kilohearts.com/docs/snapins (kHs Shaper, accessed
2026-12-31). Snapshots in `tools/analyzer/references/khs-shaper/` — regenerate with
`tools/analyzer/shaper_refs.py`.
All probes use a pre-roll (the reference has a ~170 ms cold-start ramp that is not modelled) and
the reference host compensates its reported 101-sample latency.

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Bypass | on/off | off | exact passthrough |
| Drive | −6.02…+20 dB | 0 dB | input gain `g = 10^(drive/20)` before the folder |
| Mix | 0…100 % | 100 % | `(1 − m)·dry + m·wet` |
| DC Filter | on/off | on | post-mix 30 Hz 2nd-order RBJ high-pass, Q = 0.7071 |
| Mode | Hold / Mirror / Repeat | Hold | fold function `F(u)` (see below) |

The reference drive parameter is discrete: 1001 valid rows for the 26 dB span (step 0.02602 dB);
its +12 dB row renders as 11.999821 dB (`g_eff = 3.9809897555159233`). StudioBundle keeps a
continuous −6.02…+20 dB drive; the DC tests compare the +12 dB rows at `g_eff`.

## Static transfer

Measured on DC (`static.json`, Hold/Mirror/Repeat at drive 0 and 12 dB, 26–34 points each) the
output is exactly

```
y = G0 · clamp(F(u), ±Wc) − B          u = g · x
B  = 2^-13 = 0.0001220703125           (output bias, wet path only)
G0 = 0.9987457424034307                (DC gain of the wet linear path, folded into WET_FIR)
Wc = (1 − B) / G0 = 1.001133609121922  (hard clip level before the wet gain)
P  = 1.00125587                        (fold period)
```

Fold functions:

- **Hold**: `F(u) = u`
- **Mirror**: `t = mod(u + P, 4P) − P`; if `t > P` → `2P − t`; if `t < −P` → `−2P − t`; then clamp ±Wc
  (triangle fold with period 4P, soft-turning at ±P).
- **Repeat**: `t = mod(u + P, 2P) − P`; then clamp ±Wc (sawtooth fold, jumps at odd multiples of P).

Examples (drive 0, `static.json`): Hold −5 → −0.99999958, 5 → 0.99975598; Mirror −6 → −0.00764787,
−5 → −0.99385, 6 → 0.0074037; Repeat −6 → 0.0074037, −5 → −0.99385, 6 → −0.0076479.
Model fit: Hold/Mirror/Repeat d0 ≤ 2.8e-6, Hold d12 ≤ 1.9e-5, Mirror/Repeat d12 ≤ 1.5e-4
(remainder = reference drive quantization).

## Continuous-time / linear path

At small signal the reference is linear with a 4× oversampled waveshaper pipeline:

- **4× oversampler**: 255-tap Kaiser-windowed sinc (β = 8, `fc = 0.1171875` = 22.5 kHz/96 kHz),
  padded to 256 taps `h[4k + j]` (k = 0..63, j = 0..3). Upsample: `v_j[n] = 4·Σ h[4k+j]·x[n−k]`;
  downsample: `y[n] = Σ h[4k]·s0[k] + h[4k+1]·s3[k+1] + h[4k+2]·s2[k+1] + h[4k+3]·s1[k+1]`
  (`s_j` = shaped 4×-rate stream delayed by `j` phases). Stop-band ≈ −80 dB (Kaiser β = 8); DC gain 1.0000114;
  passband ±0.001 dB up to 20 kHz, −0.14 dB at 21 kHz, −4.6 dB at 22 kHz; group delay 63.5 base
  samples.
- **Wet linear compensator** `WET_FIR` (192 taps, causal, includes G0): the reference's
  oversampled converter does not have a flat passband (measured wet gain 0.99875 at DC,
  −0.016 dB at 1 kHz, −0.48 dB at 10 kHz, −2.02 dB at 20 kHz, −2.76 dB at 23 kHz, plus its phase
  rotation). `WET_FIR` is a least-squares compensation FIR fitted to that measured linear
  response; the wet output = `down(shape(up(g·x))) * WET_FIR − B`.
- **Dry path** `DRY_FIR` (290 taps = 98-sample delay + 192-tap compensation): the dry branch is
  delay-aligned to the wet chain (101 samples total) and flattened to 1.000 in gain.
- **Chain latency**: 101 samples (reported to the host as CLAP latency). The reference reports the
  same 101 samples (`linear.json` phases are compensated by 101 samples in the tests).

Validation (`linear.json`, amp 0.05, 10 Hz…23 kHz):

| Path | Range | Max gain error | Max phase error |
| --- | --- | --- | --- |
| Wet (Hold, mix 100, drive 0) | 10 Hz…21 kHz | 0.0086 dB | 0.313° |
| Dry (mix 0) | 10 Hz…23 kHz | 0.00043 dB | 0.260° |

The wet path tapers above 21.5 kHz (−1.3 dB at 22 kHz, −16.7 dB at 23 kHz) — outside the fitted
band, see Limitations.

## Nonlinear behaviour

`nonlinear.json`: 7 sine probes (amp 0.5, 100 Hz and 1 kHz, drive 12 dB, dc_filter off; plus
hold 1 kHz drive 0 dB), harmonic amplitudes/phases h1…h9 measured on a whole-period window.
The model (4× up → fold → 4× down → WET_FIR → −B) reproduces them after the +101-sample latency
advance:

| Case | max abs Δ harmonic | max phase Δ | Notes |
| --- | --- | --- | --- |
| hold 100 Hz, +12 dB | 0.00010 | 0.03° | h1 1.2171 vs 1.2172, h3 0.2739 vs 0.2740 |
| hold 1 kHz, +12 dB | 0.00086 | 6.21° | h1..h5 ≤ 0.97°, h9 = 6.2° (0.02628 vs 0.02699) |
| mirror 100 Hz, +12 dB | 0.00020 | 0.03° | h1 0.4465 vs 0.4466, h3 0.5478 vs 0.5480 |
| mirror 1 kHz, +12 dB | 0.00172 | 6.21° | h1..h5 ≤ 0.97° (h3 0.5452 vs 0.5469), h7/h9 2.9°/6.2° |
| repeat 100 Hz, +12 dB | 0.00361 | 0.09° | h1 0.2110 vs 0.2129, h5 0.4468 vs 0.4454, h7 0.3083 vs 0.3105; h3/h9 tiny (0.0125 vs 0.0089) |
| repeat 1 kHz, +12 dB | 0.03190 | 3.03° | aliasing of the discontinuous fold, see Limitations (h1 0.196 vs 0.213, h3 0.041 vs 0.010) |
| hold 1 kHz, 0 dB, amp 0.05 | 0.00010 | 0.02° | h3 ≈ 0.004 |

Fourier symbols: even harmonics are ~0 (≤ 1e-5). The 1 kHz Hold/Mirror phase residual grows with
harmonic order (h9: 6.2°) — it is the residual of the reference's own IM/anti-alias transfer `R(f)`
at 9 kHz; modelling it requires a frequency-dependent nonlinear kernel, not a higher oversampling
factor (F = 8/16 were tested: the residual stays, and latency drifts away from 101 samples). For
the same reason `repeat 1 kHz` cannot be matched to better than ≈0.03: the saw-fold's aliased
images fold back differently in the reference's converter.

## DC filter

`filter.json` (mix 0 and mix 100, amp 0.05, 10 Hz…1 kHz, on/off): `dc_filter = on` inserts a
2nd-order RBJ high-pass at 30 Hz, Q = 0.7071 on the **mixed output** (it also filters the dry
path when mix = 0, and the −B bias is removed with the wet path):

- measured relative response on/off: 10 Hz 0.110432 / +152.06°, 30 Hz 0.707107 (exactly −3 dB),
  100 Hz 0.995974 / +24.99°, 1 kHz 1.000000 / +2.43°; RBJ model matches within 0.0001 dB / 0.003°.
- mix 100 % at 20 Hz: 0.4056288 / +120.4264° — wet 20 Hz gain (0.99874 ≈ 1) × high-pass.

## Other behaviour (`behavior.json`)

- Bypass: bit-exact passthrough (reference max diff 0.0).
- Digital silence: output exactly 0.0 in every mode (Hold/Mirror/Repeat, dc_filter off) — the
  reference's wavefolder silence is flat 0, so our plugin flushes all states and emits zeros when
  the input peak is below 1e-20 (drive/mix smoothers still advance).
- Mix on DC (amp 0.5, dc_filter off, drive 0 / 12 dB): 0.5 → 0.499813 → 0.499625 → 0.499438 →
  0.499251 (drive 0: pure `(1−m)·x + m·(x − B)`) and 0.5 → 0.624939 → 0.749878 → 0.874817 →
  0.999756 (drive 12: wet folds at 0.996), model within 1e-5.
- Channels: fully independent, no cross-talk. A silent right channel outputs only the static wet
  bias −B (reference max 1.273e-4 ≈ |B| = 1.221e-4); stereo left == mono and L/R swap == 0.0 diff
  in the reference, ours matches within 1e-6.

## Known limitations / approximations

1. **Drive quantization**: reference steps drive in 0.026 dB rows; ours is continuous, so at
   nominal +12 dB the reference effectively renders 11.99982 dB (tests use `g_eff`).
2. **Repeat at 1 kHz**: discontinuous fold aliasing differs (0.032 abs / 3° tolerance accepted).
3. **High-frequency wet taper**: compensation is fitted to 21 kHz; above 21.5 kHz our wet path
   rolls off (ref −0.13 dB @ 23 kHz vs ours −16.7 dB). Inaudible at 48 kHz listening, relevant only
   for 22–24 kHz measurement tones.
4. **Small pre-emphasis above 3 kHz on h≥7**: reference harmonics show a small frequency-dependent
   residual (R(f) ≈ +0.25 dB / +6.2° at 9 kHz); not modelled, accepted within 7° phase tolerance.
5. **Cold start**: reference has a ~170 ms fade-in after instantiation; not modelled.
6. **Design sample rate**: FIRs and oversampler designed at 48 kHz. At other sample rates the
   filters keep their tap count (latency still reported as 101 samples) — the response shifts
   proportionally; no per-rate redesign (matches the 48 kHz reference measurement scope).
7. **DC filter at other rates**: RBJ high-pass is computed from the running sample rate, so the
   30 Hz corner is preserved at any rate.

## UI

Ghost Precision OLED, 620×286 (`ui/main.slint`): OledTopBar (title "Shaper.T", subtitle
"LOOP WAVEFOLDER", BYPASS toggle, settings gear), SHAPE panel with OledSegmented
HOLD/MIRROR/REPEAT, DRIVE encoder (−6.02…+20 dB, bipolar, signed readout) and MIX encoder
(0…100 %), DC FILTER OledToggle with hint text. Bypass dims the body to 0.35 (200 ms). Settings
overlay shows author bxtrxyxl, version 0.1.0, description and UI SCALE 75/100/125 %
(`LxSlintEditor::new_with_zoom` + `UiZoom` + `apply_ui_zoom`).
