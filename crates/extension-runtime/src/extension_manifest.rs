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
    #[serde(default, skip_serializing_if = "crate::Contributions::is_empty")]
    pub contributes: crate::Contributions,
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
    pub blink_cursor: bool,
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
    pub update_interval_hours: u32,
    #[serde(default = "default_true")]
    pub include_beta_updates: bool,
    #[serde(default = "default_shelf_position")]
    pub tab_shelf_position: String,
    pub projects: Vec<String>,
    pub active_project: Option<String>,
    #[serde(default)]
    pub shelf_include_console_tabs: bool,
    #[serde(default = "default_single_tab_header_mode")]
    pub single_tab_header_mode: String,
    /// Default for new table tabs. Restored tabs retain their own layout.
    #[serde(default = "default_true")]
    pub open_tables_in_browser: bool,
    #[serde(default = "default_true")]
    pub show_activity_bar: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub hidden_activities: std::collections::BTreeSet<String>,
    #[serde(default = "default_true")]
    pub link_active_panels_only: bool,
    #[serde(default = "default_true")]
    pub link_explorer_to_active_tab: bool,
    #[serde(default)]
    pub auto_reveal_inspector_on_click: bool,
    #[serde(default = "default_true")]
    pub auto_reveal_grid_on_run: bool,
    #[serde(default = "default_toolbar_label_mode")]
    pub toolbar_label_mode: String,
    #[serde(default = "default_grid_view_mode")]
    pub default_grid_view_mode: String,
    #[serde(default = "default_grid_table_preset")]
    pub grid_table_preset: String,
    #[serde(default = "default_grid_lines_mode")]
    pub grid_lines_mode: String,
    #[serde(default = "default_true")]
    pub grid_zebra_striping: bool,
    #[serde(default = "default_grid_null_display")]
    pub grid_null_display: String,
    #[serde(default = "default_grid_bool_style")]
    pub grid_bool_style: String,
    #[serde(default = "default_true")]
    pub grid_active_cell_outline: bool,
    #[serde(default)]
    pub pinned_data_cols: usize,
    #[serde(default = "default_transposed_field_width")]
    pub transposed_field_width: f32,
    #[serde(default = "default_transposed_record_width")]
    pub transposed_record_width: f32,
    #[serde(default = "default_transposed_row_height")]
    pub transposed_row_height: f32,
    #[serde(default = "default_true")]
    pub show_where_bar: bool,
    #[serde(default = "default_progressive_page_size")]
    pub progressive_page_size: usize,
    #[serde(default)]
    pub default_grid_transposed: bool,
    #[serde(default = "default_true")]
    pub show_selection_aggregates: bool,
    #[serde(default = "default_true")]
    pub confirm_destructive_sql: bool,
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
    "auto".to_string()
}

fn default_single_tab_header_mode() -> String {
    "slim".to_string()
}

fn default_toolbar_label_mode() -> String {
    "icons".to_string()
}

fn default_grid_view_mode() -> String {
    "table".to_string()
}

fn default_grid_table_preset() -> String {
    "kosh-modern".to_string()
}

fn default_grid_lines_mode() -> String {
    "both".to_string()
}

fn default_grid_null_display() -> String {
    "NULL".to_string()
}

fn default_grid_bool_style() -> String {
    "text".to_string()
}

fn default_transposed_field_width() -> f32 {
    210.0
}

fn default_transposed_record_width() -> f32 {
    180.0
}

fn default_transposed_row_height() -> f32 {
    34.0
}

fn default_progressive_page_size() -> usize {
    200
}

