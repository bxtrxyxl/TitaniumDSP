# khs-ensemble — reverse-engineering notes (Ensemble.T)

Reference: `C:\Program Files\Common Files\VST3\kiloHearts\kHs Ensemble.vst3`, measured
black-box through `tools/analyzer/ensemble_refs.py` (pedalboard VST3 host, 48 kHz, raw
parameter values). Snapshots live in `tools/analyzer/references/khs-ensemble/`
(`params.json`, `static.json`, `lfo.json`, `behavior.json`) and are regenerated with
`python tools/analyzer/ensemble_refs.py [all|params|static|lfo|behavior]`.

Official product page (control set and stated purpose only, no algorithm details):
<https://kilohearts.com/products/ensemble> (checked 2026-12-31). The plugin is a
multi-voice modulated-delay ensemble: up to 16 detuned delay voices, a panning Spread,
three motion characters (Random / Symmetric / Sine), Detune depth/rate and a dry/wet Mix.

## Measured reference behaviour

- Reported latency: 722 samples at 48 kHz (probe output is shifted left by 722; pedalboard
  applies PDC). The raw delay of every voice is `D_v = 722 + d_v*SR/1000`, so the
  probe-domain voice delay relative to the dry signal is `d_v` in milliseconds.
- Channels are fully independent: an L-only input produces an exact zero on R (and vice
  versa). Mono processing uses the left channel weights.
- Cold-start impulse (`t0 = 32000`, detune 0, in silence): every voice produces a single
  interpolated kernel at its own delay. `static.json` stores, per Motion, the 16 voice
  peak positions `delays[v]` (raw samples, `delay_ms = (delay - 722)/48`), peak amplitudes
  `peak_amp[v]` and signs, plus the channel map `pan` (`+`=left, `-`=right; identical for
  all three motions: `+--+-+-+-+-+-+-+`). With `V` voices:
  - `V` even: every voice is hard-panned per the table;
  - `V` odd: voice 1 (index 1) is centred (`p = 0`, both gains 1), all other voices follow
    the table (verified for V = 3, 5, 7, 9, 11, 13, 15 at spread 100 and for V = 3, 4 at
    spread 25/50).
- Pan law (matches `static.json` `spread_rows` to < 1e-4): per voice `p_v in {+1, 0, -1}`,
  `g_L = sqrt(2)*cos(pi/4*(1 - s*p_v))`, `g_R = sqrt(2)*sin(pi/4*(1 - s*p_v))`,
  `wet_ch = (1/sqrt(V)) * sum_v g_ch,v * t_v`. At s = 0 both gains are 1; at s = 1 a voiced
  panned to one side has gain 0 on the other. The 1/sqrt(V) factor keeps the wet energy
  roughly constant with the voice count.
- Mix is the exact linear blend `(1-m)*dry + m*wet` (mix 0 is a bit-exact passthrough, the
  50 % blend has zero linear residual); bypass is a bit-exact delayed passthrough (probe
  residual vs input 0.0).
- Cold delay tables (`delay_ms` at `t0 = 32000`, 1 kHz = 48 samples/ms):
  - Sine: symmetric swing around the centre, range ±15 ms, same amplitude for every voice,
    per-voice phase offsets (cold phases below).
  - Symmetric: voices come in mirrored pairs (v even/odd have opposite deviations around
    the centre), range ≈ ±7.4 ms at detune 0.
  - Random: irregular, independent offsets in [-12.9, +6.8] ms.
- Motion trajectories (quadrature demodulation of a 1 kHz carrier, V = 2, spread 100,
  8 s window after 0.2 s skip, linear trend removed; `lfo.json`):
  - Sine is a clean sinusoid; single-tone fit gives rate 0.089 / 0.235 / 0.479 / 0.820 Hz
    at detune 25 / 50 / 75 / 100 (quadratic in detune: `0.0406 + 0.7794*u^2`, `u = det/100`),
    amplitude ≈ 15 ms (p2p 32.1 / 32.2 / 30.7 ms at detune 50 / 75 / 100).
  - Symmetric and Random are multi-component trajectories (single-tone fits leave 48–79 %
    residual): their p2p/rms grow with detune (Symmetric 8.7 -> 23.6 ms p2p, Random
    10.5 -> 21.7 ms p2p at detune 0 -> 100) but stay irregular.
- Silence: with all-zero input the reference probe returns exact zeros.
- Note on `idle_right_impulse`: the reference probe reports `{0, 0}` for an R-only impulse,
  i.e. it gates the plugin when the left channel is silent. That is a probe/host artefact,
  not synthesis behaviour; our replica processes R independently (L stays exact zero).

## Replica model (`src/lib.rs`)

Parameters: `Bypass` (bool), `Voices` discrete 2..16 (default 8), `Detune` 0..100 %
(default 50), `Spread` 0..100 % (default 100), `Mix` 0..100 % (default 100), `Motion`
discrete 0..2 = Random / Symmetric / Sine (default 2 = Sine). `Detune`, `Spread`, `Mix`
are smoothed (`exp(20)`), so no zipper noise.

DSP per sample and channel:
1. Write the input into the channel's ring buffer (power-of-two length allocated in
   `init`/`reset`). Dry = the input delayed by our latency.
