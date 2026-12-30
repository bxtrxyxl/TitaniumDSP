---
name: clap-sys
description: |
  CRITICAL: Use for clap-sys 0.6.0 raw CLAP C ABI bindings in StudioBundle:
  clap_plugin_entry, clap_plugin, clap_plugin_descriptor, clap_plugin_factory,
  clap_process, clap_audio_buffer, clap_host, clap_window, CLAP_EXT_* extension
  IDs, clap.params, clap.gui, clap.audio-ports, clap.state, clap.events,
  CLAP_PROCESS_* statuses, CLAP_PARAM_* flags, cstr!, bundle-entry multi-plugin
  factory, vendor/lx-aura-clap patch. Triggers on:
  clap-sys, clap_sys, clap_plugin_entry, clap_plugin_factory,
  CLAP_PLUGIN_FACTORY_ID, clap_plugin_descriptor, clap_process, clap_host,
  clap_window, CLAP_EXT_, CLAP_PROCESS_, CLAP_PARAM_, clap_id, cstr!,
  "CLAP C API", "CLAP entry", "CLAP extension", "plugin factory", "raw CLAP".
---

# clap-sys 0.6.0 Skill (StudioBundle)

> **Version:** clap-sys 0.6.0 (CLAP 1.2.10 headers) | **Last Updated:** 2026-12-31
> Check for updates: https://crates.io/crates/clap-sys

You are an expert at the Rust `clap-sys` crate: raw `#[repr(C)]` bindings to the
CLAP audio plugin API (`#![no_std]`, `unsafe extern "C" fn` function pointers).

## Documentation

- `./references/extensions.md` — `CLAP_EXT_*` IDs and plugin/host extension
  structs (params, gui, audio-ports, state, note-ports, tail, latency, render, …)
- `./references/events.md` — event headers/types, param/note/MIDI/transport
  events, `clap_input_events` / `clap_output_events`, process statuses
- `./references/factory.md` — entry point, plugin factory, preset discovery,
  descriptor, host struct, version

## IMPORTANT: Documentation Completeness Check

Read the relevant reference file(s) before answering. If a reference is
missing/empty, answer from SKILL.md + built-in knowledge and say so.

## How StudioBundle uses it

- Plugins do **not** use `clap-sys` directly; they use `lx-aura` (which wraps
  `lx-aura-clap`). `clap-sys` is a direct dependency of `crates/bundle-entry`
  and of the vendored `vendor/lx-aura-clap` patch.
- `crates/bundle-entry/src/lib.rs` implements the single-file multi-plugin
  bundle entry: `clap_plugin_entry`, `clap_plugin_factory`
  (`CLAP_PLUGIN_FACTORY_ID`), `clap_plugin`, `clap_plugin_descriptor`,
  `clap_host`, `CLAP_VERSION`.
- The vendored `lx-aura-clap` fixes upstream 0.18.1 `static OnceLock` cells in
  generic fns shared across monomorphizations (multi-plugin vtable bug). Keep
  `[patch.crates-io]` and `vendor/lx-aura-clap/STUDIOBUNDLE-PATCH.md` intact.

## Key Patterns

```rust
use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::version::CLAP_VERSION;

#[repr(C)]
pub struct MyEntry { /* must start with clap_plugin_entry */ }

unsafe extern "C" fn init(_plugin_path: *const c_char) -> bool { true }
unsafe extern "C" fn deinit() {}
unsafe extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    // compare with CLAP_PLUGIN_FACTORY_ID via CStr
    core::ptr::null()
}

#[no_mangle]
pub static CLAP_ENTRY: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(init),
    deinit: Some(deinit),
    get_factory: Some(get_factory),
};
```

## API Reference Table

| Item | Meaning |
|------|---------|
| `clap_plugin_entry` | DLL entry: `clap_version`, `init`, `deinit`, `get_factory` |
| `clap_plugin_factory` | `get_plugin_count`, `get_plugin_descriptor`, `create_plugin` |
| `clap_plugin_descriptor` | `id`, `name`, `vendor`, `url`, `version`, `features` (null-terminated C strings) |
| `clap_plugin` | `desc`, `plugin_data`, `init`, `destroy`, `activate`, `process`, `get_extension`, … |
| `clap_host` | Host callbacks: `get_extension`, `request_restart/process/callback` |
| `clap_process` | `steady_time`, `frames_count`, `transport`, audio in/out, events |
| `clap_audio_buffer` | `data32`/`data64`, `channel_count`, `latency`, `constant_mask` |
| `CLAP_VERSION` | `1.2.10`; compare with derived `Ord` |
| `cstr!("...")` | Null-terminated `&'static CStr` literal (internal macro) |
| `CLAP_PROCESS_*` | `ERROR=0`, `CONTINUE=1`, `CONTINUE_IF_NOT_QUIET=2`, `TAIL=3`, `SLEEP=4` |
| `CLAP_EXT_*` | Extension IDs as `&CStr` (see `extensions.md`) |
| `clap_window_handle` | Union: `win32`, `cocoa`, `x11`, `uikit`, `ptr` |

## Deprecated Patterns (Don't Use)

| Deprecated / Wrong | Correct | Notes |
|--------------------|---------|-------|
| `String`/`Vec` in C ABI structs | `#[repr(C)]` + raw pointers/arrays | ABI layout must match C |
| Returning `&CStr` from `get_extension` | `*const c_void` to `'static` struct | Null for unsupported |
| Comparing extension ID with `==` on `*const c_char` | `CStr::from_ptr(id) == CLAP_EXT_*` | Pointer compare is wrong |
| Forgetting `Send`/`Sync` on raw structs | `unsafe impl Send/Sync` where crate does | Matches clap-sys pattern |
| Using `clap-sys` in plugin crates | Use `lx-aura` high-level API | Only bundle-entry/vendor need raw |
| Editing `vendor/lx-aura-clap` without note | Document in `STUDIOBUNDLE-PATCH.md` | Multi-plugin vtable fix |

## When Writing Code

1. Match the C ABI exactly: `#[repr(C)]`, `Option<unsafe extern "C" fn(...)>` for
   nullable callbacks, `*const c_char` for strings.
2. Use `CStr::from_ptr` + `CLAP_EXT_*` / `CLAP_PLUGIN_FACTORY_ID` for ID checks;
   never compare raw pointers.
3. Keep `clap_plugin_descriptor` strings `'static` and null-terminated.
4. For bundle work, follow `crates/bundle-entry/src/lib.rs` and the vendored
   `lx-aura-clap` pattern; validate with `clap-validator validate dist/StudioBundle.clap`.
5. Treat all host-provided pointers as untrusted: null-check before deref.

## When Answering Questions

1. Distinguish raw `clap-sys` ABI questions from `lx-aura` author-API questions
   (use the `lx-aura` skill for the latter).
2. Quote the exact struct/constant from the crate; CLAP 1.2.10 is the pinned
   header version.
3. For extension availability, check the `CLAP_EXT_*` ID and the
   `clap_plugin_*` / `clap_host_*` struct in `references/extensions.md`.
