//! Material OLED True Black design system for StudioBundle.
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
    pub const SURFACE: &str = "#0A0A0A";
    pub const SURFACE_2: &str = "#0E0E0E";
    pub const OUTLINE: &str = "#1E1E1E";
    pub const OUTLINE_ACTIVE: &str = "#333333";
    pub const TEXT: &str = "#EDEDED";
    pub const TEXT_MUTED: &str = "#737373";
    pub const ACCENT: &str = "#FFFFFF";
    pub const ACCENT_CYAN: &str = "#22D3EE";
    pub const ACCENT_INDIGO: &str = "#818CF8";
    pub const ACCENT_AMBER: &str = "#FBBF24";
    pub const ACCENT_ROSE: &str = "#FB7185";
    pub const ACCENT_EMERALD: &str = "#34D399";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_slint_uses_the_token_values() {
        let theme = include_str!("../ui/theme.slint").to_lowercase();
        for hex in [
            tokens::BG,
            tokens::SURFACE,
            tokens::SURFACE_2,
            tokens::OUTLINE,
            tokens::OUTLINE_ACTIVE,
            tokens::TEXT,
            tokens::TEXT_MUTED,
            tokens::ACCENT,
            tokens::ACCENT_CYAN,
            tokens::ACCENT_INDIGO,
            tokens::ACCENT_AMBER,
            tokens::ACCENT_ROSE,
            tokens::ACCENT_EMERALD,
        ] {
            assert!(theme.contains(&hex.to_lowercase()), "theme.slint is missing {hex}");
        }
    }
}
