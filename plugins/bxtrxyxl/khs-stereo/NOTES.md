# Stereo.T (khs-stereo) — reverse-engineering notes

Display name: **Stereo.T** (renamed from `kHs Stereo`). CLAP/VST3 IDs stay
`com.bxtrxyxl.studio.khs-stereo` for preset/patch compatibility.

Reference: installed `kHs Stereo.vst3` (kiloHearts Essentials), measured black-box through
`tools/analyzer` (pedalboard VST3 host, 48 kHz, 1 kHz sine probes). Docs checked:
https://kilohearts.com/docs/snapins (kHs Stereo page, accessed 2026-12-19).

## Parameters

| UI | Range | Default | Model |
| --- | --- | --- | --- |
| Width | 0…600 % | 100 % | side gain `w/100` |
| Pan | 100 % L … C … 100 % R | C | equal-power balance `cos/sin((p+1)·π/4)·√2` |
| Mid | 0…100 % | 100 % | mid gain `m/100` |

## Measurements vs model (1 kHz sine, 48 kHz)

| Input | Params | Reference (L / R peak) | Model |
| --- | --- | --- | --- |
| L=0.25, R=0 | default | 0.2500 / 0.0000 | 0.2500 / 0.0000 |
| L=0.25, R=0 | width 0 % | 0.1250 / 0.1250 | 0.1250 / 0.1250 |
| L=0.25, R=0 | width 200 % | 0.3752 / 0.1252 | 0.3750 / 0.1250 |
| L=0.25, R=0 | width 400 % | 0.6253 / 0.3753 | 0.6250 / 0.3750 |
| L=0.25, R=0 | mid 50 % | 0.1875 / 0.0625 | 0.1875 / 0.0625 |
| L=R=0.25 | pan 50 % L | 0.3266 / 0.1353 | 0.3266 / 0.1353 |
| L=R=0.25 | pan 100 % L | 0.3536 / 0.0000 | 0.3536 / 0.0000 |

Tolerance in unit tests: ±0.01 on peak amplitude (reference rounding to 4 decimals plus
equal-power approximations). Fully matches within measurement resolution.
