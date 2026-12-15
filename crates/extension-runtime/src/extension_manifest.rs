use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use driver_plugin_sdk::DriverManifest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionKind {
    #[serde(alias = "lua_plugin")]
    RustScript,
    Theme,
    Driver,
    DialectPack,
    UiProfile,
}

impl ExtensionKind {
    pub fn label(&self) -> &'static str {
        match self {
            ExtensionKind::RustScript => "Rust Script (Rhai)",
            ExtensionKind::Theme => "Theme Pack",
            ExtensionKind::Driver => "DB Driver",
            ExtensionKind::DialectPack => "SQL Dialect",
            ExtensionKind::UiProfile => "UI Layout",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionSnippet {
    pub dialect: String,
    pub trigger: String,
    pub label: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub kind: ExtensionKind,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, alias = "entry_lua")]
    pub entry_script: Option<String>,
    pub theme_file: Option<String>,
    pub driver: Option<DriverManifest>,
    #[serde(default)]
    pub snippets: Vec<ExtensionSnippet>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct LoadedExtension {
    pub manifest: ExtensionManifest,
    pub root_dir: Option<PathBuf>,
    pub status: String,
    pub is_builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomCommand {
    pub id: String,
    pub title: String,
    pub category: String,
    pub sql_template: Option<String>,
    #[serde(default)]
    pub has_script_handler: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GridTextAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl GridTextAlign {
    pub fn label(&self) -> &'static str {
        match self {
            GridTextAlign::Left => "Left",
            GridTextAlign::Center => "Center",
            GridTextAlign::Right => "Right",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridTypeStyle {
    pub align: GridTextAlign,
    /// Color preset ("auto", "cyan", "blue", "emerald", "amber", "purple", "pink", "red", "muted") or `#RRGGBB`.
    pub color: String,
}

impl Default for GridTypeStyle {
    fn default() -> Self {
        Self {
            align: GridTextAlign::Left,
            color: "auto".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridTypeStyles {
    pub numeric: GridTypeStyle,
    pub boolean: GridTypeStyle,
    pub text: GridTypeStyle,
    pub temporal: GridTypeStyle,
    pub identifier: GridTypeStyle,
    pub structured: GridTypeStyle,
    pub binary: GridTypeStyle,
}

impl Default for GridTypeStyles {
    fn default() -> Self {
        Self {
            numeric: GridTypeStyle {
                align: GridTextAlign::Right,
                color: "cyan".to_string(),
            },
            boolean: GridTypeStyle {
                align: GridTextAlign::Center,
                color: "amber".to_string(),
            },
            text: GridTypeStyle {
                align: GridTextAlign::Left,
                color: "auto".to_string(),
            },
            temporal: GridTypeStyle {
                align: GridTextAlign::Left,
                color: "pink".to_string(),
            },
            identifier: GridTypeStyle {
                align: GridTextAlign::Left,
                color: "emerald".to_string(),
            },
            structured: GridTypeStyle {
                align: GridTextAlign::Left,
                color: "purple".to_string(),
            },
            binary: GridTypeStyle {
                align: GridTextAlign::Left,
                color: "muted".to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPreferences {
    pub active_theme_id: String,
    pub layout_preset: String,
    pub ui_font_family: String,
    pub mono_font_family: String,
    pub ui_font_size: f32,
    pub editor_font_size: f32,
    pub grid_row_height: f32,
    pub panel_gap: f32,
    pub ui_density: f32,
    pub page_size: usize,
    pub query_timeout_secs: u64,
    pub border_radius: f32,
    pub show_line_numbers: bool,
    pub show_null_badges: bool,
    pub compact_sidebar: bool,
    pub show_focus_indicator: bool,
    pub focus_border_width: f32,
    pub background_opacity: f32,
    #[serde(default = "default_blur_radius")]
    pub window_blur_radius: f32,
    pub window_backdrop: String,
    #[serde(default)]
    pub fonts_customized: bool,
    #[serde(default = "default_true")]
    pub pin_serial_column: bool,
    #[serde(default = "default_true")]
    pub show_column_types: bool,
    #[serde(default = "default_history_limit")]
    pub max_history_entries: usize,
    #[serde(default)]
    pub explorer_detailed: bool,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default = "default_true")]
    pub include_beta_updates: bool,
    #[serde(default = "default_shelf_position")]
    pub tab_shelf_position: String,
    #[serde(default = "default_toolbar_label_mode")]
    pub toolbar_label_mode: String,
    #[serde(default = "default_grid_view_mode")]
    pub default_grid_view_mode: String,
    #[serde(default = "default_true")]
    pub show_where_bar: bool,
    #[serde(default = "default_progressive_page_size")]
    pub progressive_page_size: usize,
    #[serde(default)]
    pub default_grid_transposed: bool,
    #[serde(default)]
    pub grid_type_styles: GridTypeStyles,
}

fn default_blur_radius() -> f32 {
    0.0
}

fn default_ui_scale() -> f32 {
    1.0
}

fn default_history_limit() -> usize {
    200
}

fn default_shelf_position() -> String {
    "left".to_string()
}

fn default_toolbar_label_mode() -> String {
    "icons".to_string()
}

fn default_grid_view_mode() -> String {
    "table".to_string()
}

fn default_progressive_page_size() -> usize {
    200
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            active_theme_id: "modern-dark".to_string(),
            layout_preset: "datagrip-studio".to_string(),
            ui_font_family: "IBM Plex Sans".to_string(),
            mono_font_family: "Lilex".to_string(),
            ui_font_size: 14.0,
            editor_font_size: 14.0,
            grid_row_height: 29.0,
            panel_gap: 4.0,
            ui_density: 1.0,
            page_size: 500,
            query_timeout_secs: 30,
            border_radius: 6.0,
            show_line_numbers: true,
            show_null_badges: true,
            compact_sidebar: false,
            show_focus_indicator: true,
            focus_border_width: 1.5,
            background_opacity: 1.0,
            window_blur_radius: 0.0,
            window_backdrop: "opaque".to_string(),
            fonts_customized: false,
            pin_serial_column: true,
            show_column_types: true,
            max_history_entries: 200,
            explorer_detailed: false,
            ui_scale: 1.0,
            auto_check_updates: true,
            include_beta_updates: true,
            tab_shelf_position: default_shelf_position(),
            toolbar_label_mode: default_toolbar_label_mode(),
            default_grid_view_mode: default_grid_view_mode(),
            show_where_bar: true,
            progressive_page_size: default_progressive_page_size(),
            default_grid_transposed: false,
            grid_type_styles: GridTypeStyles::default(),
        }
    }
}

pub const STARTER_EXTENSION_TOML: &str = r#"id = "kosh.community-pack"
name = "Community Rhai Starter Pack"
version = "0.2.0"
author = "Amit Anand"
description = "Adds custom themes, DBA SQL snippets, and UI presets in sandboxed pure-Rust Rhai scripts."
kind = "rust_script"
enabled = true
entry_script = "init.rhai"
"#;

pub const STARTER_EXTENSION_RHAI: &str = r##"// Kosh Pure-Rust Rhai Extension API (memory-safe & operation-bounded)
// Customize themes, UI defaults, SQL snippets, and custom commands without native C FFI.

kosh::log("Community Pure-Rust Starter Pack initialized!");

kosh::register_theme(#{
    id: "emerald-aurora",
    name: "Emerald Aurora (Rhai)",
    author: "Amit Anand",
    is_dark: true,
    bg_base: "#101918",
    bg_sidebar: "#152120",
    bg_surface: "#182625",
    bg_elevated: "#203331",
    bg_header: "#162423",
    bg_row_alt: "#14201F",
    border: "#28403D",
    accent: "#10B981",
    accent_muted: "#133C31",
    text_primary: "#E6F4F1",
    text_secondary: "#B6D3CE",
    text_muted: "#6E918B",
    selection_bg: "#174A3D",
    selection_border: "#34D399",
    modified_cell_bg: "#3D3215",
    deleted_row_bg: "#451D22",
    inserted_row_bg: "#153D29",
    null_badge_bg: "#1E302E",
    success: "#34D399",
    warning: "#FBBF24",
    danger: "#F87171"
});

kosh::register_snippet("sql", #{
    trigger: "pg_locks",
    label: "pg_locks (Active PostgreSQL Locks)",
    body: "SELECT pid, state, wait_event_type, wait_event, query FROM pg_stat_activity WHERE state <> 'idle';"
});

kosh::register_snippet("sql", #{
    trigger: "top_tables",
    label: "top_tables (Table Size Inspection)",
    body: "SELECT table_name, table_type FROM information_schema.tables ORDER BY table_name LIMIT 100;"
});

kosh::register_command(#{
    id: "script.explain_slow_query",
    title: "Insert EXPLAIN ANALYZE Template",
    category: "DBA Tools",
    sql_template: "EXPLAIN (ANALYZE, BUFFERS)\nSELECT * FROM customers WHERE tier = 'enterprise';"
});
"##;
