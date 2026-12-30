use std::fs;
use std::path::{Path, PathBuf};

use gpui::{App, Bounds, WindowBounds, point, px, size};
use ui_components::dock::{DockAreaState, PanelInfo, PanelState};
use serde::{Deserialize, Serialize};

pub const WORKSPACE_LAYOUT_VERSION: usize = 1;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedWindowBounds {
    pub mode: WindowBoundsMode,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowBoundsMode {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

impl Default for PersistedWindowBounds {
    fn default() -> Self {
        Self {
            mode: WindowBoundsMode::Windowed,
            x: 80.0,
            y: 60.0,
            width: 1240.0,
            height: 760.0,
        }
    }
}

impl From<WindowBounds> for PersistedWindowBounds {
    fn from(wb: WindowBounds) -> Self {
        let (mode, b) = match wb {
            WindowBounds::Windowed(b) => (WindowBoundsMode::Windowed, b),
            WindowBounds::Maximized(b) => (WindowBoundsMode::Maximized, b),
            WindowBounds::Fullscreen(b) => (WindowBoundsMode::Fullscreen, b),
        };
        Self {
            mode,
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            width: f32::from(b.size.width).max(720.0),
            height: f32::from(b.size.height).max(480.0),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceLayoutSnapshot {
    pub version: usize,
    pub window_bounds: Option<PersistedWindowBounds>,
    pub dock_area: Option<DockAreaState>,
    #[serde(default)]
    pub minimized_panels: Vec<(String, String)>,
}

pub fn workspace_layout_path(config_dir: &Path) -> PathBuf {
    config_dir.join("workspace_layout.json")
}

pub fn load_workspace_layout(config_dir: &Path) -> Option<WorkspaceLayoutSnapshot> {
    let path = workspace_layout_path(config_dir);
    let raw = fs::read_to_string(path).ok()?;
    let snap: WorkspaceLayoutSnapshot = serde_json::from_str(&raw).ok()?;
    if snap.version == 0 || snap.version > WORKSPACE_LAYOUT_VERSION {
        return None;
    }
    Some(snap)
}

pub fn save_workspace_layout(config_dir: &Path, snap: &WorkspaceLayoutSnapshot) -> anyhow::Result<()> {
    fs::create_dir_all(config_dir)?;
    let path = workspace_layout_path(config_dir);
    let tmp = config_dir.join(format!(
        "workspace_layout.json.tmp.{}",
        std::process::id()
    ));
    let json = serde_json::to_string_pretty(snap)?;
    fs::write(&tmp, json)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Resolve saved window bounds against active displays so an unplugged monitor
/// never leaves Kosh off-screen or undersized.
pub fn resolve_initial_window_bounds(
    saved: Option<&PersistedWindowBounds>,
    cx: &App,
) -> WindowBounds {
    let Some(saved) = saved.filter(|b| {
        b.width.is_finite()
            && b.height.is_finite()
            && b.x.is_finite()
            && b.y.is_finite()
            && b.width >= 320.0
            && b.height >= 240.0
    }) else {
        let def = PersistedWindowBounds::default();
        let mut initial = size(px(def.width), px(def.height));
        if let Some(display) = cx.displays().first() {
            let available = display.bounds().size;
            initial.width = initial.width.min(available.width);
            initial.height = initial.height.min(available.height);
        }
        let default_b = Bounds::centered(None, initial, cx);
        return WindowBounds::Windowed(default_b);
    };

    let mut w = saved.width.max(720.0);
    let mut h = saved.height.max(480.0);
    let mut x = saved.x;
    let mut y = saved.y;

    let displays = cx.displays();
    if !displays.is_empty() {
        let target_display = displays
            .iter()
            .find(|d| {
                let db = d.bounds();
                let center_x = x + w * 0.5;
                let center_y = y + h * 0.5;
                center_x >= f32::from(db.left())
                    && center_x <= f32::from(db.right())
                    && center_y >= f32::from(db.top())
                    && center_y <= f32::from(db.bottom())
            })
            .or_else(|| displays.first());

        if let Some(disp) = target_display {
            let db = disp.bounds();
            let dw = f32::from(db.size.width).max(720.0);
            let dh = f32::from(db.size.height).max(480.0);
            w = w.min(dw);
            h = h.min(dh);
            let min_x = f32::from(db.left());
            let max_x = (f32::from(db.right()) - w).max(min_x);
            let min_y = f32::from(db.top());
            let max_y = (f32::from(db.bottom()) - h).max(min_y);
            x = x.clamp(min_x, max_x);
            y = y.clamp(min_y, max_y);
        }
    }

    let bounds = Bounds {
        origin: point(px(x), px(y)),
        size: size(px(w), px(h)),
    };
    match saved.mode {
        WindowBoundsMode::Windowed => WindowBounds::Windowed(bounds),
        WindowBoundsMode::Maximized => WindowBounds::Maximized(bounds),
        WindowBoundsMode::Fullscreen => WindowBounds::Fullscreen(bounds),
    }
}

/// Collect all serialized leaf panel names inside a `DockAreaState`.
pub fn dock_state_contains_required_panels(state: &DockAreaState, required: &[&str]) -> bool {
    let mut names = Vec::new();
    collect_panel_names(&state.center, &mut names);
    if names.is_empty() {
        return false;
    }
    for dock in [&state.left_dock, &state.right_dock, &state.bottom_dock]
        .into_iter()
        .flatten()
    {
        collect_panel_names(dock.panel(), &mut names);
    }
    required.iter().all(|req| names.iter().any(|n| n == req))
}

fn collect_panel_names(panel: &PanelState, out: &mut Vec<String>) {
    if matches!(panel.info, PanelInfo::Panel(_))
        && !matches!(panel.panel_name.as_str(), "" | "TabPanel" | "StackPanel")
    {
        out.push(panel.panel_name.replacen("DBSutra", "Kosh", 1));
    }
    for child in &panel.children {
        collect_panel_names(child, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_validation_accepts_moved_editors_but_rejects_empty_workspaces() {
        let mut state: DockAreaState = serde_json::from_value(serde_json::json!({
            "center": {"panel_name": "KoshDataGridPanel", "children": [], "info": {"panel": null}},
            "bottom_dock": {
                "placement": "bottom", "open": false, "size": 246.0,
                "panel": {"panel_name": "DBSutraQueryEditorPanel", "children": [], "info": {"panel": null}}
            }
        })).unwrap();
        assert!(dock_state_contains_required_panels(&state, &["KoshQueryEditorPanel"]));
        state.bottom_dock = None;
        assert!(!dock_state_contains_required_panels(&state, &["KoshQueryEditorPanel"]));
        assert!(dock_state_contains_required_panels(&state, &[]));
        state.center.panel_name = "TabPanel".into();
        assert!(!dock_state_contains_required_panels(&state, &[]));
    }

    #[test]
    fn workspace_layout_roundtrip_preserves_window_and_dock() {
        let dir = std::env::temp_dir().join(format!("kosh_layout_test_{}", uuid::Uuid::new_v4()));
        let mut center = PanelState {
            info: PanelInfo::tabs(1),
            ..Default::default()
        };
        let p1 = PanelState {
            panel_name: "KoshQueryEditorPanel".to_string(),
            ..Default::default()
        };
        let p2 = PanelState {
            panel_name: "KoshDataGridPanel".to_string(),
            ..Default::default()
        };
        center.children.push(p1);
        center.children.push(p2);

        let snap = WorkspaceLayoutSnapshot {
            version: WORKSPACE_LAYOUT_VERSION,
            window_bounds: Some(PersistedWindowBounds {
                mode: WindowBoundsMode::Maximized,
                x: 120.0,
                y: 44.0,
                width: 1580.0,
                height: 980.0,
            }),
            dock_area: Some(DockAreaState {
                version: Some(1),
                center,
                left_dock: None,
                right_dock: None,
                bottom_dock: None,
            }),
            minimized_panels: Vec::new(),
        };

        save_workspace_layout(&dir, &snap).expect("save layout");
        let loaded = load_workspace_layout(&dir).expect("load layout");
        assert_eq!(loaded.window_bounds, snap.window_bounds);
        let dock = loaded.dock_area.as_ref().expect("dock state");
        assert!(dock_state_contains_required_panels(
            dock,
            &["KoshQueryEditorPanel", "KoshDataGridPanel"]
        ));
        assert!(!dock_state_contains_required_panels(
            dock,
            &["KoshExplorerPanel"]
        ));
        let _ = fs::remove_dir_all(&dir);
    }
}
