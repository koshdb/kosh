use anyhow::anyhow;
use gpui::{AssetSource, Result, SharedString};
use rust_embed::RustEmbed;
use std::borrow::Cow;

/// Embed application icon assets for Kosh UI (customized from `longbridge/gpui-kit`, Apache-2.0).
///
/// ```
/// use gpui::*;
/// use ui_assets::Assets;
///
/// let app = Application::new().with_assets(Assets);
/// ```
#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icons/**/*.svg"]
#[include = "fonts/**/*.ttf"]
#[include = "application-icon.png"]
pub struct Assets;

/// Monospace families available to the SQL editor and grid.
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

/// Interface families, including the platform UI font.
pub const BUNDLED_UI_FONTS: &[&str] = &["IBM Plex Sans", "Inter", ".SystemUIFont", "Ubuntu"];

// Registration belongs to this GPUI text system, including when a new
// application reuses the process during testing.
#[derive(Default)]
struct RegisteredFonts(Vec<&'static str>);

impl gpui::Global for RegisteredFonts {}

impl Assets {
    /// Map a bundled UI or monospace font family name to its embedded TTF file prefix.
    fn font_prefix(family: &str) -> Option<&'static str> {
        match family.trim() {
            "Lilex" => Some("fonts/Lilex-"),
            "JetBrains Mono" => Some("fonts/JetBrainsMono-"),
            "Fira Code" => Some("fonts/FiraCode-"),
            "Fira Mono" => Some("fonts/FiraMono-"),
            "Cascadia Mono" => Some("fonts/CascadiaMono-"),
            "Hack" => Some("fonts/Hack-"),
            "IBM Plex Mono" => Some("fonts/IBMPlexMono-"),
            "Space Mono" => Some("fonts/SpaceMono-"),
            "IBM Plex Sans" => Some("fonts/IBMPlexSans-"),
            "Inter" => Some("fonts/Inter-"),
            "Ubuntu" => Some("fonts/Ubuntu-"),
            _ => None,
        }
    }

    /// Return raw bytes of only the requested bundled font family so unused fonts
    /// do not consume CoreText / FreeType / GPU atlas memory until selected.
    pub fn bundled_fonts_for_family(family: &str) -> Vec<Cow<'static, [u8]>> {
        let Some(prefix) = Self::font_prefix(family) else {
            return Vec::new();
        };
        Self::iter()
            .filter(|path| {
                path.starts_with(prefix)
                    && path.ends_with(".ttf")
                    && !path.contains("Italic")
            })
            .filter_map(|path| Self::get(path.as_ref()).map(|f| f.data))
            .collect()
    }

    /// Only use a family for rendering after the text system accepts its faces.
    pub fn ensure_font_family_registered(family: &str, cx: &mut gpui::App) -> bool {
        if family == ".SystemUIFont" {
            return true;
        }
        let Some(prefix) = Self::font_prefix(family) else {
            return false;
        };
        if cx.try_global::<RegisteredFonts>().is_some_and(|loaded| loaded.0.contains(&prefix)) {
            return true;
        }
        let fonts = Self::bundled_fonts_for_family(family);
        if fonts.is_empty() || cx.text_system().add_fonts(fonts).is_err() {
            return false;
        }
        cx.default_global::<RegisteredFonts>().0.push(prefix);
        true
    }

    /// Return raw bytes of all bundled cross-platform UTF-8 TTF fonts.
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
