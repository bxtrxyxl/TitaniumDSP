# khs-tapestop — reverse-engineering notes (TapeStop.T)

Reference: `C:\Program Files\Common Files\VST3\kiloHearts\kHs Tape Stop.vst3`, measured
black-box through `tools/analyzer/tapestop_refs.py` (pedalboard VST3 host, 48 kHz, raw
parameter values, 16-sample probe blocks). Snapshots live in
`tools/analyzer/references/khs-tapestop/` (`params.json`, `static.json`, `behavior.json`)
and are regenerated with `python tools/analyzer/tapestop_refs.py [all|params|static|behavior]`.

Official product page (control set and stated purpose only, no algorithm details):
<https://kilohearts.com/products/tape_stop> (checked 2026-12-31). kHs Tape Stop is a
transport-style effect: Play/Pause with Start Time, Stop Time and a Curve that shapes the
speed ramp while the "tape" winds down or up.

## Measured reference behaviour

- Reported latency 7 samples at 48 kHz; the probe output (PDC-compensated) equals
  `x[n-7]` in steady Play (bit exact after 400 samples) and `x[n-7]` in Bypass. Steady
  Pause is exact zeros. A fresh Play start fades in with a smoothstep over 230 samples
  (measured window gains 0.0436 @0, 0.1092 @16, 0.2284 @48, 0.5575 @96, 0.8235 @144,
  0.9735 @192, 0.9998 @224, 1.0 @240).
- Transport position `x ∈ [0,1]` (0 = Play, 1 = Pause) moves linearly toward the target
  at `1/(T*SR)` per sample (`T = start_time` toward Play, `stop_time` toward Pause).
  Playback speed `v(x) = 1 - x^curve` (measured `speed_vs_x` for curves 0.25/1/2/4).
- Read-pointer lag grows by `1 - v = x^curve` each ramp sample:
  stop ramp `lag(x) = 7 + T*SR*x^(curve+1)/(curve+1)`; a start ramp from Pause adds
  `T*SR/(curve+1)` in total. Measured pointer lag matches this law for all four curves
  (within the phase-demodulation noise; ≤ 12 samples / ≤ 1.2 % for curves 0.25 and 1).
- Reversal mid-ramp only reverses the direction of `x` at the same rate; lag keeps
  accumulating and the endpoint rules below trigger when `x` reaches 0 or 1. Measured:
  stop@400 ms + Play@400/450/500 ms (T = 400 ms) snaps back to dry at
  504.96 / 604.94 / 704.94 ms (5 ms crossfade after the ramp reaches x = 0);
  Play→Pause mid-start ends at 504.96 ms; `stop_time = 0` fades out in ≈5.29 ms,
  `start_time = 0` becomes non-zero after ≈0.04 ms.
- Reaching Pause: 254-sample fade `(1 - u)^2.65` from the last ramp sample, then exact
  zeros. Reaching Play: 238-sample smoothstep crossfade to dry `x[n-7]`, then `lag = 7`.
- Impulse response during a stop ramp (T = 2000 ms, curve 1) for v = 0.8 / 0.5 / 0.2:
  16-tap windowed-sinc-like kernel, energy 1.086 / 1.368 / 2.124 (grows as
  `~1/sqrt(v)`), long low-level tail decaying with ≈17 ms tau (the HPF below).
- DC through a stop ramp is high-passed: mean output falls from 0.3 to ~0.277 at 301 ms
  and returns to 0 (1-pole HPF). The corner frequency depends on the transport position:
  the impulse tail at v = 0.8 / 0.5 / 0.2 fits `tau ≈ 1/(2*pi*fc)` with fc ≈ 20 / 39 /
  58 Hz, i.e. `fc(x) = 7.3 + 63.5*x^curve` Hz (x = 1 - v). Stop ramp starts with
  `lp = 0`; start ramp starts with `lp = r` (first output sample exactly 0).
