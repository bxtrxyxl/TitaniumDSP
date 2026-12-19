# StudioBundle patch for `lx-aura-clap` 0.18.1

Source: crates.io `lx-aura-clap` 0.18.1 (GPL-3.0-or-later, LX Audiolabs).
Wired in through `[patch.crates-io]` in the workspace `Cargo.toml`.

## Why

AURA assumes one plugin per cdylib. In `lx-aura-clap` every CLAP extension
struct (`clap_plugin_params`, `clap_plugin_gui`, `clap_plugin_state`, the
plugin factory, the descriptor, …) is built in a generic function
`fn ext<L: PluginLogic>()` and cached in a `static CELL: OnceLock<T>`.

Rust shares a `static` inside a generic function across **all**
monomorphizations. In a multi-plugin bundle (three `PluginLogic` types linked
into one `StudioBundle.clap`) the first plugin to touch an extension installed
its function pointers in the shared cell, so every plugin got the first
plugin's factory, descriptor, parameter table, GUI vtable, etc.

## What changed

- Added `pub(crate) fn cached<L: 'static, T: 'static>(make) -> &'static T`:
  a `(TypeId<L>, TypeId<T>)`-keyed leak-once cache (main-thread only, host
  calls `get_factory` / extension getters there).
- Replaced every `static CELL: OnceLock<T> … CELL.get_or_init(|| …)` inside a
  generic function (19 in `lib.rs`, 3 in `preset_load.rs`, 1 in `tuning.rs`)
  with `crate::cached::<L, T>(|| …)`.
- `descriptor::<L>` now caches the leaked `DescStorage` per plugin type and
  returns `&storage.desc`; the string/feature pointers stay stable.

No behavioural change for single-plugin cdylibs. Re-check on AURA upgrades: if
upstream fixes this (e.g. via a `TypeId` map or non-generic storage), drop the
patch and the `[patch.crates-io]` section.
