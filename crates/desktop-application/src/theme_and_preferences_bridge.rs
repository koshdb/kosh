use gpui::{App, Hsla, Keystroke, Rgba, SharedString, Window, WindowBackgroundAppearance, px};
use database_domain::{EngineKind, EnvironmentTag, Value};
use extension_runtime::{
    GridTypeStyle, GridTypeStyles, KeymapConfig, KoshThemeSpec, UiPreferences,
    parse_hex_color_rgba,
};
use ui_components::{IconName, Theme, ThemeMode, scroll::ScrollbarShow};

/// Global live keymap synced from `ExtensionHost` so every panel & grid
/// honors user-customized keyboard shortcuts and renders accurate hints.
#[derive(Clone, Debug, Default)]
pub struct GlobalKeymap(pub KeymapConfig);

impl gpui::Global for GlobalKeymap {}

pub fn primary_mod_held(mods: gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        mods.platform
    } else {
        mods.control
    }
}

pub fn shortcut_matches(cx: &App, action_id: &str, keystroke: &Keystroke) -> bool {
    let keymap = cx
        .try_global::<GlobalKeymap>()
        .map(|g| &g.0);
    let mod_down = primary_mod_held(keystroke.modifiers);
    match keymap {
        Some(km) => km.matches_action_with_ctrl(
            action_id,
            keystroke.key.as_str(),
            mod_down,
            keystroke.modifiers.control,
            keystroke.modifiers.shift,
            keystroke.modifiers.alt,
        ),
        None => KeymapConfig::default().matches_action_with_ctrl(
            action_id,
            keystroke.key.as_str(),
            mod_down,
            keystroke.modifiers.control,
            keystroke.modifiers.shift,
            keystroke.modifiers.alt,
        ),
    }
}

pub fn shortcut_label(cx: &App, action_id: &str) -> String {
    cx.try_global::<GlobalKeymap>()
        .map(|g| g.0.display_for(action_id))
        .unwrap_or_else(|| KeymapConfig::default().display_for(action_id))
}

#[inline]
pub fn r_xs(cx: &App) -> gpui::Pixels {
    ui_components::ActiveTheme::theme(cx).radius * 0.45
}

#[inline]
pub fn r_sm(cx: &App) -> gpui::Pixels {
    ui_components::ActiveTheme::theme(cx).radius * 0.67
}

#[inline]
pub fn r_md(cx: &App) -> gpui::Pixels {
    ui_components::ActiveTheme::theme(cx).radius
}

#[inline]
pub fn r_lg(cx: &App) -> gpui::Pixels {
    ui_components::ActiveTheme::theme(cx).radius * 1.4
}

#[inline]
pub fn r_pill(cx: &App) -> gpui::Pixels {
    let base = ui_components::ActiveTheme::theme(cx).radius;
    if base <= px(0.1) { px(0.0) } else { px(999.0) }
}

/// Returns adaptive widget `Size` driven by user UI density + UI scale customizations
/// so all buttons, toggles, pills, and compact inputs scale seamlessly together.
#[inline]
pub fn adaptive_control_size(prefs: &UiPreferences) -> ui_components::Size {
    let factor = prefs.ui_density.clamp(0.75, 1.4) * prefs.ui_scale.clamp(0.8, 1.5);
    if factor < 0.90 {
        ui_components::Size::XSmall
    } else if factor <= 1.14 {
        ui_components::Size::Small
    } else if factor <= 1.32 {
        ui_components::Size::Medium
    } else {
        ui_components::Size::Large
    }
}

/// Returns adaptive input/primary-CTA `Size` driven by user UI density + UI scale.
#[inline]
pub fn adaptive_input_size(prefs: &UiPreferences) -> ui_components::Size {
    let factor = prefs.ui_density.clamp(0.75, 1.4) * prefs.ui_scale.clamp(0.8, 1.5);
    if factor < 0.88 {
        ui_components::Size::XSmall
    } else if factor <= 1.08 {
        ui_components::Size::Small
    } else if factor <= 1.28 {
        ui_components::Size::Medium
    } else {
        ui_components::Size::Large
    }
}