2. Master phase `theta` in radians, `theta += 2*pi*rate_hz(motion, detune)/SR`.
3. Per voice delay deviation `d_v(t)` in ms (clamped to ±15 ms):
   - Sine: `d_v = 15 * sin(theta + SIN_PHI[v])` (voice 1 uses the non-principal branch
     `2.346292`, matching the measured V = 2 spread-0 RMS ratio).
   - Symmetric: `d_v = sign_v * A * Q_sym(theta + SYM_DELTA[v]) / M_sym`,
     `sign_v = +1` for even v, `-1` for odd v; `A = 13.5 ms`.
   - Random: `d_v = A * Q_rnd(theta + RND_DELTA[v]) / M_rnd`, `A = 15 ms`.
   `Q_sym` and `Q_rnd` are four-component incommensurate sine sums
   (`sin(r1*s+a1)*w1 + ...`, `s = theta + delta_v`); `M_*` is the normalisation making
   `|Q| <= 1` over 200 cycles.
   Rate curves (`u = detune/100`): Random `0.12 + 0.45*u^2` Hz, Symmetric
   `0.08 + 1.10*u^2` Hz, Sine `0.0406 + 0.7794*u^2` Hz.
   `SIN_PHI`, `SYM_DELTA`, `RND_DELTA` are per-voice and anchored to the cold delay
   tables: the phase is fitted at the peak-arrival sample `t0 + (LAT - 722) +
   delays[v]` (so the rendered impulse peak lands on the reference sample with the
   reference peak amplitude; the delay evaluated at the impulse time `t0` alone would
   be shifted ~3 samples by the moving read pointer). `SYM_DELTA` is solved per voice,
   not as mirrored pair offsets. Sine voice 1 uses the non-principal asin branch
   (`2.346292`), the only branch matching the V = 2 spread-0 RMS ratio.
   Constant tables (not tuned to the LFO metrics):
   - `Q_sym`: r = [1.07756, 1.76951, 2.65646, 3.23997], w = [1.2, 0.9009, 0.65288,
     0.52338], a = [0.01888, 0.66559, 1.55052, 0.59922], `M_sym = 3.2236300580925725`.
   - `Q_rnd`: r = [0.38571, 0.77968, 1.26704, 1.97461], w = [0.9496, 0.90284, 0.73672,
     0.71179], a = [0.05687, 0.74132, 3.19777, 0.88522], `M_rnd = 3.2576559711216473`.
4. Voice tap: read the channel ring at `D_v = lat + d_v*SR/1000` with a causal 16-tap
   Blackman-Harris-windowed sinc (radius 8, 1025-entry fractional weight table built in
   `DspState::new`, linearly interpolated).
5. Wet per channel `(1/sqrt(V)) * sum_v g_ch,v * t_v`, where `g` follows the pan law and
   the odd-V centre rule above. Output `(1-m)*dry + m*wet`; in bypass the raw output is the
   exact delayed input.
6. Silence auto-bypass: when the input peak in the block < 1e-20, smoothers and the master
   phase keep advancing (silence is written into the rings) and the outputs are zeroed.

Reported latency: `round(15 ms * SR) + 10` samples (730 at 48 kHz). The reference reports
722; the extra 8 samples are the causal look-ahead padding of the radius-8 interpolator
(`d_v >= -15 ms`, so the smallest voice delay is 10 samples at any sample rate). Because
the same latency is applied to dry and wet, the probe-domain (PDC-compensated) response
matches the reference: all snapshot comparisons index our raw output at
`OUR_LAT + (ref_probe_position)`.

## Tolerances (unit tests vs snapshots)

- Cold peak positions: ±2 samples; |peak amplitude| ±0.05 in isolated-voice units.
  Voices are isolated with the same nested differences as the reference
  (`S[V] = sqrt(V)*y_V(spread 0)`, voice `v >= 2` = `S[v+1] - S[v]`; voices 0/1 from
  the hard-panned V = 2 spread-100 render), so overlapping voice kernels do not
  contaminate the check. The reference kernel's peak polarity (`peak_sign`, alternating
  pairs) is interpolator-dependent and is not compared (our windowed sinc peaks
  positively).
- Spread rows (V = 2, Sine): ±0.05 absolute at the reference peak sample (our kernel peak
  differs from the reference `peak_amp` by < 0.02; the pan-law ratio is exact).
- Mix linearity and bypass passthrough: max abs residual < 1e-6 (reference 0.0).
- LFO rows (p2p/rms of the demodulated delay deviation, V = 2, 8 s): Sine detune >= 50
  ±12 % (rate ±3 % vs the fitted single-tone rates); Symmetric ±20 %; Random ±20 %. The
  detune = 0 Sine row is not asserted: the 8 s window is shorter than one cycle, so the
  linearly-detrended p2p/rms is dominated by the window phase (reference 5.44/1.36 ms vs
  model 4.07/1.00 ms). `peaks_hz` are not asserted (the top three bins of a Hann-windowed
  spectrum of a sub-cycle segment are not a rate estimate).
- Behaviour: channel isolation exact (opposite channel 0.0); rms ratios ±0.08 vs
  reference (0.9596 spread 0, 1.0003 spread 100 L, 0.0 spread 100 R).

## Not modelled

- The reference's interpolator kernel (long smooth negative tail, pre-ringing up to ~15
  samples, peak polarity alternating in voice pairs) and the peak amplitudes 0.62..0.99
  it produces. We use a causal windowed sinc (always positive peak) fitted per voice to
  the measured peak sample and |amplitude|; snapshot comparisons absorb the residual
  difference via the tolerances above.
- The reference's exact Random/Symmetric waveform shapes (kHs uses its own pattern
  generator / PRNG seeds). We reproduce their rate curves, amplitude envelope (p2p/rms
  within ±20 %), the cold delay table and Symmetric's mirrored-pair structure, but not the
  sample-exact trajectories.
- A reported 6 Hz phase rotation / low-frequency Hilbert-phase wobble observed on the
  reference's active trajectories (attributed to its internal modulation smoothing).
- The reference's silence gate on the R-only impulse (see `idle_right_impulse` above).
