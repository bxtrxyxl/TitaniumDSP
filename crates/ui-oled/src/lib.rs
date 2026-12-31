//! Ghost Precision OLED design system for StudioBundle.
//!
//! Slint sources live in `ui/` and are exposed to plugin build scripts as the
//! `@oled` library (see [`compile`]). Fonts (Noto Sans, JetBrains Mono, OFL)
//! are bundled in `fonts/`.

use std::collections::HashMap;
use std::path::PathBuf;

/// Compile a plugin `.slint` entry with the `@oled` library and bundled fonts.
///
/// Call from `build.rs`:
/// ```ignore
/// fn main() {
///     println!("cargo:rerun-if-changed=ui");
///     ui_oled::compile("ui/main.slint").expect("slint compile");
/// }
/// ```
pub fn compile(entry: impl AsRef<std::path::Path>) -> Result<(), Box<dyn std::error::Error>> {
    // `env!("CARGO_MANIFEST_DIR")` is evaluated when this library is compiled,
    // so it points at `crates/ui-oled` regardless of the calling plugin.
    let ui_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let fonts_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fonts");
    println!("cargo:rerun-if-changed={}", ui_dir.display());
    println!("cargo:rerun-if-changed={}", fonts_dir.display());

    let mut library_paths = HashMap::new();
    library_paths.insert("oled".to_string(), ui_dir.join("widgets.slint"));

    let config = slint_build::CompilerConfiguration::new()
        .with_library_paths(library_paths)
        .with_include_paths(vec![fonts_dir])
        .with_style("fluent".to_string());

    slint_build::compile_with_config(entry, config)
        .map_err(|e| format!("slint compile failed: {e}"))?;
    Ok(())
}

/// Design tokens mirrored from `ui/theme.slint` for Rust-side tests and tooling.
pub mod tokens {
    pub const BG: &str = "#000000";
    pub const OUTLINE: &str = "rgba(255, 255, 255, 0.16)";
    pub const OUTLINE_HI: &str = "rgba(255, 255, 255, 0.36)";
    pub const TEXT: &str = "#F2F2F2";
    pub const MUTED: &str = "rgba(255, 255, 255, 0.52)";
    pub const FAINT: &str = "rgba(255, 255, 255, 0.24)";
    pub const GHOST: &str = "rgba(255, 255, 255, 0.06)";
    pub const DIAL: &str = "#141414";
    pub const DIAL_HI: &str = "#2E2E2E";
    pub const ACCENT: &str = "#FFFFFF";
    pub const SVC_RED: &str = "#FF2D2D";
    pub const SVC_AMBER: &str = "#FFB300";
    pub const SVC_LIME: &str = "#AAFF00";
    pub const SVC_CYAN: &str = "#00E5FF";
    pub const SVC_VIOLET: &str = "#B16BFF";
    pub const SVC_PINK: &str = "#FF3EA5";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_slint_uses_the_token_values() {
        let theme: String = include_str!("../ui/theme.slint")
            .to_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        for token in [
            tokens::BG,
            tokens::OUTLINE,
            tokens::OUTLINE_HI,
            tokens::TEXT,
            tokens::MUTED,
            tokens::FAINT,
            tokens::GHOST,
            tokens::DIAL,
            tokens::DIAL_HI,
            tokens::ACCENT,
            tokens::SVC_RED,
            tokens::SVC_AMBER,
            tokens::SVC_LIME,
            tokens::SVC_CYAN,
            tokens::SVC_VIOLET,
            tokens::SVC_PINK,
        ] {
            let needle: String = token
                .to_lowercase()
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            assert!(theme.contains(&needle), "theme.slint is missing {token}");
        }
    }
}
