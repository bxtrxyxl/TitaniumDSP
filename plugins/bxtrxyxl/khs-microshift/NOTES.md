# khs-microshift — model notes (MicroShift.T)

## Reference status

The Soundtoys MicroShift plug-in is **not installed** in this environment (no
Soundtoys folder under `C:\Program Files\Common Files\VST3`), so there is no
black-box snapshot and no `tools/analyzer/references/microshift/` data. The
model is built from the published control set and product description:

- Soundtoys MicroShift manual (controls page, checked 2026-12-31):
  <https://www.manualsdir.com/manuals/742026/soundtoys-microshift.html?page=2>
  and the product manual PDF referenced from <https://www.soundtoys.com/>.
- Algorithm family: classic micro pitch-shifters with a fixed short delay and a
  slow delay ramp that creates a few cents of pitch offset on the left and right
  channels (eventide H3000 presets, AMS DMX 15-80 style), plus a 2-band Focus
  crossover so the effect can be restricted to the upper band.

Everything below marked **model** is an approximation, not a measurement.

## Controls and mapping

| Reference control | Kind | Range | Model parameter | Mapping |
|---|---|---|---|---|
| Style | switch I/II/III | 3 positions | `Style` enum | `Style I`, `Style II`, `Style III` |
| Detune | float | 0..200 % (100 = default) | `Detune` 0..200 %, default 100 | `%`; scales pitch offsets (50 % halves, 200 % doubles) |
| Delay | float | 0..200 % (100 = default) | `Delay` 0..200 %, default 100 | `%`; scales delay times and delay variation |
| Mix | float | 0..100 % | `Mix` 0..100 %, default 100 | dry `(1−m)` / wet `m` |
| Focus | float | 20 Hz..10 kHz | `Focus` 20..10000 Hz, default 20 | LR2 crossover frequency; effect only on the high band |
| Bypass | bool | — | `Bypass` | bit-exact passthrough |

All floats use AURA `smooth = "exp(20)"` (`Focus` uses `log(20)` on the
log-scaled range).

## Algorithm (model)

Per channel:

1. **Focus crossover**: TPT state-variable filter (Simper, `k = √2`,
   Linkwitz-Riley 2nd order, 12 dB/oct). `low = v2`,
   `high = x − k·v1 − v2`. Filter coefficients are cached and only recomputed
   when `Focus` changes.
2. **Pitched delay on the high band**:
   - effective pitch `cents_eff = cents_style[ch] · Detune/100`, ratio
     `p = 2^(cents_eff/1200)`;
   - saw phase `u ∈ [0,1)` advances by `(1 − p) / D` per sample (delay grows
     → pitch goes down; ramp slope implements the shift, `1−p` samples/sample);
   - two read taps at `d_A = d0 + D·u` and `d_B = d0 + D·(u + 0.5 mod 1)`
     samples behind the write index, 4-point Catmull-Rom interpolation;
   - crossfade weights `w_A = sin^(2g)(πu) / (sin^(2g)(πu) + cos^(2g)(πu))`,
     `w_B = 1 − w_A`; `g` is the de-glitch "hardness" of the style;
   - `d0` and `D` scale linearly with `Delay/100`; when `D < 2` samples the
     phase stops advancing (static delay);
   - left recipe on the left channel (pitch up), right recipe on the right
     channel (pitch down); mono buffers use the left recipe only.
3. **Saturation**: `tanh(drive·x)/drive` at 4x oversampling
   (`dsp_core::Oversampler`), always in the path with the same latency;
   `drive = 0` makes it a pass-through (Style II).
4. **Wet high-band high-pass**: one-pole HP per style (`hp_hz`), unity gain at
   high frequencies (analog-style "different frequency response").
5. **Latency compensation**: dry input and crossover low band pass through
   compensation ring buffers delayed by `LATENCY_OS = 10` samples. The
   oversampler's measured group delay is ≈ 9.75 samples (centroid of the
   identity impulse response ≈ 9.82), rounded to 10; the residual 0.25-sample
   offset between the dry and wet paths is intentional and inaudible.
6. **Mix**: `wet = low_d + hp_delayed`, `out = (1−mix)·x_d + mix·wet`.

### Style recipes (model constants)

| | Style I (H3000 #231) | Style II (H3000 #519) | Style III (AMS DMX 15-80) |
|---|---|---|---|
| cents L / R | +7 / −7 | +11 / −11 | +16 / −13 |
| base delay L / R (ms) | 9.0 / 13.5 | 6.0 / 10.0 | 4.0 / 8.0 |
| delay range D (ms) | 4.0 | 6.0 | 9.0 |
| saturation drive | 0.08 | 0 (none) | 0.25 |
| window exponent g | 2 (Hann) | 3 | 6 |
| wet HP (Hz) | 25 | 60 | 35 |

Delay ring size = next power of two ≥ 40 ms·SR + 8 (covers the widest style
`d0 + D = 17 ms` at 200 % delay = 34 ms).

## Bypass and silence

- **Bypass**: outputs copy inputs bit-exactly (`max_abs_diff == 0.0`), smoothers
  advance in bulk, filter/delay/ring state is untouched.
- **Silence auto-bypass**: when input peak `< 1e-20` a tail counter is loaded
  with `ring_size + ceil(0.35·SR)` samples after the last non-silent block.
  During the tail the full DSP runs (so the delay line and crossover decay
  naturally), after that the block is skipped: smoothers advance in bulk, state
  is cleared, outputs are exact zeros. Tests compare the fast path with a
  full-DSP reference (`< 1e-9` before the tail ends).

## Tests (18, property-based — no reference snapshots)

metadata/defaults/layout; oversampler latency vs reported; bypass bit-exact
and state-preserving; mix=0 equals latency-compensated dry; mix linearity;
detune scales pitch for Detune 0/100/200 % on both channels (±0.6 Hz);
Delay 50/100/200 % shifts the static-tap delay (±1 sample); other sample
rates (44.1 / 96 kHz) keep pitch and delay (±1 sample); Focus passes the low
band dry and shifts the high band (500 Hz/6 kHz tones, ±0.2/±1 Hz); Focus log
mapping; styles differ and saturation shapes harmonics (3rd harmonic at 1 kHz,
Detune 0: III > 5×I > 25×II); stereo widens a mono source (L≠R, corr < 0.9);
Focus/Style jumps stay finite; parameter smoothing is gradual and step-free;
silence fast path matches full DSP; silence block sizes agree; block split
matches single call; finite output on noise at all styles/extremes.

## Known differences vs. a real Soundtoys MicroShift

- No black-box measurements; pitch amounts, delay times, drive values, window
  exponents and wet HP frequencies are model constants chosen from the manual
  descriptions (I = subtle, II = different response/no saturation,
  III = widest/hardest).
- The manual describes Style I as H3000 preset #231 and Style II as preset
  #519, Style III as AMS DMX 15-80; the actual H3000/AMS pitch intervals and
  modulation shapes are not public and cannot be verified without the plug-in.
- Declared latency is 10 samples (integer CLAP latency); the true oversampler
  group delay is ≈ 9.75 samples.
- Parameter smoothing is AURA `exp(20)` rather than the reference's internal
  ramp.
