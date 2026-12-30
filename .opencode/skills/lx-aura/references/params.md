# lx-aura 0.18.1 — Params reference

Source: `lx-aura` 0.18.1 (`src/lib.rs`, `tests/derive_params.rs`), docs.rs/lx-aura/0.18.1.

## Derive attributes

```rust
#[derive(Params)]
struct TestParams {
    #[param(id = 1, name = "Gain", range = "linear(-24, 24)", default = 0.0,
            unit = "db", smooth = "exp(20)")]
    gain: FloatParam,
    #[param(id = 2, name = "Octave", range = "discrete(-2, 2)", default = 0, unit = "st")]
    octave: IntParam,
    #[param(id = 3, name = "Bypass", default = 0)]
    bypass: BoolParam,
    #[param(id = 4, name = "Mode", default = 1)]
    mode: EnumParam<Mode>,
    #[param(id = 5, name = "Cutoff", range = "log(20, 20000)", default = 1000.0,
            unit = "Hz", chunk = false, midi_cc = 74)]
    cutoff: FloatParam,
    #[meter]
    level: MeterSlot,
    #[nested]
    sub: SubParams,
    #[persist]
    ui_scale: RwLock<f64>,
    #[persist = "tab"]
    active_tab: RwLock<u32>,
}
```

- `id` is required and wire-stable. IDs must be unique across nested structs.
- `range`: `linear(min, max)`, `log(min, max)`, `discrete(min, max)`.
- `unit`: e.g. `"db"`, `"Hz"`, `"%"`, `"st"`, `"ms"`.
- `smooth`: `"exp(20)"`, `"linear(...)"` — generates smoothing.
- `flags = "bypass"` (and other `ParamFlags` names) sets CLAP flags.
- `chunk = false` clears the CHUNKED bit (default off); `midi_cc = 74` maps MIDI.
- `#[nested]` flattens child params after own params (declaration order).
- `#[persist]` / `#[persist = "key"]` stores UI-only state in plugin state.
- `#[meter] MeterSlot` exposes meter IDs.

## ParamEnum

```rust
#[derive(Debug, ParamEnum)]
enum Mode {
    Clean,
    #[name = "Crunch+"]
    Crunch,
    Dirt,
}
```

## Generated ParamId enum

`#[derive(Params)]` on `BitcrushParams` generates `BitcrushParamsParamId`
(variants = field names in CamelCase, e.g. `AdcQuality`). Existing plugins do:

```rust
use BitcrushParamsParamId as P;
p.set_normalized(P::Rate.id(), f64::from(v));
p.set_plain(P::Bits.id(), f64::from(v));
let plain = ctx.params.get_plain(P::Bypass.id()).unwrap_or(0.0);
```

## Reading / writing

| Method | Notes |
|--------|-------|
| `param.value()` | Plain value, no smoothing (UI/init only) |
| `param.raw_target()` | Target plain value |
| `param.raw_smoothed_next()` | Advance smoother one sample, return plain value |
| `param.raw_smoothed_current()` | Current smoothed plain value without advancing |
| `params.set_normalized(id, v)` | Clamp + set normalized `0..1` |
| `params.set_plain(id, v)` | Clamp + set plain value |
| `params.get_normalized(id)` | `Option<f64>` |
| `params.get_plain(id)` | `Option<f64>` |
| `params.param_infos()` / `param_infos_static()` | `Vec<ParamInfo>` / static slice |
| `params.count()` | Number of params |
| `params.format_value(id, plain)` | Formatted string |
| `format_param_value` / `parse_param_value` | Free functions |

Normalized mapping: linear `1.0` → max; discrete `-1` of `[-2, 2]` → `0.25`;
enum `1.0` → last variant; bool `0.9` → `true`. Unknown IDs: `None` / no-op.

## Other param types

`ParamFlags`, `ParamInfo`, `ParamRange`, `ParamUnit`, `ParamValueKind`,
`Smoother`, `SmoothingStyle`, `MeterSlot`, `AudioTap`, `MidiSource`,
`FloatParamReadF32` / `FloatParamReadF64` (same method names — don't import both
into one scope; `FloatParamReadF64` is not in the prelude).