/// Scales a base pixel length with user `ui_scale` and `ui_density`.
#[inline]
pub fn scaled_px(base: f32, prefs: &UiPreferences) -> gpui::Pixels {
    px((base * prefs.ui_scale.clamp(0.8, 1.5) * prefs.ui_density.clamp(0.8, 1.35)).round())
}

#[derive(Clone, Debug)]
pub struct ResolvedKoshTheme {
    pub bg_base: Hsla,
    pub bg_sidebar: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_header: Hsla,
    pub bg_modal: Hsla,
    pub bg_popover: Hsla,
    pub bg_sticky: Hsla,
    #[allow(dead_code)]
    pub bg_row_alt: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub accent_muted: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub selection_bg: Hsla,
    pub selection_border: Hsla,
    pub modified_cell_bg: Hsla,
    pub deleted_row_bg: Hsla,
    pub inserted_row_bg: Hsla,
    pub null_badge_bg: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
}

pub fn window_background_for_prefs(prefs: &UiPreferences) -> WindowBackgroundAppearance {
    if prefs.window_backdrop == "vibrant" {
        WindowBackgroundAppearance::Blurred
    } else if prefs.background_opacity < 0.995
        || prefs.window_blur_radius > 0.5
        || matches!(prefs.window_backdrop.as_str(), "transparent" | "blurred")
    {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

pub fn sync_window_backdrop(window: &Window, prefs: &UiPreferences) {
    let appearance = window_background_for_prefs(prefs);
    window.set_background_appearance(appearance);

    #[cfg(target_os = "macos")]
    {
        let radius = if appearance == WindowBackgroundAppearance::Opaque {
            0
        } else {
            (prefs.window_blur_radius.round() as i64).clamp(0, 80)
        };
        apply_macos_cgs_blur(window, radius);
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
fn apply_macos_cgs_blur(window: &Window, radius: i64) {
    use objc::{msg_send, runtime::Object, sel, sel_impl};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSMainConnectionID() -> *mut c_void;
        fn CGSSetWindowBackgroundBlurRadius(
            connection_id: *mut c_void,
            window_id: isize,
            radius: i64,
        ) -> i32;
    }

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    let ns_view = appkit.ns_view.as_ptr() as *mut Object;
    if ns_view.is_null() {
        return;
    }
    unsafe {
        let ns_win: *mut Object = msg_send![ns_view, window];
        if ns_win.is_null() {
            return;
        }
        let win_num: isize = msg_send![ns_win, windowNumber];
        if win_num > 0 {
            let conn = CGSMainConnectionID();
            if !conn.is_null() {
                CGSSetWindowBackgroundBlurRadius(conn, win_num, radius);
            }
        }
    }
}

#[inline]
fn with_opacity(mut c: Hsla, opacity: f32) -> Hsla {
    c.a = (c.a * opacity).clamp(0.0, 1.0);
    c
}

#[inline]
fn solid_bg(mut c: Hsla) -> Hsla {
    c.a = 1.0;
    c
}

impl ResolvedKoshTheme {
    pub fn from_spec_with_opacity(spec: KoshThemeSpec, bg_opacity: f32) -> Self {
        let base_alpha = bg_opacity.clamp(0.0, 1.0);
        // Proportional scaling so lowering opacity to 0% yields full clear transparency,
        // while keeping headers/sidebar subtly distinguishable over wallpaper.
        let bar_alpha = (base_alpha * 1.18).clamp(0.0, 1.0);
        let surface_alpha = (base_alpha * 1.08).clamp(0.0, 1.0);
        let elevated_alpha = if base_alpha >= 0.995 {
            1.0
        } else {
            (base_alpha * 1.12).clamp(0.16, 0.96)
        };
        Self {
            bg_base: with_opacity(hex_hsla(&spec.bg_base), base_alpha),
            bg_sidebar: with_opacity(hex_hsla(&spec.bg_sidebar), bar_alpha),
            bg_surface: with_opacity(hex_hsla(&spec.bg_surface), surface_alpha),
            bg_elevated: with_opacity(hex_hsla(&spec.bg_elevated), elevated_alpha),
            bg_header: with_opacity(hex_hsla(&spec.bg_header), bar_alpha),
            bg_modal: solid_bg(hex_hsla(&spec.bg_elevated)),
            bg_popover: solid_bg(hex_hsla(&spec.bg_elevated)),
            bg_sticky: solid_bg(hex_hsla(&spec.bg_header)),
            bg_row_alt: with_opacity(hex_hsla(&spec.bg_row_alt), base_alpha),
            border: hex_hsla(&spec.border),
            accent: hex_hsla(&spec.accent),
            accent_muted: hex_hsla(&spec.accent_muted),
            text_primary: hex_hsla(&spec.text_primary),
            text_secondary: hex_hsla(&spec.text_secondary),
            text_muted: hex_hsla(&spec.text_muted),
            selection_bg: hex_hsla(&spec.selection_bg),
            selection_border: hex_hsla(&spec.selection_border),
            modified_cell_bg: hex_hsla(&spec.modified_cell_bg),
            deleted_row_bg: hex_hsla(&spec.deleted_row_bg),
            inserted_row_bg: hex_hsla(&spec.inserted_row_bg),
            null_badge_bg: hex_hsla(&spec.null_badge_bg),
            success: hex_hsla(&spec.success),
            warning: hex_hsla(&spec.warning),
            danger: hex_hsla(&spec.danger),
        }
    }
}

pub fn engine_icon(engine: &EngineKind) -> IconName {
    match engine {
        EngineKind::PostgreSql => IconName::DbPostgreSql,
        EngineKind::MySql => IconName::DbMySql,
        EngineKind::MariaDb => IconName::DbMariaDb,
        EngineKind::Sqlite => IconName::DbSqlite,
        EngineKind::LibSql => IconName::DbLibSql,
        EngineKind::DuckDb => IconName::DbDuckDb,
        EngineKind::MongoDb => IconName::DbMongoDb,
        EngineKind::S3 => IconName::Folder,
        EngineKind::RabbitMq => IconName::Inbox,
        EngineKind::Jenkins => IconName::Play,
        EngineKind::Kubernetes => IconName::Layers,
        EngineKind::Redis => IconName::DbRedis,
        EngineKind::Valkey => IconName::DbValkey,
        EngineKind::ClickHouse => IconName::DbClickHouse,
        EngineKind::SqlServer => IconName::DbSqlServer,
        EngineKind::External(_) => IconName::Puzzle,
    }
}

pub fn engine_color(engine: &EngineKind) -> Hsla {
    hex_hsla(engine.accent_hex())
}

pub fn environment_color(tag: EnvironmentTag, theme: &ResolvedKoshTheme) -> Hsla {
    match tag {
        EnvironmentTag::Local => theme.text_muted,
        EnvironmentTag::Development => hex_hsla("#3B82F6"),
        EnvironmentTag::Staging => theme.warning,
        EnvironmentTag::Production => theme.danger,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataTypeCategory {
    Numeric,
    Boolean,
    Text,
    Temporal,
    Identifier,
    Structured,
    Binary,
}

impl DataTypeCategory {
    pub fn all() -> &'static [DataTypeCategory] {
        &[
            DataTypeCategory::Numeric,
            DataTypeCategory::Boolean,
            DataTypeCategory::Text,
            DataTypeCategory::Temporal,
            DataTypeCategory::Identifier,
            DataTypeCategory::Structured,
            DataTypeCategory::Binary,
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            DataTypeCategory::Numeric => "Numbers (Int / Decimal)",
            DataTypeCategory::Boolean => "Boolean",
            DataTypeCategory::Text => "Text / Varchar",
            DataTypeCategory::Temporal => "Date & Time",
            DataTypeCategory::Identifier => "UUID / ObjectId",
            DataTypeCategory::Structured => "JSON / Document",
            DataTypeCategory::Binary => "Binary / Bytes",
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            DataTypeCategory::Numeric => "numeric",
            DataTypeCategory::Boolean => "boolean",
            DataTypeCategory::Text => "text",
            DataTypeCategory::Temporal => "temporal",
            DataTypeCategory::Identifier => "identifier",
            DataTypeCategory::Structured => "structured",
            DataTypeCategory::Binary => "binary",
        }
    }
}

pub const GRID_COLOR_PRESETS: &[(&str, &str, &str)] = &[
    ("auto", "Auto", "#E5E7EB"),
    ("cyan", "Cyan", "#06B6D4"),
    ("blue", "Blue", "#3B82F6"),
    ("emerald", "Emerald", "#10B981"),
    ("amber", "Amber", "#F59E0B"),
    ("purple", "Violet", "#8B5CF6"),
    ("pink", "Pink", "#EC4899"),
    ("red", "Coral", "#EF4444"),
    ("muted", "Muted", "#94A3B8"),
];

pub fn classify_data_type(type_name: &str, value_hint: Option<&Value>) -> DataTypeCategory {
    if let Some(val) = value_hint {
        match val {
            Value::I64(_) | Value::F64(_) | Value::Decimal(_) => return DataTypeCategory::Numeric,
            Value::Bool(_) => return DataTypeCategory::Boolean,
            Value::Json(_) => return DataTypeCategory::Structured,
            Value::Bytes(_) => return DataTypeCategory::Binary,
            Value::Uuid(_) => return DataTypeCategory::Identifier,
            Value::DateTime(_) => return DataTypeCategory::Temporal,
            Value::Null | Value::Text(_) => {}
        }
    }

    let lower = type_name.to_ascii_lowercase();
    let base_lower = lower.trim_end_matches("[]").trim_start_matches('_');
    if lower.contains("[]")
        || lower.starts_with('_')
        || lower.contains("json")
        || lower.contains("document")
        || lower.contains("bson")
        || lower.contains("array")
        || lower.contains("map(")
        || lower.contains("tuple")
        || lower.contains("struct")
        || lower.contains("variant")
        || lower.contains("range")
        || lower.contains("hstore")
        || lower.contains("vector")
    {
        DataTypeCategory::Structured
    } else if base_lower.contains("uuid")
        || base_lower.contains("uniqueidentifier")
        || base_lower.contains("objectid")
        || base_lower == "oid"
        || base_lower.contains("ulid")
    {
        DataTypeCategory::Identifier
    } else if base_lower.contains("bool") || base_lower == "bit" {
        DataTypeCategory::Boolean
    } else if base_lower.contains("byte")
        || base_lower.contains("blob")
        || base_lower.contains("binary")
        || base_lower.contains("bindata")
        || base_lower == "varbit"
    {
        DataTypeCategory::Binary
    } else if base_lower.contains("time")
        || base_lower.contains("date")
        || base_lower.contains("interval")
        || base_lower == "year"
    {
        DataTypeCategory::Temporal
    } else if base_lower.contains("int")
        || base_lower.contains("float")
        || base_lower.contains("double")
        || base_lower.contains("dec")
        || base_lower.contains("num")
        || base_lower.contains("real")
        || base_lower.contains("serial")
        || base_lower.contains("money")
    {
        DataTypeCategory::Numeric
    } else {
        DataTypeCategory::Text
    }
}

pub fn style_for_category(styles: &GridTypeStyles, cat: DataTypeCategory) -> &GridTypeStyle {
    match cat {
        DataTypeCategory::Numeric => &styles.numeric,
        DataTypeCategory::Boolean => &styles.boolean,
        DataTypeCategory::Text => &styles.text,
        DataTypeCategory::Temporal => &styles.temporal,
        DataTypeCategory::Identifier => &styles.identifier,
        DataTypeCategory::Structured => &styles.structured,
        DataTypeCategory::Binary => &styles.binary,
    }
}

pub fn style_for_category_mut(
    styles: &mut GridTypeStyles,
    cat: DataTypeCategory,
) -> &mut GridTypeStyle {
    match cat {
        DataTypeCategory::Numeric => &mut styles.numeric,
        DataTypeCategory::Boolean => &mut styles.boolean,
        DataTypeCategory::Text => &mut styles.text,
        DataTypeCategory::Temporal => &mut styles.temporal,
        DataTypeCategory::Identifier => &mut styles.identifier,
        DataTypeCategory::Structured => &mut styles.structured,
        DataTypeCategory::Binary => &mut styles.binary,
    }
}

pub fn resolve_grid_color(token: &str, theme: &ResolvedKoshTheme) -> Hsla {
    match token.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => theme.text_primary,
        "muted" => theme.text_secondary,
        "cyan" => hex_hsla("#22D3EE"),
        "blue" => hex_hsla("#60A5FA"),
        "emerald" | "green" => hex_hsla("#34D399"),
        "amber" | "yellow" => hex_hsla("#FBBF24"),
        "purple" | "violet" => hex_hsla("#A78BFA"),
        "pink" => hex_hsla("#F472B6"),
        "red" | "coral" => hex_hsla("#F87171"),
        other => hex_hsla(other),
    }
}

pub fn resolve_grid_header_type_color(token: &str, theme: &ResolvedKoshTheme) -> Hsla {
    if token.trim().eq_ignore_ascii_case("auto") || token.trim().is_empty() {
        theme.text_muted
    } else {
        resolve_grid_color(token, theme)
    }
}

pub fn column_type_visual(
    type_name: &str,
    is_pk: bool,
    theme: &ResolvedKoshTheme,
    styles: &GridTypeStyles,
) -> (IconName, Hsla) {
    if is_pk {
        return (IconName::KeyRound, theme.warning);
    }
    let lower = type_name.to_ascii_lowercase();
    if lower.contains("geom")
        || lower.contains("geog")
        || lower == "point"
        || lower == "linestring"
        || lower == "polygon"
        || lower == "multipoint"
        || lower == "multilinestring"
        || lower == "multipolygon"
        || lower == "geometrycollection"
        || lower == "circle"
        || lower == "lseg"
        || lower == "box"
        || lower == "path"
    {
        return (IconName::Map, hex_hsla("#10B981"));
    }
    if lower == "inet" || lower == "cidr" || lower.starts_with("macaddr") {
        return (IconName::Globe, hex_hsla("#3B82F6"));
    }
    let cat = classify_data_type(type_name, None);
    let icon = match cat {
        DataTypeCategory::Numeric => IconName::Hash,
        DataTypeCategory::Boolean => IconName::Check,
        DataTypeCategory::Text => IconName::Columns3,
        DataTypeCategory::Temporal => IconName::Clock,
        DataTypeCategory::Identifier => IconName::Tag,
        DataTypeCategory::Structured => IconName::Braces,
        DataTypeCategory::Binary => IconName::File,
    };
    let st = style_for_category(styles, cat);
    let col = if st.color.eq_ignore_ascii_case("auto") {
        hex_hsla("#06B6D4")
    } else {
        resolve_grid_color(&st.color, theme)
    };
    (icon, col)
}

pub fn hex_hsla(hex: &str) -> Hsla {
    if let Some((r, g, b, a)) = parse_hex_color_rgba(hex) {
        Hsla::from(Rgba {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        })
    } else {
        Hsla::from(Rgba {
            r: 0.12,
            g: 0.13,
            b: 0.15,
            a: 1.0,
        })
    }
}

pub fn apply_theme_and_prefs(spec: &KoshThemeSpec, prefs: &UiPreferences, cx: &mut App) {
    ui_components::input::set_cursor_blink(prefs.blink_cursor, cx);
    let resolved = ResolvedKoshTheme::from_spec_with_opacity(spec.clone(), prefs.background_opacity);
    let mode = if spec.is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };

    Theme::change(mode, None, cx);
    {
        let theme = Theme::global_mut(cx);
        let scale = prefs.ui_scale.clamp(0.85, 1.5);
        theme.font_family = SharedString::from(prefs.ui_font_family.clone());
        theme.font_size = px((prefs.ui_font_size * scale).round().clamp(11.5, 24.0));
        theme.mono_font_family = SharedString::from(prefs.mono_font_family.clone());
        theme.mono_font_size = px((prefs.editor_font_size * scale).round().clamp(11.0, 26.0));
        theme.radius = px(prefs.border_radius);
        theme.radius_lg = if prefs.border_radius <= 0.1 {
            px(0.0)
        } else {
            px((prefs.border_radius * 1.4).min(20.0))
        };
        theme.panel_gap = px(prefs.panel_gap);
        theme.panel_radius = px(prefs.border_radius);
        theme.show_focus_indicator = prefs.show_focus_indicator;
        theme.focus_border_width = px(prefs.focus_border_width);
        theme.single_tab_header_mode = SharedString::from(prefs.single_tab_header_mode.clone());
        theme.scrollbar_show = ScrollbarShow::Always;
        theme.shadow = spec.is_dark;

        theme.colors.background = resolved.bg_base;
        theme.colors.foreground = resolved.text_primary;
        theme.colors.border = resolved.border;
        theme.colors.input = resolved.border;
        theme.colors.ring = resolved.accent;
        theme.colors.accent = resolved.accent;
        theme.colors.accent_foreground = hex_hsla("#FFFFFF");
        theme.colors.primary = resolved.accent;
        theme.colors.primary_hover = resolved.selection_border;
        theme.colors.primary_active = resolved.selection_bg;
        theme.colors.primary_foreground = hex_hsla("#FFFFFF");
        theme.colors.secondary = resolved.bg_surface;
        theme.colors.secondary_hover = resolved.bg_header;
        theme.colors.secondary_active = resolved.selection_bg;
        theme.colors.secondary_foreground = resolved.text_primary;
        theme.colors.muted = resolved.bg_surface;
        theme.colors.muted_foreground = resolved.text_muted;
        theme.colors.popover = resolved.bg_popover;
        theme.colors.popover_foreground = resolved.text_primary;
        theme.colors.sidebar = resolved.bg_sidebar;
        theme.colors.sidebar_border = resolved.border;
        theme.colors.sidebar_foreground = resolved.text_secondary;
        theme.colors.sidebar_accent = resolved.accent_muted;
        theme.colors.sidebar_accent_foreground = resolved.text_primary;
        theme.colors.title_bar = resolved.bg_sidebar;
        theme.colors.title_bar_border = resolved.border;
        theme.colors.tab_bar = resolved.bg_header;
        theme.colors.tab = resolved.bg_header;
        theme.colors.tab_active = resolved.bg_base;
        theme.colors.tab_foreground = resolved.text_muted;
        theme.colors.tab_active_foreground = resolved.text_primary;
        theme.colors.list = resolved.bg_surface;
        theme.colors.list_hover = resolved.bg_elevated;
        theme.colors.list_active = resolved.selection_bg;
        theme.colors.list_active_border = resolved.selection_border;
        theme.colors.selection = Hsla {
            a: if spec.is_dark { 0.36 } else { 0.24 },
            ..resolved.accent
        };
        theme.colors.success = resolved.success;
        theme.colors.warning = resolved.warning;
        theme.colors.danger = resolved.danger;
        theme.colors.scrollbar = gpui::transparent_black();
        theme.colors.scrollbar_thumb = Hsla {
            a: if spec.is_dark { 0.45 } else { 0.38 },
            ..resolved.text_muted
        };
        theme.colors.scrollbar_thumb_hover = Hsla {
            a: 0.85,
            ..resolved.accent
        };
        theme.colors.slider_bar = resolved.accent;
        theme.colors.slider_thumb = resolved.text_primary;
        theme.colors.drag_border = resolved.accent;
        theme.colors.drop_target = Hsla {
            a: 0.16,
            ..resolved.accent
        };
        std::sync::Arc::make_mut(&mut theme.highlight_theme).style.editor_background = None;
    }
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;
    use extension_runtime::{GridTextAlign, KoshThemeSpec};

    #[test]
    fn classify_data_type_covers_sql_bson_and_value_hints() {
        assert_eq!(classify_data_type("int8", None), DataTypeCategory::Numeric);
        assert_eq!(classify_data_type("Decimal128", None), DataTypeCategory::Numeric);
        assert_eq!(classify_data_type("boolean", None), DataTypeCategory::Boolean);
        assert_eq!(classify_data_type("timestamptz", None), DataTypeCategory::Temporal);
        assert_eq!(classify_data_type("ObjectId", None), DataTypeCategory::Identifier);
        assert_eq!(classify_data_type("jsonb", None), DataTypeCategory::Structured);
        assert_eq!(classify_data_type("Document", None), DataTypeCategory::Structured);
        assert_eq!(classify_data_type("bytea", None), DataTypeCategory::Binary);
        assert_eq!(classify_data_type("varchar", None), DataTypeCategory::Text);

        // Runtime Value hint sharpens ambiguous/dynamic columns (SQLite / Mongo / Variant)
        assert_eq!(
            classify_data_type("ANY", Some(&Value::I64(42))),
            DataTypeCategory::Numeric
        );
        assert_eq!(
            classify_data_type("ANY", Some(&Value::Bool(true))),
            DataTypeCategory::Boolean
        );
        assert_eq!(
            classify_data_type("TEXT", Some(&Value::Json("{\"k\":1}".into()))),
            DataTypeCategory::Structured
        );
    }

    #[test]
    fn grid_type_styles_defaults_and_color_resolution_are_consistent() {
        let theme = ResolvedKoshTheme::from_spec_with_opacity(KoshThemeSpec::modern_dark(), 1.0);
        let styles = GridTypeStyles::default();
        assert_eq!(style_for_category(&styles, DataTypeCategory::Numeric).align, GridTextAlign::Right);
        assert_eq!(style_for_category(&styles, DataTypeCategory::Boolean).align, GridTextAlign::Center);
        assert_eq!(style_for_category(&styles, DataTypeCategory::Text).align, GridTextAlign::Left);

        assert_eq!(resolve_grid_color("auto", &theme), theme.text_primary);
        assert_eq!(resolve_grid_header_type_color("auto", &theme), theme.text_muted);
        assert_eq!(resolve_grid_header_type_color("cyan", &theme), hex_hsla("#22D3EE"));
    }

    #[test]
    fn engine_visuals_map_every_builtin_engine() {
        for eng in EngineKind::all_builtin() {
            let _ = engine_icon(eng);
            let _ = engine_color(eng);
            assert!(eng.accent_hex().starts_with('#'));
        }
        assert!(!EngineKind::MongoDb.explorer_uses_schemas());
        assert!(!EngineKind::MySql.explorer_uses_schemas());
        assert!(EngineKind::PostgreSql.explorer_uses_schemas());
        assert_eq!(EngineKind::MongoDb.object_collection_term(), "Collections");
        assert_eq!(EngineKind::Redis.object_collection_term(), "Keyspaces");
    }
}
