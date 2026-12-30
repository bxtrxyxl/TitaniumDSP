# lx-aura-editor 0.18.1 — Typed layer & UiZoom

Source: `lx-aura-editor` 0.18.1 `src/typed.rs`, `src/ui_zoom.rs`.

## `LxPluginContext<P: Params>`

```rust
pub struct LxPluginContext<P: Params + 'static> {
    pub params: Arc<P>,
    pub host: PluginContext,
}
```

| Method | Behavior |
|--------|----------|
| `new(params, host)` | Construct |
| `automate(id, normalized)` | With bridge: `begin_edit` + `set_param` + `end_edit`; without: `params.set_normalized` |
| `get_param(id)` | Bridge `get_param` or `params.get_normalized` (0.0 fallback) |
| `get_param_plain(id)` | Bridge `get_param_plain` or `params.get_plain` (0.0 fallback) |
| `format_param(id)` | `params.format_value(id, plain)` or `"{plain:.2}"` |
| `request_resize(w, h)` | Host `request_resize` via bridge |

Helpers:
- `discrete_norm(index: usize, count: usize) -> f64`
- `discrete_index(norm: f64, count: usize) -> usize`

## `LxSlintEditor<P, C>`

```rust
LxSlintEditor::new(params, (w, h), build, sync)          // UiZoom::new(w, h)
LxSlintEditor::new_with_zoom(params, ui_zoom, build, sync)
    .ui_zoom()                                            // UiZoom clone
    .resizable(bool)
    .into_editor()
```

- `BuildFn<P, C> = Arc<dyn Fn(LxPluginContext<P>) -> C + Send + Sync>`
- `SyncFn<P, C> = Arc<dyn Fn(&C, &LxPluginContext<P>) + Send + Sync>`
- `P: Params + 'static`, `C: ComponentHandle + 'static`
- `resizable(bool)` sets min/max to the zoomed size (fixed at zoomed size).
- Tracks whether host ever called `set_scale`; if not (Bitwig Win32), adopts
  real OS DPI on open.

## `UiZoom`

Product UI zoom (75 / 100 / 125 %) separate from host HiDPI scale.

- `UI_ZOOM_STEPS = [75, 100, 125]`, `UI_ZOOM_DEFAULT = 100`
- `UiZoom::new(design_w, design_h)` — loads saved percent (fallback 100)
- `UiZoom::with_percent(design_w, design_h, percent)` — snaps percent
- `design_size() -> (u32, u32)`
- `percent() -> u32`
- `factor() -> f64`
- `zoomed_size() -> (u32, u32)` — design × zoom
- `scale() -> EditorScale` — host scale × zoom
- `host_scale() -> f64`
- `set_percent(percent)` / `set_host_scale(host)`
- `apply_ui_zoom(...)` — helper to apply zoom to window/host

Layout stays at design logical size; effective content scale is
`host_scale × ui_zoom`; host logical frame is `design × ui_zoom`.
