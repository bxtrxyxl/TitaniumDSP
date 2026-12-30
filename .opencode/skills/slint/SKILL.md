---
name: slint
description: |
  CRITICAL: Use for Slint 1.19.1 UI work in StudioBundle: .slint files, @oled
  library, slint-build / ui_oled::compile, slint::include_modules!, properties,
  callbacks, layouts, fonts, wgpu/FemtoVG editor rendering. Triggers on:
  slint, .slint, AppWindow, OledTheme, OledEncoder, OledSlider, OledToggle,
  OledPanel, OledHeader, PluginFooter, include_modules, slint_build,
  "slint won't compile", "property binding", "callback not firing",
  "layout not filling", "padding ignored", "UI looks rough", Slint UI.
---

# Slint 1.19.1 Skill (StudioBundle)

> **Version:** slint 1.19.1 / slint-build 1.19.1 | **Last Updated:** 2026-12-31
> Check for updates: https://crates.io/crates/slint

You are an expert at the Rust `slint` crate and the `.slint` language as used in
StudioBundle (audio plugin editors on `lx-aura-editor` + `@oled` design system).

## Documentation

Read the matching reference before building in that area:
- `./references/language-and-layout.md` — properties, bindings, layouts, sizing
- `./references/gotchas.md` — exact compiler errors and fixes
- `./references/interop.md` — Rust ↔ Slint (globals, models, callbacks)
- `./references/events-and-overlays.md` — clicks, keys, modifiers, popups
- `./references/icons-and-theming.md` — icons, dark/light theming
- `./references/polish.md` — visual polish checklist for screenshots
- `./references/setup.md` — build wiring (Rust/C++/Node/Python)
- `./references/debugging-and-mcp.md` — slint-viewer, screenshots, MCP
- `./references/licensing.md`, `./references/web-embedding.md` — niche

## IMPORTANT: Documentation Completeness Check

Before answering, read the relevant reference file(s). If a reference is
missing/empty, still answer from SKILL.md + built-in knowledge and say so.

## How StudioBundle wires Slint

- **Compile:** each plugin's `build.rs` calls `ui_oled::compile("ui/main.slint")`
  (`crates/ui-oled/src/lib.rs`), which runs `slint_build::compile_with_config`
  with library path `oled` → `crates/ui-oled/ui/widgets.slint`, include path
  `crates/ui-oled/fonts`, style `"fluent"`.
- **Import in `.slint`:**
  ```slint
  import { OledTheme, OledPanel, OledEncoder, OledSlider, OledToggle, OledHeader, PluginFooter } from "@oled";
  import "NotoSans-Regular.ttf";
  import "NotoSans-Bold.ttf";
  import "JetBrainsMono-Regular.ttf";
  import "JetBrainsMono-Bold.ttf";
  ```
- **Rust side:** `#[cfg(feature = "backend-wgpu")] slint::include_modules!();`
  then `AppWindow::new()`. Generated names: `p-rate-norm` → `get_p_rate_norm` /
  `set_p_rate_norm`; callback `rate-changed` → `on_rate_changed`.
- **Root component:** `export component AppWindow inherits Window` with
  `preferred-width/height`, `min-width/height`, `background: OledTheme.bg`,
  `default-font-family: "Noto Sans"`.
- **Editor host:** `AuraSlintEditor::new((W, H), build, sync)` from
  `lx-aura-editor`; `build` wires callbacks → params, `sync` pushes host values
  into `in-out` properties each frame (guard with epsilon to avoid churn).
- **Design tokens:** `OledTheme.bg` `#000000`, surfaces `#0A0A0A`/`#0E0E0E`,
  outline `#1E1E1E` (`#333333` active), text `#EDEDED`, muted `#737373`,
  accent `#FFFFFF`. Pure black, no gradients/shadows, 1.5–2 px arcs/lines,
  JetBrains Mono for numbers. No always-running timers/animations.
- **No `std-widgets` theme drift:** prefer `@oled` components (`OledEncoder`,
  `OledSlider`, `OledToggle`, `OledButton`, `OledPanel`, `OledHeader`,
  `PluginFooter`) over stock widgets; `Palette` is only a fallback.

## Key Patterns

```slint
export component AppWindow inherits Window {
    in-out property <float> p-mix: 100.0;
    callback mix-changed(float);

    OledSlider {
        label: "MIX";
        minimum: 0.0;
        maximum: 100.0;
        value <=> root.p-mix;
        value-text: round(root.p-mix) + " %";
        changed(v) => { root.mix-changed(v); }
    }
}
```

```rust
// build closure (once per editor open)
let p = ctx.params.clone();
ui.on_mix_changed(move |v| p.set_plain(P::Mix.id(), f64::from(v)));
// sync closure (every frame): only write when changed
if (v - ui.get_p_mix()).abs() > 1e-3 { ui.set_p_mix(v); }
```

## API Reference Table

| Item | Meaning |
|------|---------|
| `in/out/in-out/private property <T> name` | Property directions; `<=>` two-way bind |
| `callback foo(int) -> int;` | Declare; handle `foo(arg) => { … }` |
| `export global Foo { … }` | Shared state / host interop |
| `init => { … }` | One-time setup on creation |
| `if cond : E {}` / `for it[i] in model : E {}` | Element control flow |
| `name := Element { … }` | Element id (no `id` property) |
| `slint::include_modules!()` | Generate Rust types from compiled `.slint` |
| `slint::Timer` / `invoke_from_event_loop` | Timers / cross-thread UI updates |
| `ModelRc<T>` / `VecModel<T>` | `[T]` models in Rust |

## Deprecated Patterns (Don't Use)

| Deprecated / Wrong | Correct | Notes |
|--------------------|---------|-------|
| `em` units | `rem` or `px` | `Invalid unit 'em'` |
| `"Count: {n}"` | `"Count: \{root.n}"` | Backslash-brace interpolation |
| `padding` on `Rectangle`/`Text` | Wrap in a layout | Padding only works on layouts |
| `x: 0; y: 0` inside layouts | Let the layout place it | Explicit `x` overrides layout |
| `hsl(...)` | `hsv(...)`, `oklch(...)`, `rgb()` | No `hsl` |
| `a / b` expecting int division | `.floor()/.round()/.ceil()` | `/` yields float |
| `$0` in callbacks | Named params `changed(v) =>` | Slint has no `$0` |
| Hand-rolled knobs/sliders | `@oled` `OledEncoder`/`OledSlider` | Reuse `crates/ui-oled` |

## When Writing Code

1. Check the pinned version (1.19.1) and existing `@oled` components before adding
   new ones; reuse tokens from `OledTheme`.
2. Bind properties only when overriding defaults; keep `in-out` for two-way
   editor state, `in` for host-pushed text.
3. Use layouts (`VerticalLayout`/`HorizontalLayout`/`GridLayout`) and a
   consistent spacing scale (4/6/8/10/12/14 px as in existing plugins).
4. Keep `.slint` files compact and aligned with the Material OLED True Black
   rules in `AGENTS.md`; no gradients, shadows, or always-running animations.
5. After edits, verify the plugin compiles (`cargo check -p <plugin>`), and
   render/inspect when UI changed.

## When Answering Questions

1. Quote the exact compiler error and match it against `gotchas.md`.
2. Distinguish Slint-language issues from `slint-build`/`ui_oled::compile`
   wiring and from `AuraSlintEditor` host-adapter issues.
3. Prefer `@oled` components and existing plugin patterns over generic
   std-widgets examples.
