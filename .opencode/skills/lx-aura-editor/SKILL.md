---
name: lx-aura-editor
description: |
  CRITICAL: Use for lx-aura-editor 0.18.1 in StudioBundle: AuraSlintEditor,
  PluginLogic::editor, build/sync closures, PluginContext/EditorBridge,
  LxSlintEditor, LxPluginContext, UiZoom (75/100/125), backend features
  (backend-femtovg-wgpu, backend-femtovg-gl, backend-skia, backend-software),
  aura_baseview re-exports, host parent window, editor sizing/scale. Triggers on:
  lx-aura-editor, aura_editor, AuraSlintEditor, LxSlintEditor, LxPluginContext,
  UiZoom, into_editor, PluginContext, EditorBridge, editor(), backend-wgpu,
  backend-femtovg-wgpu, "editor doesn't open", "UI doesn't resize",
  "window blank", "host scale", "plugin GUI".
---

# lx-aura-editor 0.18.1 Skill (StudioBundle)

> **Version:** lx-aura-editor 0.18.1 | **Last Updated:** 2026-12-31
> Check for updates: https://crates.io/crates/lx-aura-editor

You are an expert at the AURA host-facing editor adapter that embeds a Slint
component (on `aura-baseview`) into CLAP/VST3/LV2 host windows.

## Documentation

- `./references/editor.md` — `AuraSlintEditor`, `PluginContext`, build/sync,
  sizing, scale, soft-fail behavior, re-exports
- `./references/typed-zoom.md` — `LxSlintEditor`, `LxPluginContext`, `UiZoom`,
  `automate()`, discrete helpers

## IMPORTANT: Documentation Completeness Check

Read the relevant reference file(s) before answering. If a reference is
missing/empty, answer from SKILL.md + built-in knowledge and say so.

## How StudioBundle uses it

- Plugin `Cargo.toml`: `lx-aura-editor = { workspace = true, optional = true }`
  and feature `backend-wgpu = ["dep:lx-aura-editor",
  "lx-aura-editor/backend-femtovg-wgpu", "dep:slint"]`.
- `PluginLogic::editor` is gated with `#[cfg(feature = "backend-wgpu")]` and
  returns `Some(aura_editor::AuraSlintEditor::new((W, H), build, sync).into_editor())`.
- `build` creates `AppWindow::new()`, wires Slint callbacks to
  `ctx.params.set_normalized/set_plain`; `sync` reads host values and updates
  `in-out` properties only when they changed (epsilon guard).
- The crate re-exports `aura_baseview::*` (`SlintWindow`, `SizePolicy`,
  `EditorScale`, …), so plugins need only `lx-aura-editor` for UI.

## Key Pattern

```rust
#[cfg(feature = "backend-wgpu")]
fn editor(params: std::sync::Arc<Self::Params>) -> Option<Box<dyn Editor>> {
    Some(
        aura_editor::AuraSlintEditor::new(
            (620, 360),
            |ctx| {
                let ui = AppWindow::new().expect("slint component");
                let p = ctx.params.clone();
                ui.on_rate_changed(move |v| p.set_normalized(P::Rate.id(), f64::from(v)));
                ui
            },
            |ui, ctx| {
                let v = ctx.params.get_plain(P::Rate.id()).unwrap_or(0.0) as f32;
                if (v - ui.get_p_rate()).abs() > 1e-3 { ui.set_p_rate(v); }
            },
        )
        .into_editor(),
    )
}
```

## API Reference Table

| Item | Meaning |
|------|---------|
| `AuraSlintEditor::new((w, h), build, sync)` | Design logical size; build once, sync per frame |
| `.resizable(bool)` / `.with_min_size((w,h))` / `.with_max_size((w,h))` | Host resize policy (default fixed) |
| `.into_editor()` | `Box<dyn Editor>` for `PluginLogic::editor` |
| `PluginContext { params, bridge, … }` | Params `Arc` + optional host `EditorBridge` |
| `LxSlintEditor::new(params, (w,h), build, sync)` | Typed editor with `LxPluginContext<P>` |
| `LxSlintEditor::new_with_zoom(params, UiZoom, build, sync)` | Typed editor with product zoom |
| `UiZoom::new(w, h)` / `with_percent(w, h, pct)` | 75/100/125 % zoom, persisted |
| `LxPluginContext::automate(id, norm)` | begin/set/end edit via bridge (or plain set) |
| `LxPluginContext::get_param/get_param_plain/format_param` | Host-aware reads |
| `discrete_norm(index, count)` / `discrete_index(norm, count)` | Discrete param mapping |
| `aura_baseview::*` | Window/renderer stack re-exports |

## Deprecated Patterns (Don't Use)

| Deprecated / Wrong | Correct | Notes |
|--------------------|---------|-------|
| `egui`/`iced`/other UI toolkit | Slint + `AuraSlintEditor` | AURA scope is Slint only |
| `@material` for plugin editors | `@oled` library | `@material` is future tool chrome |
| Raw OS DPI for plugin scale | Host `set_scale` (`host_driven_scale: true`) | CLAP/VST3 report scaled HWND |
| `unwrap()` on `AppWindow::new()` in prod paths | `.expect(...)` in build closure | Build runs on GUI thread; open is caught |
| Writing properties every frame unconditionally | Epsilon-guarded `set_*` | Avoids UI churn |
| `backend-femtovg` alias confusion | `backend-femtovg-wgpu` (project default) | Alias `backend-femtovg` = GL |

## When Writing Code

1. Keep `editor()` behind `#[cfg(feature = "backend-wgpu")]` and return
   `Option<Box<dyn Editor>>`.
2. Wire every UI callback to `ctx.params` (`set_normalized` for normalized
   controls, `set_plain` for plain values); use `P::<Field>.id()` from the
   generated ParamId enum.
3. In `sync`, read `get_plain`/`get_normalized`, compare with current UI value,
   and only then call the setter; format text via `format_param_value` or
   Slint expressions.
4. Use `LxSlintEditor`/`UiZoom` only when typed `automate()` or 75/100/125 %
   zoom is needed; otherwise stick with `AuraSlintEditor`.
5. Editor open failures are soft-fail (logged, audio continues) — do not panic
   or block audio on UI errors.

## When Answering Questions

1. Separate Slint-language issues (`slint` skill), param/DSP issues
   (`lx-aura` skill), and host-adapter/embedding issues (this skill).
2. Mention the pinned 0.18.1 API; don't suggest newer/older AURA editor APIs.
3. For blank/failed windows, check renderer feature (`backend-femtovg-wgpu`),
   `AppWindow::new()` result, and host scale/size handling.
