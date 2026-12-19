# tools/analyzer

Black-box acoustic analyzer for StudioBundle. Uses Python + `uv` + `pedalboard` (VST3 host) + `numpy`.

```powershell
# list installed VST3 bundles
uv run --project tools/analyzer python tools/analyzer/analyzer.py list

# inspect parameters (ranges, defaults, enum values)
uv run --project tools/analyzer python tools/analyzer/analyzer.py params "C:\Program Files\Common Files\VST3\kiloHearts\kHs Stereo.vst3"

# save a reference snapshot (impulse response, 1 kHz THD, gains, burst envelope)
uv run --project tools/analyzer python tools/analyzer/analyzer.py measure `
  "C:\Program Files\Common Files\VST3\kiloHearts\kHs Stereo.vst3" `
  --name khs-stereo --params width=0 --params mid=100 `
  --out tools/analyzer/references/khs-stereo-width0.json
```

Output JSON fields: `metadata` (all parameters), `impulse` (magnitude/phase at log-spaced
frequencies, first-peak latency), `tone_1k` (gain, THD, harmonics 2–8, non-harmonic residual),
`gains` (100 Hz … 16 kHz), `envelope` (5 ms RMS windows, 10 ms hop).

Reference snapshots live in `references/<plugin>/<case>.json`. Unit tests in our plugins compare
their model output with these snapshots (tolerances are documented in each plugin's `NOTES.md`).
