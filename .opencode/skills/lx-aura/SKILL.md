---
name: lx-aura
description: |
  CRITICAL: Use for lx-aura 0.18.1 (crate `aura`) plugin authoring in
  StudioBundle: PluginLogic, #[derive(Params)], FloatParam/IntParam/BoolParam/
  EnumParam, ParamEnum, smoothers, export!/export_clap, PluginInfo, clap_id,
  vst3_id, AudioBuffer, ProcessContext, ProcessStatus, state encode/decode,
  factory presets, BusLayout, MIDI/UMP, editor() hook. Triggers on:
  lx-aura, aura::prelude, PluginLogic, derive(Params), #[param, FloatParam,
  BoolParam, EnumParam, ParamEnum, export!, export_clap, PluginInfo, clap_id,
  ProcessStatus, AudioBuffer, raw_smoothed_next, set_normalized, set_plain,
  get_plain, ParamId, "plugin doesn't load", "params not saved",
  "automation broken", "AURA plugin", "CLAP plugin in Rust".
---

# lx-aura 0.18.1 Skill (StudioBundle)

> **Version:** lx-aura 0.18.1 (lib name `aura`) | **Last Updated:** 2026-12-31
> Check for updates: https://crates.io/crates/lx-aura

You are an expert at the Rust `lx-aura` (AURA) plugin framework as pinned in
StudioBundle: CLAP-first, Slint UI via `lx-aura-editor`, realtime-safe DSP.

## Documentation

- `./references/params.md` — `#[derive(Params)]`, attributes, ranges, smoothing,
  ParamId enum, get/set, meters, nested/persist, ParamEnum
- `./references/plugin-logic.md` — `PluginLogic` trait, `PluginInfo`, process,
  buffers, context, state, presets, MIDI/UMP, editor hook
- `./references/export-features.md` — `export!`/`export_clap`, features,
  workspace wiring, vendor `lx-aura-clap` patch, common pitfalls

## IMPORTANT: Documentation Completeness Check

Read the relevant reference file(s) before answering. If a reference is
missing/empty, answer from SKILL.md + built-in knowledge and say so.

## How StudioBundle uses AURA

- Workspace pins `lx-aura = { version = "=0.18.1", default-features = false }`;
  plugins enable `clap` and `backend-wgpu` (which pulls `lx-aura-editor` +
  `slint`). `lx-aura` is the umbrella crate; Rust crate name is `aura`.
- Every plugin is an rlib in `plugins/<author>/<plugin>` with
  `use aura::prelude::*;`, `#[derive(Params)]`, `impl PluginLogic`, and
  `aura::export!(Plugin);` — registered in `crates/bundle-entry`.
- `lx-aura-clap` is patched to `vendor/lx-aura-clap` (multi-plugin bundle
  vtable fix). Do not remove the `[patch.crates-io]` entry.
- DSP rules (AGENTS.md §3): no allocation/locks/I/O/panics in `process()`;
  smooth every param; oversample nonlinear stages; silence auto-bypass.

## Key Patterns

```rust
use aura::prelude::*;

#[derive(Params)]
pub struct MyParams {
    #[param(id = 1, name = "Bypass", default = false, flags = "bypass")]
    pub bypass: BoolParam,
    #[param(id = 2, name = "Gain", range = "linear(-24, 24)", default = 0.0,
            unit = "db", smooth = "exp(20)")]
    pub gain: FloatParam,
}

pub struct MyPlugin;

impl PluginLogic for MyPlugin {
    type Params = MyParams;
    type DspState = ();

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new("My Plugin", "bxtrxyxl", env!("CARGO_PKG_VERSION"), "my-plugin");
        info.clap_id = "com.bxtrxyxl.studio.my-plugin";
        info.vst3_id = "com.bxtrxyxl.studio.my-plugin";
        info.category = PluginCategory::Effect;
        info
    }

    fn init(_p: &MyParams, _sr: f64) -> Self::DspState {}
    fn reset(_s: &mut (), _p: &MyParams, _c: &AudioConfig) {}

    fn process(state: &mut (), params: &MyParams, buffer: &mut AudioBuffer<'_, f32>,
               _ctx: &mut ProcessContext) -> ProcessStatus {
        let n = buffer.num_samples();
        for i in 0..n {
            let g = params.gain.raw_smoothed_next();
            for c in 0..buffer.num_outputs() {
                buffer.output(c)[i] = buffer.input(c)[i] * g;
            }
        }
        ProcessStatus::Continue
    }
}

aura::export!(MyPlugin);
```

