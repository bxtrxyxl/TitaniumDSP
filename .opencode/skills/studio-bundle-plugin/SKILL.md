---
name: studio-bundle-plugin
description: |
  Use for StudioBundle-specific plugin workflow tasks: adding/registering a
  plugin in the CLAP bundle, reference measurements with tools/analyzer,
  clap-validator validation, forking another author's plugin, Ghost Precision
  OLED design tokens, UI scale (UiZoom), specs/STATE updates. Triggers on:
  "add plugin", "new plugin", "register plugin", "bundle-entry",
  "StudioBundle.clap", "clap-validator", "tools/analyzer", "fork-plugin",
  "reference measurements", "STATE.md", "tasks.md", "plugin checklist",
  "новый плагин", "добавить плагин".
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
  env!("CARGO_PKG_VERSION"), slug)`; footer in the settings overlay shows
  author + version (and `FORK` + origin for forks).
- Other author's plugin? Never edit it - fork first:
  `pwsh -File scripts/fork-plugin.ps1 -Source plugins/<other>/<plugin> -As <new-name> -Me <you>`
  (keeps `forked_from`, FORK badge, new CLAP ID).

## 2. Reference & model
- Measure the installed reference with `tools/analyzer` (VST3 via pedalboard);
  save snapshot to `tools/analyzer/references/<plugin>.json`.
- Record source URL + date in `plugins/<author>/<plugin>/NOTES.md`.
- Add unit tests comparing model vs reference; document tolerances.
- Black-box only: no decompiling/repacking, no copying UI/assets/presets.

## 3. UI — Ghost Precision
- Reuse `@oled` (`crates/ui-oled/ui/widgets.slint`) via `ui_oled::compile`;
  canonical reference `design/oled-concepts/01-ghost-precision.slint` (tokens `T`).
- Tokens: canvas `#000000`; transparent panels with `1px rgba(255,255,255,0.16)`
  outline (hover/active `0.36`); radii `14/10/7 px`; only rotary bodies gray
  (`#141414`, rim `#2E2E2E`); text `#F2F2F2`, muted `0.52`, faint `0.24`,
  ghost `0.06`; Noto Sans + JetBrains Mono.
- Service colors only where meaningful (meter zones, EQ dot + readout,
  ACTIVE/BYPASSED): red `#FF2D2D`, amber `#FFB300`, lime `#AAFF00`, cyan
  `#00E5FF`, violet `#B16BFF`, pink `#FF3EA5` (6th EQ band).
- No decorative gradients/shadows; only functional white EQ tint
  (`0.18 -> 0.055 -> 0`) and meter zone gradient allowed. No timers or
  always-running animations; declarative `animate` on property changes is OK.
- Segmented control: single track + one white pill, leading edge 100 ms,
  trailing edge 145 ms with soft overshoot.
- UX: double-click resets, `Shift + drag` fine adjust, live readouts, bypass
  dims content (0.35 opacity, 200 ms) and shows LED + `ACTIVE`/`BYPASSED`.
- Main editor uses `OledTopBar` (name, tagline, status, bypass, gear).
  Metadata/FORK footer lives only inside `OledSettingsOverlay`.
- Every plugin's settings overlay has a `UI SCALE` slider (75/100/125 %,
  `p-scale-step` 0/1/2) wired through `LxSlintEditor::new_with_zoom` +
  `UiZoom` + `apply_ui_zoom(&zoom, |w, h| ctx.request_resize(w, h), pct)`;
  design size matches `UiZoom::new(w, h)` and `preferred-width/height`.

## 4. Done
1. `cargo test --workspace`
2. `cargo build --profile release-plugin -p bundle-entry`
3. Copy `target/release-plugin/studio_bundle.dll` -> `dist/StudioBundle.clap`
4. `clap-validator validate dist/StudioBundle.clap` (no errors)
5. Update `specs/studio-bundle/tasks.md` and `STATE.md`
6. Commit `feat(<plugin>): ...` on `feat/<user>/<short-task>`, open PR to `main`
