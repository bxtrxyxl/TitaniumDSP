# khs-distortion — reverse-engineering notes

Reference: installed `kHs Distortion.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard, 48 kHz, 1 kHz sine probes, raw parameter values). Docs checked:
https://kilohearts.com/docs/snapins (kHs Distortion page, accessed 2026-12-19).

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Drive | −6.02…+20 dB | +6.02 dB | pre-gain `10^(dB/20)` |
| Bias | −100…+100 % | 0 % | offset `bias/100 · 0.5` before the shaper |
| Spread | 0…100 % | 0 % | stereo width via slow (0.35 Hz) complementary modulated delay, 0…1.2 ms (approximation) |
| Type | Overdrive / Saturate / Foldback / Sine / Hard Clip / Quantize | Overdrive | per-type shaper, 4x oversampled |
| Dynamics | 0…100 % | 50 % | 50 % = neutral; envelope follower (5 ms / 80 ms) shifts effective drive around neutral (approximation at extremes) |
| Mix | 0…100 % | 100 % | dry/wet |
| DC Filter | on/off | on | first-order DC blocker at 12 Hz after the shaper |

## Shaper fits (Overdrive, dynamics 50 %, amp 0.25, 1 kHz)

| Drive | Reference 1 kHz | Model (`tanh(1.62·x)/1.62`) |
| --- | --- | --- |
| −6.02 dB | 0.1239 | 0.1238 |
| 0 dB | 0.2401 | 0.2405 |
| +6.02 dB | 0.4313 | 0.4339 |
| +12 dB | 0.6415 | 0.6475 |
| +20 dB | 0.7630 | 0.7738 |

Unit test tolerance: ±10 % + 0.01 on the fundamental.

## Types at +12 dB (reference 1 kHz)

| Type | Reference 1 kHz | Model |
| --- | --- | --- |
| Overdrive | 0.6415 | 0.648 (scaled `tanh`) |
| Saturate | 0.7617 | 0.760 (`tanh`) |
| Foldback | 0.7221 | triangle fold (strong odd harmonics) |
| Sine | 0.6005 | `sin(x·π/2)` |
| Hard Clip | bounded ±1 (fundamental 0.7305) | `clamp(x, −1, 1)` |
| Quantize | 0.1951 (heavy quantization) | 2-bit mid-tread (`grid 0.5`) |

## Known approximations

- `spread` and `dynamics` extremes are approximated; the reference's exact internal
  envelope / stereo-spread topology is not documented. At default dynamics (50 %) the
  Overdrive shaper fit is within ~1.5 %.
- `Quantize` is approximated by a clean 2-bit mid-tread quantizer (grid 0.5). The
  reference Quantize mode behaves like sample-rate reduction with a much smaller
  output swing (≈ ±0.2 at +12 dB, fundamental 0.195), so it is not sample-accurate.
- Foldback / Sine reference fundamentals differ slightly (reference seems to apply an
  additional pre-gain); harmonic structure (odd-only, decaying) matches.
- 4x oversampling changes in-band harmonics slightly vs the reference (less aliasing),
  which is intended per the project's RT standard.