impl UiPreferences {
    /// Apply a cohesive table style preset matching Kosh Modern, Kosh Classic, DBeaver, or DataGrip
    /// while preserving full independent control over every individual toggle afterwards.
    pub fn apply_table_preset(&mut self, preset: &str) {
        self.grid_table_preset = preset.to_string();
        match preset {
            "kosh-classic" => {
                self.grid_lines_mode = "both".to_string();
                self.grid_zebra_striping = false;
                self.show_null_badges = false;
                self.grid_null_display = "[NULL]".to_string();
                self.grid_bool_style = "text".to_string();
                self.grid_active_cell_outline = true;
                self.show_column_types = true;
                self.pin_serial_column = true;
            }
            "dbeaver" => {
                self.grid_lines_mode = "both".to_string();
                self.grid_zebra_striping = true;
                self.show_null_badges = true;
                self.grid_null_display = "[NULL]".to_string();
                self.grid_bool_style = "checkbox".to_string();
                self.grid_active_cell_outline = true;
                self.show_column_types = true;
                self.pin_serial_column = true;
            }
            "datagrip" => {
                self.grid_lines_mode = "horizontal".to_string();
                self.grid_zebra_striping = true;
                self.show_null_badges = false;
                self.grid_null_display = "null".to_string();
                self.grid_bool_style = "pill".to_string();
                self.grid_active_cell_outline = true;
                self.show_column_types = true;
                self.pin_serial_column = true;
                self.show_where_bar = true;
            }
            _ => {
                self.grid_table_preset = "kosh-modern".to_string();
                self.grid_lines_mode = "both".to_string();
                self.grid_zebra_striping = true;
                self.show_null_badges = true;
                self.grid_null_display = "NULL".to_string();
                self.grid_bool_style = "text".to_string();
                self.grid_active_cell_outline = true;
                self.show_column_types = true;
                self.pin_serial_column = true;
            }
        }
    }
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            active_theme_id: "modern-dark".to_string(),
            layout_preset: "table-workspace".to_string(),
            ui_font_family: "IBM Plex Sans".to_string(),
            mono_font_family: "Lilex".to_string(),
            ui_font_size: 14.0,
            editor_font_size: 14.0,
            grid_row_height: 24.0,
            panel_gap: 1.0,
            ui_density: 1.0,
            page_size: 150,
            query_timeout_secs: 30,
            border_radius: 3.0,
            show_line_numbers: true,
            blink_cursor: false,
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
            update_interval_hours: 6,
            include_beta_updates: true,
            tab_shelf_position: default_shelf_position(),
            projects: Vec::new(),
            active_project: None,
            shelf_include_console_tabs: false,
            single_tab_header_mode: default_single_tab_header_mode(),
            open_tables_in_browser: true,
            show_activity_bar: true,
            hidden_activities: Default::default(),
            link_active_panels_only: true,
            link_explorer_to_active_tab: true,
            auto_reveal_inspector_on_click: false,
            auto_reveal_grid_on_run: true,
            toolbar_label_mode: default_toolbar_label_mode(),
            default_grid_view_mode: default_grid_view_mode(),
            grid_table_preset: default_grid_table_preset(),
            grid_lines_mode: default_grid_lines_mode(),
            grid_zebra_striping: true,
            grid_null_display: default_grid_null_display(),
            grid_bool_style: default_grid_bool_style(),
            grid_active_cell_outline: true,
            pinned_data_cols: 0,
            transposed_field_width: default_transposed_field_width(),
            transposed_record_width: default_transposed_record_width(),
            transposed_row_height: default_transposed_row_height(),
            show_where_bar: true,
            progressive_page_size: default_progressive_page_size(),
            default_grid_transposed: false,
            show_selection_aggregates: true,
            confirm_destructive_sql: true,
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

#[cfg(test)]
mod table_layout_tests {
    use super::UiPreferences;

    #[test]
    fn table_workspace_is_default_without_overriding_saved_layouts() {
        let prefs: UiPreferences = serde_json::from_str("{}").unwrap();
        assert!(prefs.open_tables_in_browser && prefs.show_activity_bar);
        assert_eq!(prefs.layout_preset, "table-workspace");
        for preset in ["vscode-minimal", "datagrip-studio", "dba-split", "side-by-side"] {
            let mut saved: UiPreferences =
                serde_json::from_value(serde_json::json!({ "layout_preset": preset })).unwrap();
            assert_eq!(saved.layout_preset, preset);
            assert!(saved.open_tables_in_browser && saved.show_activity_bar);
            saved.open_tables_in_browser = false;
            saved.show_activity_bar = false;
            assert!(saved.hidden_activities.is_empty());
            saved.hidden_activities.insert("koshdb.mcp/mcp".into());
            let restored: UiPreferences =
                serde_json::from_value(serde_json::to_value(saved).unwrap()).unwrap();
            assert!(!restored.open_tables_in_browser && !restored.show_activity_bar);
            assert!(restored.hidden_activities.contains("koshdb.mcp/mcp"));
            assert_eq!(restored.layout_preset, preset);
        }
    }
}