- Stereo channels are fully independent (measured L/R crosstalk 0 / 0). The reference
  output depends on the host block size (its parameter/startup handling is per block);
  the replica is block-size independent and matches the 16-sample probe protocol.

## Replica model

- `DspState` holds a shared transport (`phase`, `x`, `lag`, `startup`, `cs`, `fs`) and
  per-channel `ring: Vec<f32>` (2^18 = 262144 samples, mask), `lp`, `lp_init`, `frozen`.
  Worst-case lag (two full 2 s ramps at curve 0.25) is 153600 samples; the lag is
  clamped to the ring capacity.
- Resampling: `q = pos - lag`, 16 taps `j = floor(q) - 7 .. floor(q) + 8`, kernel
  `sinc(u) * 0.5*(1 + cos(pi*u/8))` for `|u| < 8`, `K(0) = 1`, no normalisation,
  accumulated in f64. The kernel is tabulated over 1024 fractional positions and
  linearly interpolated. The growing lag widens/darkens the read kernel, which
  reproduces the measured envelope drop without a separate attenuation stage.
- Phases: `Play` steady (dry × startup smoothstep 230 samples), `Pause` steady (zeros),
  `Ramp` (move x, lag += x^curve, HPF with fc(x)), `Cross` (238-sample smoothstep from
  resampled+HPF with fc = 70.8 Hz to dry, then Play with startup done, lag = 7),
  `Fade` (254 samples `frozen*(1 - fs/255)^2.65`, then Pause).
- Bypass outputs the delayed dry `x[n-7]` while the transport keeps running.
- Silence fast path: when the raw input peak is below 1e-20 the per-sample step runs
  with zero input (no input reads; steady Play/Pause cost O(1), ramp states still
  resample so a stop fade decays cleanly instead of cutting off).

## Approximations and known deviations

- Time parameters: the reference maps host raw values exponentially
  (`ms = 2000*(exp(3.0461*raw)-1)/(exp(3.0461)-1)`, display check points 0/114/358/881/2000);
  AURA `#[param(range = "linear(0, 2000)")]` uses plain milliseconds, so host
  automation curves differ although the plain/display values are identical.
- Interpolator kernel: exact `sinc·hann` on a 1024-step table instead of the reference's
  (unreported) interpolator. Compared with the measured impulse kernels, the replica has
  the same energy (≤ 0.3 % error) and tail (≤ 0.0017 abs, worst at v = 0.2), but the
  dense main-lobe shape differs at v = 0.8 (correlation 0.78; 1.0 / 0.996 at v = 0.5 /
  0.2, shifted by up to 8 samples because the measured ramp is time-varying).
- Fade/crossfade/startup lengths are fixed sample counts measured at 48 kHz (230 / 238 /
  254 samples), scaled linearly with the sample rate; fade-out RMS runs ≤ 0.0026 below
  the reference and the stop fade ends within 1 sample of the measured 5.29 ms.
- Lag is clamped at `RING_LEN - 24` samples; pathological repeated mid-ramp reversals
  that would exceed the 2^18 ring are not reproduced (the measured and modelled
  single-reversal cases stay far below the limit).
- The reference's block-size dependence (`reference_block_size_max_diff_vs_16`: 0.31 at
  1, 0.0026 at 8, 0.0056 at 32, 0.021 at 64, 0.28 at 128) is a host-block artefact and is
  not reproduced; the replica is sample-exact across block sizes.
- `midi` is ignored, matching the reference's inert MIDI parameter.

## Tests

`cargo test -p khs-tapestop` checks metadata/defaults, steady Play/Pause/Bypass and the
startup fade regression, stop and start ramp speed and pointer lag for all curves, the
fade-out envelope, reversal timings, gain and DC rejection through a stop ramp, impulse
kernels, stereo independence, block-size independence, silence fast path equivalence and
parameter smoothing (no zipper / no instantaneous jumps).
