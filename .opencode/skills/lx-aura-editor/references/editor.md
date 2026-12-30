# lx-aura-editor 0.18.1 — AuraSlintEditor reference

Source: `lx-aura-editor` 0.18.1 `src/lib.rs`, README.

## Role

Host-facing `Editor` adapter: bridges a Slint component living on
`aura-baseview` to `aura_core::Editor` for CLAP/VST3/LV2. Window/platform/
renderers stay in `aura-baseview` (re-exported here via `pub use aura_baseview::*`).

## Construction

```rust
AuraSlintEditor::new(
    (800, 600),                 // design logical size (layout coordinates)
    |ctx: PluginContext| {      // build: once when host opens editor
        let ui = AppWindow::new().unwrap();
        // wire callbacks -> ctx.bridge / ctx.params
        ui
    },
    |ui: &AppWindow, ctx: &PluginContext| {
        // sync: every frame, push host param values into the component
    },
)
.resizable(false)               // default: fixed size
.with_min_size((620, 360))
.with_max_size((1240, 720))
.into_editor()                  // Box<dyn Editor>
```

- `BuildFn<C> = Arc<dyn Fn(PluginContext) -> C + Send + Sync>`
- `SyncFn<C> = Arc<dyn Fn(&C, &PluginContext) + Send + Sync>`
- `C: slint::ComponentHandle + 'static`

## Editor trait behavior

| Method | Behavior |
|--------|----------|
| `size()` | `design_size` |
| `open(parent, context)` | Drops previous window, maps host raw handle, opens parented Slint window; catches panics and soft-fails (logs error, editor stays closed, audio continues) |
| `close()` | Closes window, clears native handle |
| `show()` / `hide()` | Forward to window |
| `can_resize()` / `min_size()` / `max_size()` | From builder |
| `set_scale(scale)` | Stores host scale; physical = design × host scale |
| `idle()` | Pumps main-thread callbacks (X11; no-op on Windows/macOS) |
| `native_handle()` | Native widget handle if available |
| `set_size(w, h)` | If resizable: fits to min/max and updates design size; if fixed: re-asserts design size (host chrome must not reflow scene) |

## Scale & sizing

- Plugins use host `set_scale` only (default 1.0), never raw OS DPI:
  `SizePolicy { host_driven_scale: true, … }`.
- `to_physical_px(design, scale)` converts design logical to physical embed px.
- Host resize requests go through `EditorBridge::request_resize(w, h)`.

## Renderer features

Features forward from `lx-aura-baseview`:
- `backend-femtovg-wgpu` — FemtoVG on wgpu (project default, `backend-wgpu`)
- `backend-femtovg-gl` — FemtoVG on OpenGL (alias `backend-femtovg`)
- `backend-skia` — optional
- `backend-software` — optional

`FemtoVG-GL` needs OpenGL 3.2 Core; open failures are soft-fail.

## `PluginContext`

- `params: Arc<P>` — plugin params
- `bridge: Option<Arc<dyn EditorBridge>>` — host bridge (`begin_edit`,
  `set_param`, `end_edit`, `get_param`, `get_param_plain`, `request_resize`, …)
- Cloneable; passed to build/sync closures.

## `@aura` vs `@oled`

Upstream AURA ships `@aura` widgets (knob/meter/slider) and `@material` for
future tool chrome. StudioBundle plugins use the shared `@oled` library
(`crates/ui-oled`) instead; `@material` is not for plugin editors.
