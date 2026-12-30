# clap-sys 0.6.0 — Entry, factory, descriptor, host, version

Source: `clap-sys` 0.6.0 `src/entry.rs`, `src/factory/*.rs`, `src/plugin.rs`,
`src/host.rs`, `src/version.rs`, `src/lib.rs`.

## Entry point

```rust
#[repr(C)]
pub struct clap_plugin_entry {
    pub clap_version: clap_version,
    pub init: Option<unsafe extern "C" fn(plugin_path: *const c_char) -> bool>,
    pub deinit: Option<unsafe extern "C" fn()>,
    pub get_factory: Option<unsafe extern "C" fn(factory_id: *const c_char) -> *const c_void>,
}
```

Exported symbol in StudioBundle's `crates/bundle-entry` is the CLAP entry
(`clap_entry`); the factory ID is `CLAP_PLUGIN_FACTORY_ID = "clap.plugin-factory"`.

## Plugin factory

```rust
pub const CLAP_PLUGIN_FACTORY_ID: &CStr = cstr!("clap.plugin-factory");

#[repr(C)]
pub struct clap_plugin_factory {
    pub get_plugin_count: Option<unsafe extern "C" fn(factory: *const clap_plugin_factory) -> u32>,
    pub get_plugin_descriptor: Option<unsafe extern "C" fn(
        factory: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor>,
    pub create_plugin: Option<unsafe extern "C" fn(
        factory: *const clap_plugin_factory, host: *const clap_host,
        plugin_id: *const c_char) -> *const clap_plugin>,
}
```

Preset discovery factory: `CLAP_PRESET_DISCOVERY_FACTORY_ID =
"clap.preset-discovery-factory/2"` in `factory::preset_discovery`
(`clap_preset_discovery_factory`, provider/descriptor/location/file structs).
Draft factory: `factory::draft::plugin_invalidation`,
`plugin_state_converter`.

## Descriptor & plugin

```rust
#[repr(C)]
pub struct clap_plugin_descriptor {
    pub clap_version: clap_version,
    pub id: *const c_char,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub manual_url: *const c_char,
    pub support_url: *const c_char,
    pub version: *const c_char,
    pub description: *const c_char,
    pub features: *const *const c_char,   // null-terminated array
}

#[repr(C)]
pub struct clap_plugin {
    pub desc: *const clap_plugin_descriptor,
    pub plugin_data: *mut c_void,
    pub init: Option<unsafe extern "C" fn(*const clap_plugin) -> bool>,
    pub destroy: Option<unsafe extern "C" fn(*const clap_plugin)>,
    pub activate: Option<unsafe extern "C" fn(*const clap_plugin, f64, u32, u32) -> bool>,
    pub deactivate: Option<unsafe extern "C" fn(*const clap_plugin)>,
    pub start_processing: Option<unsafe extern "C" fn(*const clap_plugin) -> bool>,
    pub stop_processing: Option<unsafe extern "C" fn(*const clap_plugin)>,
    pub reset: Option<unsafe extern "C" fn(*const clap_plugin)>,
    pub process: Option<unsafe extern "C" fn(*const clap_plugin, *const clap_process) -> clap_process_status>,
    pub get_extension: Option<unsafe extern "C" fn(*const clap_plugin, *const c_char) -> *const c_void>,
    pub on_main_thread: Option<unsafe extern "C" fn(*const clap_plugin)>,
}
```

## Host & version

```rust
#[repr(C)]
pub struct clap_host {
    pub clap_version: clap_version,
    pub host_data: *mut c_void,
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub url: *const c_char,
    pub version: *const c_char,
    pub get_extension: Option<unsafe extern "C" fn(*const clap_host, *const c_char) -> *const c_void>,
    pub request_restart: Option<unsafe extern "C" fn(*const clap_host)>,
    pub request_process: Option<unsafe extern "C" fn(*const clap_host)>,
    pub request_callback: Option<unsafe extern "C" fn(*const clap_host)>,
}
```

`clap_version { major, minor, revision }` derives `PartialEq, Eq, PartialOrd,
Ord`; `CLAP_VERSION = 1.2.10`; `clap_version_is_compatible(v)` requires
`major >= 1`.

## Misc

- `cstr!` macro (crate-internal) builds a null-terminated `CStr` literal.
- `clap_id = u32`; `CLAP_NAME_SIZE` / `CLAP_PATH_SIZE` in `string_sizes`.
- `#![no_std]` crate: use `core::ffi::{c_char, c_void, CStr}`.
- Many raw structs have `unsafe impl Send/Sync`; follow the same pattern for
  wrappers stored in statics.
