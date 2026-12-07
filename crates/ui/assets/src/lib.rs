use anyhow::anyhow;
use gpui::{AssetSource, Result, SharedString};
use rust_embed::RustEmbed;
use std::borrow::Cow;

/// Embed application icon assets for Kosh UI (customized from `longbridge/gpui-kit`, Apache-2.0).
///
/// ```
/// use gpui::*;
/// use kosh_ui_assets::Assets;
///
/// let app = Application::new().with_assets(Assets);
/// ```
#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icons/**/*.svg"]
#[include = "fonts/**/*.ttf"]
#[include = "kosh-app-icon.png"]
pub struct Assets;

/// Curated UTF-8 monospace fonts bundled in the binary (Zed's Lilex first + normal non-bloated editions).
pub const BUNDLED_MONO_FONTS: &[&str] = &[
    "Lilex",
    "JetBrains Mono",
    "Fira Code",
    "Fira Mono",
    "Cascadia Mono",
    "Hack",
    "IBM Plex Mono",
    "Space Mono",
];

/// Curated UI sans-serif & native interface fonts supported in Kosh (Zed's IBM Plex Sans first).
pub const BUNDLED_UI_FONTS: &[&str] = &["IBM Plex Sans", "Inter", ".SystemUIFont", "Ubuntu"];

impl Assets {
    /// Return raw bytes of all bundled cross-platform UTF-8 TTF fonts
    /// so Kosh renders identically across macOS, Windows, and Linux without relying
    /// on system-installed fonts.
    pub fn bundled_fonts() -> Vec<Cow<'static, [u8]>> {
        Self::iter()
            .filter(|path| path.starts_with("fonts/") && path.ends_with(".ttf"))
            .filter_map(|path| Self::get(path.as_ref()).map(|f| f.data))
            .collect()
    }
}

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.is_empty() {
            return Ok(None);
        }

        Self::get(path)
            .map(|f| Some(f.data))
            .ok_or_else(|| anyhow!("could not find asset at path \"{path}\""))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(Self::iter()
            .filter_map(|p| p.starts_with(path).then(|| p.into()))
            .collect())
    }
}
