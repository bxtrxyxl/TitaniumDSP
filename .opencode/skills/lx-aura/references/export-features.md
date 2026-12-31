# lx-aura 0.18.1 — Export, features, workspace wiring

Source: `lx-aura` 0.18.1 README, `src/lib.rs`, workspace `Cargo.toml`.

## Export macros

- `aura::export!(MyPlugin);` — CLAP entry export (re-export of `aura_clap::export`).
- `aura::export_clap!(MyPlugin);` — explicit CLAP export.
- `export_vst3!` / `export_lv2!` exist behind `vst3` / `lv2` features (not used
  by StudioBundle's CLAP-only bundle).

## Features (umbrella crate `lx-aura`)

| Feature | Effect |
|---------|--------|
| `clap` | `aura::clap` wrapper + `export!` / `export_clap!` |
| `dsp` (default) | `aura::dsp` (`lx-aura-dsp`) |
| `vst3` / `lv2` | Optional format wrappers |
| `default-features = false` | Params-only / headless builds |

StudioBundle pins `lx-aura = { version = "=0.18.1", default-features = false }`
and plugins enable `clap` plus `backend-wgpu` (which enables
`lx-aura-editor/backend-femtovg-wgpu` and `slint`).

## Workspace wiring (StudioBundle)

- Plugin crate: `plugins/<author>/<plugin>`, `crate-type = ["rlib"]`,
  `[build-dependencies] ui-oled`, `[dependencies] lx-aura, lx-aura-editor
  (optional), slint (optional), dsp-core`.
- Register the plugin in `crates/bundle-entry/Cargo.toml` and `src/lib.rs`.
- `[patch.crates-io] lx-aura-clap = { path = "vendor/lx-aura-clap" }` fixes
  upstream 0.18.1 `static OnceLock` cells shared across monomorphizations in
  multi-plugin bundles. Keep the patch; see
  `vendor/lx-aura-clap/STUDIOBUNDLE-PATCH.md`.
- Build: `cargo build --profile release-plugin -p bundle-entry`, copy
  `target/release-plugin/studio_bundle.dll` to `dist/StudioBundle.clap`, then
  `clap-validator validate dist/StudioBundle.clap`.

## Pitfalls

- `use lx_aura::...` fails — the crate's lib name is `aura`.
- `#[derive(Params)]` generated code references `::aura::params::…`, so the
  umbrella crate must be a dependency (not only `lx-aura-params`).
- `FloatParamReadF32` and `FloatParamReadF64` share method names; importing
  both causes E0034. `FloatParamReadF64` is not in the prelude.
- Param IDs are wire-stable: never renumber/reorder existing `id = N`.
- `PluginInfo::new` slug is not the CLAP ID; set `info.clap_id` explicitly
  (`com.<author>.studio.<slug>` in this repo).
