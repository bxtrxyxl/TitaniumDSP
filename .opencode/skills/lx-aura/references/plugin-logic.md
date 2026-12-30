# lx-aura 0.18.1 — PluginLogic reference

Source: `lx-aura` 0.18.1 README + `src/lib.rs` re-exports.

## Minimal plugin

```rust
use aura::prelude::*;

#[derive(Params)]
pub struct GainParams {
    #[param(id = 1, name = "Gain", range = "linear(-24, 24)", default = 0.0, unit = "db")]
    pub gain: FloatParam,
}

pub struct MyGain;

impl PluginLogic for MyGain {
    type Params = GainParams;
    type DspState = ();

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new("My Gain", "Example", "0.1.0", "my-gain");
        info.clap_id = "com.example.my-gain";
        info
    }

    fn init(_params: &GainParams, _sample_rate: f64) {}
    fn reset(_state: &mut (), _params: &GainParams, _config: &AudioConfig) {}
    fn process(_state: &mut (), params: &GainParams,
               buffer: &mut AudioBuffer<'_, f32>,
               _context: &mut ProcessContext) -> ProcessStatus { /* ... */ }
}

aura::export!(MyGain);
```

## PluginLogic hooks

| Method | Purpose |
|--------|---------|
| `info() -> PluginInfo` | Descriptor: name, vendor, version, slug; set `clap_id`, `vst3_id`, `category`, `url` |
| `init(params, sample_rate) -> DspState` | Allocate/prepare state (no audio thread yet) |
| `reset(state, params, config)` | Reset DSP state on sample-rate/block changes |
| `process(state, params, buffer, context) -> ProcessStatus` | Realtime audio callback |
| `editor(params: Arc<Params>) -> Option<Box<dyn Editor>>` | Optional Slint editor (feature-gated) |
| State / presets | `encode_state`, `decode_state`, `FactoryPreset`, `FactoryPresetState`, `apply_factory_preset`, `load_preset_file` |
| Latency / tail / render | via `ProcessContext` and extension hooks |

## Core types re-exported by `aura`

- Audio: `AudioBuffer`, `AudioConfig`, `BusLayout`, `ChannelConfig`, `ProcessContext`,
  `ProcessMode`, `ProcessStatus`, `Transport`, `AudioTap`, `MeterSlot`.
- MIDI/notes: `MidiBuffer`, `MidiEvent`, `MidiMessage`, `MidiStatus`, `MidiDialect`,
  `NoteBuffer`, `NoteEvent`, `NoteEventKind`, `NoteExpression`, `NoteNameEntry`,
  `NoteTarget`, `NoteVoice`, `NoteVoiceTable`, `Ump`, `UmpBuffer`, `UmpEvent`,
  `NOTE_UNSPECIFIED`, `append_midi_as_notes`, `append_notes_as_midi`,
  `append_ump_as_notes`, `append_ump_as_midi`, `notes_or_midi`, `note_split_points`.
- Host/editor: `Editor`, `EditorBridge`, `IntoEditor`, `PluginContext`,
  `RawWindowHandle`, `ContextMenuEntry`, `HostTrackInfo`, `RemoteControlsPage`,
  `StateContext`, `WebDevicePanel`, `WebEditor`, `Tuning`, `TuningEvent`, `TuningInfo`.
- Categories: `PluginCategory` (`Effect`, …).
- `PluginInfo::new(name, vendor, version, slug)`; fields include `clap_id`,
  `vst3_id`, `url`, `category`.

## AudioBuffer

- `num_samples()`, `num_inputs()`, `num_outputs()`
- `input(channel) -> &[f32]`, `output(channel) -> &mut [f32]`
- Always handle `channels` beyond the modelled pair: pass input through or
  fill zeros; never leave outputs unwritten.

## Realtime rules (project hard rule)

- No heap allocation, `Mutex`/`RwLock`, file/console I/O, logging, or
  `unwrap()`/panics inside `process()` and callees.
- Advance each smoother once per sample (`raw_smoothed_next()`), shared across
  channels; use `raw_smoothed_current()` for per-block coefficients.
- Nonlinear stages (saturation/distortion/limiter) use `dsp_core::Oversampler`.
- Silence auto-bypass: detect silent input, advance smoothers, pass through or
  zero outputs, reset/decay state cleanly, skip heavy DSP.
- Audio ↔ GUI only via lock-free structures (atomics, `rtrb`/`ringbuf`,
  preallocated buffers).

## State & presets

- `encode_state` / `decode_state` for plugin state round-trip.
- `FactoryPreset`, `FactoryPresetState`, `apply_factory_preset`,
  `load_preset_file` for factory preset discovery/loading.
- `#[persist]` fields are stored in state (UI-only values such as zoom/tab).