## API Reference Table

| Item | Meaning |
|------|---------|
| `#[derive(Params)]` | Generates `Params` impl + `<Struct>ParamId` enum |
| `#[param(id = N, name, range, default, unit, smooth, flags, chunk, midi_cc)]` | Param metadata; `id` required & wire-stable |
| `FloatParam` / `IntParam` / `BoolParam` / `EnumParam<E>` | Param field types |
| `#[derive(ParamEnum)]` + `#[name = "..."]` | Enum param variants |
| `#[meter] MeterSlot` / `#[nested]` / `#[persist]` | Meter, nested params, UI state |
| `params.gain.raw_smoothed_next()` | Per-sample smoothed value (advance once/frame) |
| `params.rate.raw_smoothed_current()` | Current smoothed value (block-rate reads) |
| `params.set_normalized(id, v)` / `set_plain(id, v)` | Host/UI writes |
| `params.get_normalized(id)` / `get_plain(id)` | `Option<f64>` reads |
| `PluginInfo::new(name, vendor, version, slug)` | Descriptor; set `clap_id`, `vst3_id`, `category`, `url` |
| `AudioBuffer::num_inputs/num_outputs/num_samples/input(c)/output(c)` | Audio slices |
| `ProcessContext` | Transport, events, MIDI/UMP, notes, bridge |
| `ProcessStatus::Continue` / `ContinueIfNotQuiet` / `Tail` / `Sleep` | Process return |
| `aura::export!(Plugin)` / `export_clap!(Plugin)` | CLAP entry export |

## Deprecated Patterns (Don't Use)

| Deprecated / Wrong | Correct | Notes |
|--------------------|---------|-------|
| Reordering/renumbering `id = N` | Keep IDs wire-stable | Breaks automation/state |
| `#[param]` without `id` | Always set explicit `id` | Required by derive |
| `params.gain.value()` in `process()` | `raw_smoothed_next()` | `value()` skips smoothing |
| Allocating/`Mutex`/logging in `process()` | Preallocate in `init`/`reset` | Realtime rule |
| Editing `vendor/lx-aura-clap` casually | Keep patch; document changes | Multi-plugin vtable fix |
| `use lx_aura::...` | `use aura::...` | Crate lib name is `aura` |

## When Writing Code

1. Use `aura::prelude::*`; keep `#[param(id = N)]` stable and unique across
   nested structs.
2. Advance each smoother exactly once per sample and share the value across
   channels; use `raw_smoothed_current()` for block-rate coefficient updates.
3. Handle bypass and silence auto-bypass explicitly (advance smoothers, pass
   input through or zero outputs, reset heavy state on silence).
4. Match existing plugin layout: `info()` with `com.bxtrxyxl.studio.<slug>`,
   `init`/`reset`/`process`, `editor()` under `#[cfg(feature = "backend-wgpu")]`.
5. Add unit tests comparing against `tools/analyzer/references/<plugin>.json`.

## When Answering Questions

1. Check whether the issue is param metadata/IDs, smoothing, process realtime
   rules, or export/bundle registration.
2. Prefer the pinned 0.18.1 API; do not suggest newer/older AURA APIs.
3. For UI wiring, defer to the `lx-aura-editor` and `slint` skills.
