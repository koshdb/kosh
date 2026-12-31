use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutCategory {
    General,
    Editor,
    Navigation,
    DataGrid,
}

impl ShortcutCategory {
    pub fn label(&self) -> &'static str {
        match self {
            ShortcutCategory::General => "Workspace & Panels",
            ShortcutCategory::Editor => "SQL Console",
            ShortcutCategory::Navigation => "Navigation & Focus",
            ShortcutCategory::DataGrid => "Data Grid & Editing",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ShortcutDescriptor {
    pub id: &'static str,
    pub label: &'static str,
    pub category: ShortcutCategory,
    pub default_binding: &'static str,
}

pub const SHORTCUT_DESCRIPTORS: &[ShortcutDescriptor] = &[
    ShortcutDescriptor {
        id: "grid_select_matching",
        label: "Select matching values in this column",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Alt+a",
    },
    ShortcutDescriptor {
        id: "focus_inspector",
        label: "Focus inspector",
        category: ShortcutCategory::General,
        default_binding: "Mod+i",
    },
    ShortcutDescriptor {
        id: "shortcuts_help",
        label: "Keyboard shortcuts",
        category: ShortcutCategory::General,
        default_binding: "Mod+Shift+/",
    },
    ShortcutDescriptor {
        id: "connection_sessions",
        label: "Manage connection sessions",
        category: ShortcutCategory::General,
        default_binding: "Mod+Alt+c",
    },
    ShortcutDescriptor {
        id: "schema_diagram",
        label: "Schema diagram",
        category: ShortcutCategory::General,
        default_binding: "Mod+Alt+d",
    },
    ShortcutDescriptor {
        id: "keyboard_layout",
        label: "Choose keyboard layout",
        category: ShortcutCategory::General,
        default_binding: "Mod+Alt+k",
    },
    ShortcutDescriptor {
        id: "marketplace",
        label: "Marketplace · Drivers and themes",
        category: ShortcutCategory::General,
        default_binding: "Mod+Alt+m",
    },
    ShortcutDescriptor {
        id: "search_everywhere",
        label: "Search Everywhere",
        category: ShortcutCategory::General,
        default_binding: "Mod+k",
    },
    ShortcutDescriptor {
        id: "quick_open",
        label: "Quick Open (Files, Tables & SQL Tabs)",
        category: ShortcutCategory::General,
        default_binding: "Mod+p",
    },
    ShortcutDescriptor {
        id: "search_panel_tabs",
        label: "Switch Dock Panel Tabs",
        category: ShortcutCategory::General,
        default_binding: "Mod+Shift+p",
    },
    ShortcutDescriptor {
        id: "open_connection_modal",
        label: "New Database Connection",
        category: ShortcutCategory::General,
        default_binding: "Mod+Shift+o",
    },
    ShortcutDescriptor {
        id: "open_theme_studio",
        label: "UI, Fonts & Shortcuts Studio",
        category: ShortcutCategory::General,
        default_binding: "Mod+,",
    },
    ShortcutDescriptor {
        id: "open_tools_drawer",
        label: "Open Micro-Tools",
        category: ShortcutCategory::General,
        default_binding: "Mod+Shift+m",
    },
    ShortcutDescriptor {
        id: "toggle_left_dock",
        label: "Toggle Schema Explorer Dock",
        category: ShortcutCategory::General,
        default_binding: "Mod+b",
    },
    ShortcutDescriptor {
        id: "toggle_bottom_dock",
        label: "Toggle Inspector / Messages Dock",
        category: ShortcutCategory::General,
        default_binding: "Mod+j",
    },
    ShortcutDescriptor {
        id: "toggle_right_dock",
        label: "Toggle Properties Dock",
        category: ShortcutCategory::General,
        default_binding: "Mod+Shift+b",
    },
    ShortcutDescriptor {
        id: "cancel_or_close",
        label: "Cancel Edit / Close Overlay",
        category: ShortcutCategory::General,
        default_binding: "Escape",
    },
    ShortcutDescriptor {
        id: "run_query",
        label: "Execute Statement at Cursor / Selection",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+Enter",
    },
    ShortcutDescriptor {
        id: "run_all_query",
        label: "Execute Entire Script",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+Shift+Enter",
    },
    ShortcutDescriptor {
        id: "toggle_comment",
        label: "Toggle Line Comment",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+/",
    },
    ShortcutDescriptor {
        id: "duplicate_line",
        label: "Duplicate Line / Selection",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+d",
    },
    ShortcutDescriptor {
        id: "select_label",
        label: "Select Interface Text",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+Shift+y",
    },
    ShortcutDescriptor {
        id: "move_line_up",
        label: "Move Lines Up",
        category: ShortcutCategory::Editor,
        default_binding: "Alt+Up",
    },
    ShortcutDescriptor {
        id: "move_line_down",
        label: "Move Lines Down",
        category: ShortcutCategory::Editor,
        default_binding: "Alt+Down",
    },
    ShortcutDescriptor {
        id: "refresh_catalog",
        label: "Refresh Schema / Active Query",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+r",
    },
    ShortcutDescriptor {
        id: "grid_jump_relation",
        label: "Jump to Referenced Relation (IN ...)",
        category: ShortcutCategory::DataGrid,
        default_binding: "F4",
    },
    ShortcutDescriptor {
        id: "explain_query",
        label: "Explain Query Plan",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+Shift+e",
    },
    ShortcutDescriptor {
        id: "format_sql",
        label: "Format SQL",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+Shift+f",
    },
    ShortcutDescriptor {
        id: "save_query",
        label: "Save Active Query",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+s",
    },
    ShortcutDescriptor {
        id: "save_query_as",
        label: "Save Active Query As...",
        category: ShortcutCategory::Editor,
        default_binding: "Mod+Shift+s",
    },
    ShortcutDescriptor {
        id: "new_query_tab",
        label: "New SQL Query Tab",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+t",
    },
    ShortcutDescriptor {
        id: "close_active_tab",
        label: "Close Active SQL Tab",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+w",
    },
    ShortcutDescriptor {
        id: "next_tab",
        label: "Next Tab in Focused Panel",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+Alt+Right",
    },
    ShortcutDescriptor {
        id: "prev_tab",
        label: "Previous Tab in Focused Panel",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+Alt+Left",
    },
    ShortcutDescriptor {
        id: "focus_sql_editor",
        label: "Focus SQL Console",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+1",
    },
    ShortcutDescriptor {
        id: "focus_data_grid",
        label: "Focus Data Grid",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+2",
    },
    ShortcutDescriptor {
        id: "focus_explorer",
        label: "Focus Schema Explorer",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+3",
    },
    ShortcutDescriptor {
        id: "open_worksheet",
        label: "SQL and grid together",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+4",
    },
    ShortcutDescriptor {
        id: "open_files",
        label: "S3 files and folders",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+5",
    },
    ShortcutDescriptor {
        id: "focus_activities",
        label: "Focus extension activities",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+9",
    },
    ShortcutDescriptor {
        id: "open_projects",
        label: "Switch projects",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+6",
    },
    ShortcutDescriptor {
        id: "focus_packages",
        label: "Find extensions, drivers and themes",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+7",
    },
    ShortcutDescriptor {
        id: "open_table_view",
        label: "Show table view",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+8",
    },
    ShortcutDescriptor {
        id: "toggle_panel_window",
        label: "Pop Out or Dock Panel",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+Alt+o",
    },
    ShortcutDescriptor {
        id: "focus_next_panel",
        label: "Focus Next Dock Panel",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+Alt+Down",
    },
    ShortcutDescriptor {
        id: "focus_prev_panel",
        label: "Focus Previous Dock Panel",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+Alt+Up",
    },
    ShortcutDescriptor {
        id: "focus_panel_left",
        label: "Focus Panel Left",
        category: ShortcutCategory::Navigation,
        default_binding: if cfg!(target_os = "macos") {
            "Ctrl+Alt+Left"
        } else {
            "Shift+Alt+Left"
        },
    },
    ShortcutDescriptor {
        id: "focus_panel_right",
        label: "Focus Panel Right",
        category: ShortcutCategory::Navigation,
        default_binding: if cfg!(target_os = "macos") {
            "Ctrl+Alt+Right"
        } else {
            "Shift+Alt+Right"
        },
    },
    ShortcutDescriptor {
        id: "focus_panel_up",
        label: "Focus Panel Up",
        category: ShortcutCategory::Navigation,
        default_binding: if cfg!(target_os = "macos") {
            "Ctrl+Alt+Up"
        } else {
            "Shift+Alt+Up"
        },
    },
    ShortcutDescriptor {
        id: "focus_panel_down",
        label: "Focus Panel Down",
        category: ShortcutCategory::Navigation,
        default_binding: if cfg!(target_os = "macos") {
            "Ctrl+Alt+Down"
        } else {
            "Shift+Alt+Down"
        },
    },
    ShortcutDescriptor {
        id: "find_in_tab",
        label: "Find / Filter in Active Tab",
        category: ShortcutCategory::Navigation,
        default_binding: "Mod+f",
    },
    ShortcutDescriptor {
        id: "grid_edit_cell",
        label: "Edit Active Cell",
        category: ShortcutCategory::DataGrid,
        default_binding: "F2",
    },
    ShortcutDescriptor {
        id: "grid_set_null",
        label: "Set Cell(s) to NULL",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Shift+n",
    },
    ShortcutDescriptor {
        id: "grid_add_row",
        label: "Insert New Row",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+n",
    },
    ShortcutDescriptor {
        id: "grid_delete_rows",
        label: "Delete Selected Row(s)",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Backspace",
    },
    ShortcutDescriptor {
        id: "grid_commit_changes",
        label: "Commit Pending Grid Changes",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+s",
    },
    ShortcutDescriptor {
        id: "grid_undo",
        label: "Undo Last Staged Grid Change",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+z",
    },
    ShortcutDescriptor {
        id: "grid_discard_changes",
        label: "Discard Pending Grid Changes",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Shift+z",
    },
    ShortcutDescriptor {
        id: "grid_copy",
        label: "Copy Cell / Selection (TSV)",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+c",
    },
    ShortcutDescriptor {
        id: "grid_copy_insert_sql",
        label: "Copy Selection as SQL INSERT",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Shift+c",
    },
    ShortcutDescriptor {
        id: "grid_paste",
        label: "Paste into Cell / Range",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+v",
    },
    ShortcutDescriptor {
        id: "grid_select_all",
        label: "Select All Visible Cells",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+a",
    },
    ShortcutDescriptor {
        id: "grid_focus_filter",
        label: "Focus Grid Filter Bar",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+f",
    },
    ShortcutDescriptor {
        id: "grid_refresh",
        label: "Refresh Table / Query Result",
        category: ShortcutCategory::DataGrid,
        default_binding: "F5",
    },
    ShortcutDescriptor {
        id: "grid_prev_page",
        label: "Previous Result Page",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+[",
    },
    ShortcutDescriptor {
        id: "grid_next_page",
        label: "Next Result Page",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+]",
    },
    ShortcutDescriptor {
        id: "grid_jump_fk",
        label: "Jump Foreign Key Relation",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+g",
    },
    ShortcutDescriptor {
        id: "grid_transpose",
        label: "Transpose Grid Rows & Columns",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Shift+t",
    },
    ShortcutDescriptor {
        id: "grid_column_search",
        label: "Search / Jump Grid Columns",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Shift+l",
    },
    ShortcutDescriptor {
        id: "grid_focus_where",
        label: "Focus Top WHERE Clause Bar",
        category: ShortcutCategory::DataGrid,
        default_binding: "Mod+Shift+w",
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedShortcut {
    pub primary_mod: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: String,
}

impl ParsedShortcut {
    pub fn parse(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut primary_mod = false;
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut key_part: Option<String> = None;

        for raw in trimmed.split('+') {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_ascii_lowercase().as_str() {
                "mod" | "cmd" | "super" => primary_mod = true,
                "ctrl" | "control" => {
                    if cfg!(target_os = "macos") {
                        ctrl = true;
                    } else {
                        primary_mod = true;
                    }
                }
                "shift" => shift = true,
                "alt" | "opt" | "option" => alt = true,
                other => {
                    key_part = Some(normalize_key_name(other));
                }
            }
        }

        key_part.map(|key| Self {
            primary_mod,
            ctrl,
            shift,
            alt,
            key,
        })
    }

    pub fn canonical_string(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.primary_mod {
            parts.push("Mod");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        let key_display = pretty_key_token(&self.key);
        if parts.is_empty() {
            key_display
        } else {
            format!("{}+{}", parts.join("+"), key_display)
        }
    }

    pub fn matches(&self, key: &str, primary_mod: bool, shift: bool, alt: bool) -> bool {
        self.matches_with_ctrl(key, primary_mod, false, shift, alt)
    }

    pub fn matches_with_ctrl(
        &self,
        key: &str,
        primary_mod: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        let ctrl_held = if cfg!(target_os = "macos") { ctrl } else { false };
        self.primary_mod == primary_mod
            && self.ctrl == ctrl_held
            && self.shift == shift
            && self.alt == alt
            && self.key == normalize_key_name(key)
    }

    pub fn display_label(&self) -> String {
        let is_mac = cfg!(target_os = "macos");
        if is_mac {
            let mut out = String::new();
            if self.ctrl {
                out.push('⌃');
            }
            if self.alt {
                out.push('⌥');
            }
            if self.shift {
                out.push('⇧');
            }
            if self.primary_mod {
                out.push('⌘');
            }
            out.push_str(&pretty_key_token(&self.key));
            out
        } else {
            let mut parts: Vec<String> = Vec::new();
            if self.primary_mod {
                parts.push("Ctrl".to_string());
            }
            if self.shift {
                parts.push("Shift".to_string());
            }
            if self.alt {
                parts.push("Alt".to_string());
            }
            parts.push(pretty_key_token(&self.key));
            parts.join("+")
        }
    }
}

fn normalize_key_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "return" | "enter" => "enter".to_string(),
        "esc" | "escape" => "escape".to_string(),
        "backspace" => "backspace".to_string(),
        "delete" | "del" => "delete".to_string(),
        "space" | " " => "space".to_string(),
        "arrowleft" | "left" => "left".to_string(),
        "arrowright" | "right" => "right".to_string(),
        "arrowup" | "up" => "up".to_string(),
        "arrowdown" | "down" => "down".to_string(),
        "comma" => ",".to_string(),
        "period" => ".".to_string(),
        other => other.to_string(),
    }
}

fn pretty_key_token(norm: &str) -> String {
    match norm {
        "enter" => "Enter".to_string(),
        "escape" => "Esc".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" => "Del".to_string(),
        "space" => "Space".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        s if s.starts_with('f') && s[1..].chars().all(|c| c.is_ascii_digit()) => {
            s.to_ascii_uppercase()
        }
        s if s.len() == 1 => s.to_ascii_lowercase(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeymapConfig {
    pub bindings: BTreeMap<String, String>,
    pub preset: String,
}

impl Default for KeymapConfig {
    fn default() -> Self {
        let mut bindings = BTreeMap::new();
        for desc in SHORTCUT_DESCRIPTORS {
            bindings.insert(desc.id.to_string(), desc.default_binding.to_string());
        }
        Self { bindings, preset: "Kosh".into() }
    }
}

fn preset_binding(preset: &str, desc: &ShortcutDescriptor) -> &'static str {
    match (preset, desc.id) {
        ("VS Code", "search_everywhere") => "Mod+Shift+p",
        ("VS Code", "search_panel_tabs") => "Mod+k",
        ("VS Code", "format_sql") => "Shift+Alt+f",
        ("VS Code", "duplicate_line") => "Shift+Alt+Down",
        ("VS Code", "focus_panel_down") if !cfg!(target_os = "macos") => "Mod+Shift+Alt+Down",
        ("DataGrip", "search_everywhere") => "Mod+Shift+a",
        ("DataGrip", "quick_open") => "Mod+Shift+o",
        ("DataGrip", "open_connection_modal") => "Mod+Alt+n",
        ("DataGrip", "format_sql") => "Mod+Alt+l",
        ("DBeaver", "run_all_query") => "Alt+x",
        ("DBeaver", "open_connection_modal") => "Mod+Shift+d",
        ("DBeaver", "format_sql") => "Mod+Shift+f",
        _ => desc.default_binding,
    }
}

impl KeymapConfig {
    /// Show the binding that switching layouts would actually install.
    pub fn preview_shortcut(&self, preset: &str, action_id: &str) -> String {
        let current = self.binding(action_id);
        let raw = SHORTCUT_DESCRIPTORS.iter()
            .find(|desc| desc.id == action_id && current == preset_binding(&self.preset, desc))
            .map_or(current, |desc| preset_binding(preset, desc));
        ParsedShortcut::parse(raw)
            .map(|key| key.display_label())
            .unwrap_or_else(|| raw.to_owned())
    }

    pub fn apply_preset(&mut self, preset: &str) {
        for desc in SHORTCUT_DESCRIPTORS {
            if self.binding(desc.id) == preset_binding(&self.preset, desc) {
                self.set_binding(desc.id, preset_binding(preset, desc));
            }
        }
        self.preset = preset.into();
    }

    /// Ensure every known shortcut descriptor has an entry (preserving user overrides).
    pub fn ensure_defaults(&mut self) {
        for desc in SHORTCUT_DESCRIPTORS {
            self.bindings
                .entry(desc.id.to_string())
                .or_insert_with(|| preset_binding(&self.preset, desc).to_string());
        }
    }

    pub fn binding(&self, action_id: &str) -> &str {
        if let Some(val) = self.bindings.get(action_id) {
            return val.as_str();
        }
        SHORTCUT_DESCRIPTORS
            .iter()
            .find(|d| d.id == action_id)
            .map(|d| d.default_binding)
            .unwrap_or("")
    }

    pub fn set_binding(&mut self, action_id: &str, shortcut: impl Into<String>) {
        self.bindings.insert(action_id.to_string(), shortcut.into());
    }

    /// Reset any unsafe bare navigation/editing bindings (like `"Right"` or `"Up"`)
    /// that would steal DataGrid arrow/cell navigation back to defaults.
    pub fn sanitize(&mut self) -> bool {
        let mut changed = false;
        for desc in SHORTCUT_DESCRIPTORS {
            if desc.id == "cancel_or_close" {
                continue;
            }
            let cur = self.binding(desc.id).to_string();
            if let Some(p) = ParsedShortcut::parse(&cur)
                && !p.primary_mod
                && !p.ctrl
                && !p.alt
                && is_reserved_grid_nav_key(&p.key)
            {
                self.bindings
                    .insert(desc.id.to_string(), preset_binding(&self.preset, desc).to_string());
                changed = true;
            }
        }
        changed
    }

    pub fn reset_default(&mut self, action_id: &str) {
        if let Some(desc) = SHORTCUT_DESCRIPTORS.iter().find(|d| d.id == action_id) {
            self.bindings
                .insert(desc.id.to_string(), preset_binding(&self.preset, desc).to_string());
        }
    }

    pub fn reset_all(&mut self) {
        *self = Self::default();
    }

    pub fn display_for(&self, action_id: &str) -> String {
        let raw = self.binding(action_id);
        ParsedShortcut::parse(raw)
            .map(|p| p.display_label())
            .unwrap_or_else(|| raw.to_string())
    }

    pub fn matches_action(
        &self,
        action_id: &str,
        key: &str,
        primary_mod: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        self.matches_action_with_ctrl(action_id, key, primary_mod, false, shift, alt)
    }

    pub fn matches_action_with_ctrl(
        &self,
        action_id: &str,
        key: &str,
        primary_mod: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        let raw = self.binding(action_id);
        ParsedShortcut::parse(raw)
            .map(|p| p.matches_with_ctrl(key, primary_mod, ctrl, shift, alt))
            .unwrap_or(false)
    }
}

/// Format raw key capture into canonical binding string like `"Mod+Shift+K"` or `"Ctrl+Alt+Left"`.
pub fn canonical_from_event(
    key: &str,
    primary_mod: bool,
    shift: bool,
    alt: bool,
) -> Option<String> {
    canonical_from_event_with_ctrl(key, primary_mod, false, shift, alt)
}

fn is_reserved_grid_nav_key(norm: &str) -> bool {
    matches!(
        norm,
        "up" | "down"
            | "left"
            | "right"
            | "tab"
            | "enter"
            | "backspace"
            | "delete"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
    )
}

pub fn canonical_from_event_with_ctrl(
    key: &str,
    primary_mod: bool,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> Option<String> {
    let norm = normalize_key_name(key);
    // Ignore bare modifier presses until an actual key is hit
    if matches!(
        norm.as_str(),
        "shift" | "control" | "ctrl" | "alt" | "option" | "platform" | "super" | "cmd" | "meta"
    ) {
        return None;
    }
    let effective_ctrl = ctrl && cfg!(target_os = "macos");
    if !primary_mod && !effective_ctrl && !alt && is_reserved_grid_nav_key(&norm) {
        return None;
    }
    Some(
        ParsedShortcut {
            primary_mod,
            ctrl: effective_ctrl,
            shift,
            alt,
            key: norm,
        }
        .canonical_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_change_preserves_manual_bindings() {
        let mut keys = KeymapConfig::default();
        keys.set_binding("run_query", "F8");
        for name in ["VS Code", "DataGrip", "DBeaver", "Kosh"] {
            keys.apply_preset(name);
            assert_eq!(keys.binding("run_query"), "F8");
            for desc in SHORTCUT_DESCRIPTORS {
                assert!(ParsedShortcut::parse(keys.binding(desc.id)).is_some(), "{}",desc.id);
            }
        }
        assert_eq!(keys.binding("quick_open"), "Mod+p");
    }

    #[test]
    fn layout_preview_matches_applied_shortcuts_including_overrides() {
        let mut keys = KeymapConfig::default();
        keys.set_binding("run_all_query", "F8");
        for layout in ["VS Code", "DataGrip", "DBeaver", "Kosh"] {
            let mut applied = keys.clone();
            applied.apply_preset(layout);
            for desc in SHORTCUT_DESCRIPTORS {
                assert_eq!(keys.preview_shortcut(layout, desc.id), applied.display_for(desc.id));
            }
            assert_eq!(applied.display_for("run_all_query"), "F8");
            keys = applied;
        }
    }

    #[test]
    fn duplicate_line_and_panel_navigation_are_distinct() {
        let mut keys = KeymapConfig::default();
        keys.apply_preset("VS Code");
        assert!(keys.matches_action_with_ctrl("duplicate_line", "down", false, false, true, true));
        assert!(!keys.matches_action_with_ctrl("focus_panel_down", "down", false, false, true, true));
    }

    #[test]
    fn sanitize_resets_bare_arrow_key_collision() {
        let mut km = KeymapConfig::default();
        km.set_binding("grid_add_row", "Right");
        assert!(km.sanitize());
        assert_eq!(km.binding("grid_add_row"), "Mod+n");
        assert!(canonical_from_event_with_ctrl("right", false, false, false, false).is_none());
    }

    #[test]
    fn default_shortcuts_never_require_capital_single_letters() {
        for desc in SHORTCUT_DESCRIPTORS {
            let last = desc.default_binding.rsplit('+').next().unwrap_or("");
            if last.len() == 1 && last.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                assert!(
                    last.chars().next().unwrap().is_ascii_lowercase(),
                    "shortcut {} should use lowercase key: {}",
                    desc.id,
                    desc.default_binding
                );
            }
        }
    }

    #[test]
    fn navigation_shortcuts_do_not_collide() {
        let km = KeymapConfig::default();
        // Tab switching: Mod+Alt+Left/Right
        assert!(km.matches_action_with_ctrl("prev_tab", "left", true, false, false, true));
        assert!(km.matches_action_with_ctrl("next_tab", "right", true, false, false, true));
        assert!(!km.matches_action_with_ctrl("focus_panel_left", "left", true, false, false, true));
        // Spatial panel switching on macOS uses Ctrl+Alt+Arrow, on Linux/Win uses Shift+Alt+Arrow
        let (exp_primary, exp_ctrl, exp_shift) = if cfg!(target_os = "macos") {
            (false, true, false)
        } else {
            (false, false, true)
        };
        assert!(km.matches_action_with_ctrl(
            "focus_panel_left",
            "left",
            exp_primary,
            exp_ctrl,
            exp_shift,
            true
        ));
    }
}
