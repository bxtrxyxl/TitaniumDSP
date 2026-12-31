//! StudioBundle — one `.clap` file exposing every plugin in the workspace.
//!
//! Each plugin crate is an rlib that returns AURA's single-plugin
//! `clap_plugin_factory` via `clap_factory()`. This cdylib exposes a single
//! `clap_entry` whose factory aggregates all of them: the plugin count is the
//! sum, descriptors are forwarded by flat index, and `create_plugin` asks each
//! plugin factory in turn (only the matching one allocates an instance).

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::version::CLAP_VERSION;

type FactoryGetter = fn() -> *const c_void;

/// Every plugin registered in the bundle. Order defines the flat factory index.
static GETTERS: &[FactoryGetter] = &[
    khs_stereo::clap_factory,
    khs_bitcrush::clap_factory,
    khs_compressor::clap_factory,
    khs_distortion::clap_factory,
    khs_limiter::clap_factory,
    khs_shaper::clap_factory,
    khs_phaser::clap_factory,
    khs_chorus::clap_factory,
    khs_flanger::clap_factory,
    khs_ensemble::clap_factory,
    khs_tapestop::clap_factory,
    khs_air::clap_factory,
    khs_microshift::clap_factory,
];

#[inline]
fn factory_at(index: usize) -> Option<&'static clap_plugin_factory> {
    let getter = GETTERS.get(index)?;
    let ptr = getter();
    if ptr.is_null() {
        return None;
    }
    // SAFETY: each getter returns a pointer to AURA's static `clap_plugin_factory`.
    Some(unsafe { &*(ptr as *const clap_plugin_factory) })
}

fn factories() -> impl Iterator<Item = &'static clap_plugin_factory> {
    (0..GETTERS.len()).filter_map(factory_at)
}

unsafe extern "C" fn bundle_plugin_count(_factory: *const clap_plugin_factory) -> u32 {
    // GETTERS.len() is tiny and constant; `u32::try_from` keeps clippy quiet.
    u32::try_from(GETTERS.len()).unwrap_or(u32::MAX)
}

unsafe extern "C" fn bundle_descriptor(
    _factory: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    let Ok(i) = usize::try_from(index) else {
        return ptr::null();
    };
    let Some(f) = factory_at(i) else {
        return ptr::null();
    };
    // SAFETY: AURA's factory exposes get_plugin_descriptor and only index 0.
    match f.get_plugin_descriptor {
        Some(get) => unsafe { get(f, 0) },
        None => ptr::null(),
    }
}

unsafe extern "C" fn bundle_create_plugin(
    _factory: *const clap_plugin_factory,
    host: *const clap_host,
    plugin_id: *const c_char,
) -> *const clap_plugin {
    if plugin_id.is_null() {
        return ptr::null();
    }
    for f in factories() {
        if let Some(create) = f.create_plugin {
            // SAFETY: forwards the host pointer and id untouched.
            let plugin = unsafe { create(f, host, plugin_id) };
            if !plugin.is_null() {
                return plugin;
            }
        }
    }
    ptr::null()
}

static BUNDLE_FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(bundle_plugin_count),
    get_plugin_descriptor: Some(bundle_descriptor),
    create_plugin: Some(bundle_create_plugin),
};

#[unsafe(no_mangle)]
pub extern "C" fn entry_init(_plugin_path: *const c_char) -> bool {
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn entry_deinit() {}

#[unsafe(no_mangle)]
pub extern "C" fn get_factory(factory_id: *const c_char) -> *const c_void {
    if factory_id.is_null() {
        return ptr::null();
    }
    // SAFETY: host passes a NUL-terminated factory id string.
    let id = unsafe { CStr::from_ptr(factory_id) };
    if id == CLAP_PLUGIN_FACTORY_ID {
        (&raw const BUNDLE_FACTORY).cast::<c_void>()
    } else {
        ptr::null()
    }
}

#[unsafe(no_mangle)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(get_factory),
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    fn descriptors() -> Vec<&'static clap_plugin_descriptor> {
        let factory = unsafe { &*(get_factory(c"clap.plugin-factory".as_ptr()) as *const clap_plugin_factory) };
        let count = unsafe { (factory.get_plugin_count.unwrap())(factory) };
        assert_eq!(count as usize, GETTERS.len());
        (0..count)
            .map(|i| {
                let d = unsafe { (factory.get_plugin_descriptor.unwrap())(factory, i) };
                assert!(!d.is_null(), "descriptor {i} is null");
                unsafe { &*d }
            })
            .collect()
    }

    #[test]
    fn every_plugin_is_registered_with_unique_ids() {
        let descs = descriptors();
        assert_eq!(descs.len(), GETTERS.len());
        let mut ids = std::collections::BTreeSet::new();
        for d in &descs {
            let id = unsafe { CStr::from_ptr(d.id) }.to_str().unwrap().to_owned();
            let name = unsafe { CStr::from_ptr(d.name) }.to_str().unwrap().to_owned();
            let vendor = unsafe { CStr::from_ptr(d.vendor) }.to_str().unwrap().to_owned();
            let version = unsafe { CStr::from_ptr(d.version) }.to_str().unwrap().to_owned();
            assert!(id.starts_with("com.bxtrxyxl.studio."), "id {id}");
            assert!(!name.is_empty(), "empty name for {id}");
            assert_eq!(vendor, "bxtrxyxl");
            assert!(!version.is_empty());
            assert!(ids.insert(id.clone()), "duplicate plugin id {id}");
        }
    }

    #[test]
    fn unknown_plugin_id_returns_null() {
        let factory = unsafe { &*(get_factory(c"clap.plugin-factory".as_ptr()) as *const clap_plugin_factory) };
        let id = CString::new("com.bxtrxyxl.studio.does-not-exist").unwrap();
        let plugin = unsafe {
            (factory.create_plugin.unwrap())(factory, ptr::null(), id.as_ptr())
        };
        assert!(plugin.is_null());
    }

    #[test]
    fn unknown_factory_id_returns_null() {
        assert!(get_factory(c"clap.preset-discovery-factory/plugin".as_ptr()).is_null());
        assert!(get_factory(ptr::null()).is_null());
    }
}
