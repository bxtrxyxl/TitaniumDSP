---
name: studio-bundle-plugin
description: |
  Use for StudioBundle-specific plugin workflow tasks: adding/registering a
  plugin in the CLAP bundle, reference measurements with tools/analyzer,
  clap-validator validation, forking another author's plugin, OLED design
  tokens, specs/STATE updates. Triggers on: "add plugin", "new plugin",
  "register plugin", "bundle-entry", "StudioBundle.clap", "clap-validator",
  "tools/analyzer", "fork-plugin", "reference measurements", "STATE.md",
  "tasks.md", "plugin checklist", "новый плагин", "добавить плагин".
---

# StudioBundle Plugin Checklist

Project-specific workflow only. For Rust/AURA/Slint/CLAP APIs use the pinned
skills (`rust-router`, `lx-aura`, `lx-aura-editor`, `slint`, `clap-sys`).

## 1. New plugin (own author folder only)
- Crate: `plugins/<author>/<plugin>` (`rlib`), `Cargo.toml` with `lx-aura`,
  optional `lx-aura-editor` + `slint` behind `backend-wgpu`, `dsp-core`,
  `[build-dependencies] ui-oled`.
- Register in `crates/bundle-entry/Cargo.toml` and `src/lib.rs`.
- CLAP ID: `com.<author>.studio.<slug>`; `PluginInfo::new(name, author,
  env!("CARGO_PKG_VERSION"), slug)`; footer shows author + version.
- Other author's plugin? Never edit it — fork first:
  `pwsh -File scripts/fork-plugin.ps1 -Source plugins/<other>/<plugin> -As <new-name> -Me <you>`
  (keeps `forked_from`, FORK badge, new CLAP ID).

## 2. Reference & model
- Measure the installed reference with `tools/analyzer` (VST3 via pedalboard);
  save snapshot to `tools/analyzer/references/<plugin>.json`.
- Record source URL + date in `plugins/<author>/<plugin>/NOTES.md`.
- Add unit tests comparing model vs reference; document tolerances.
- Black-box only: no decompiling/repacking, no copying UI/assets/presets.

## 3. UI
- Reuse `@oled` (`crates/ui-oled/ui/widgets.slint`) via `ui_oled::compile`.
- Tokens: `#000000` bg, `#0A0A0A`/`#0E0E0E` panels, `#1E1E1E` outline
  (`#333333` active), `#EDEDED` text, `#737373` labels, accent `#FFFFFF`;
  JetBrains Mono numbers; 1.5–2 px arcs; no gradients/shadows/timers.
- Author/version only in settings, not in the main editor chrome.

## 4. Done
1. `cargo test --workspace`
2. `cargo build --profile release-plugin -p bundle-entry`
3. Copy `target/release-plugin/studio_bundle.dll` → `dist/StudioBundle.clap`
4. `clap-validator validate dist/StudioBundle.clap` (no errors)
5. Update `specs/studio-bundle/tasks.md` and `STATE.md`
6. Commit `feat(<plugin>): ...` on `feat/<user>/<short-task>`, open PR to `main`
