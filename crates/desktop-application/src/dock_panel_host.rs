use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ScrollHandle, StatefulInteractiveElement as _, rems, MouseButton, ParentElement as _, Render, SharedString, Styled, WeakEntity, Window, div,
};
use ui_components::{scroll::ScrollableElement as _, IconName, button::Button, menu::{PopupMenu, PopupMenuItem}};
use ui_components::dock::{Panel, PanelControl, PanelEvent};

use crate::workspace::KoshWorkspace;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WorkspaceSection {
    Explorer,
    Files,
    QueryEditor,
    DataGrid,
    Plan,
    SqlDiff,
    History,
    Inspector,
    Ddl,
    Customize,
    Tools,
}

impl WorkspaceSection {
    // Use the window's text scale. Wide panels still take exactly their available width.
    fn readable_width(self) -> f32 {
        match self {
            Self::Explorer => 14.,
            Self::History | Self::Inspector => 17.,
            Self::QueryEditor | Self::Plan | Self::SqlDiff | Self::Ddl => 23.,
            Self::DataGrid | Self::Files => 26.,
            Self::Tools | Self::Customize => 32.,
        }
    }

    pub const fn panel_id_name(self) -> &'static str {
        match self {
            Self::Explorer => "KoshExplorerPanel",
            Self::Files => "KoshFilesPanel",
            Self::QueryEditor => "KoshQueryEditorPanel",
            Self::DataGrid => "KoshDataGridPanel",
            Self::Plan => "KoshPlanPanel",
            Self::SqlDiff => "KoshSqlDiffPanel",
            Self::History => "KoshHistoryPanel",
            Self::Inspector => "KoshInspectorPanel",
            Self::Ddl => "KoshDdlPanel",
            Self::Customize => "KoshCustomizePanel",
            Self::Tools => "KoshToolsPanel",
        }
    }

    pub fn from_panel_id_name(id: &str) -> Option<Self> {
        match id {
            "KoshExplorerPanel" | "DBSutraExplorerPanel" => Some(Self::Explorer),
            "KoshFilesPanel" => Some(Self::Files),
            "KoshQueryEditorPanel" | "DBSutraQueryEditorPanel" => Some(Self::QueryEditor),
            "KoshDataGridPanel" | "DBSutraDataGridPanel" => Some(Self::DataGrid),
            "KoshPlanPanel" | "DBSutraPlanPanel" => Some(Self::Plan),
            "KoshSqlDiffPanel" | "DBSutraSqlDiffPanel" => Some(Self::SqlDiff),
            "KoshHistoryPanel" | "DBSutraHistoryPanel" => Some(Self::History),
            "KoshInspectorPanel" | "DBSutraInspectorPanel" => Some(Self::Inspector),
            "KoshDdlPanel" | "DBSutraDdlPanel" => Some(Self::Ddl),
            "KoshCustomizePanel" | "DBSutraCustomizePanel" => Some(Self::Customize),
            "KoshToolsPanel" | "DBSutraToolsPanel" => Some(Self::Tools),
            _ => None,
        }
    }

    pub fn title_label(self) -> &'static str {
        match self {
            Self::Explorer => "Explorer",
            Self::Files => "Files",
            Self::QueryEditor => "SQL Console",
            Self::DataGrid => "Data Grid",
            Self::Plan => "Execution Plan",
            Self::SqlDiff => "Staged SQL Diff",
            Self::History => "History",
            Self::Inspector => "Inspector & FK",
            Self::Ddl => "DDL & Routines",
            Self::Customize => "UI & Theme Studio",
            Self::Tools => "Tools & Rhai",
        }
    }

    pub const fn all_sections() -> &'static [WorkspaceSection] {
        &[
            Self::Explorer,
            Self::Files,
            Self::QueryEditor,
            Self::DataGrid,
            Self::Plan,
            Self::SqlDiff,
            Self::History,
            Self::Inspector,
            Self::Ddl,
            Self::Customize,
            Self::Tools,
        ]
    }

    pub const fn icon(self) -> IconName {
        match self {
            Self::Explorer => IconName::FolderOpen,
            Self::Files => IconName::File,
            Self::QueryEditor => IconName::SquareTerminal,
            Self::DataGrid => IconName::Table2,
            Self::Plan => IconName::Layers,
            Self::SqlDiff => IconName::Replace,
            Self::History => IconName::Clock,
            Self::Inspector => IconName::Inspector,
            Self::Ddl => IconName::BookOpen,
            Self::Customize => IconName::Palette,
            Self::Tools => IconName::Settings2,
        }
    }
}

pub struct WorkspaceDockPanel {
    section: WorkspaceSection,
    workspace: WeakEntity<KoshWorkspace>,
    focus_handle: FocusHandle,
    horizontal: ScrollHandle,
}

impl WorkspaceDockPanel {
    pub fn new(
        section: WorkspaceSection,
        workspace: WeakEntity<KoshWorkspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            section,
            workspace,
            focus_handle: cx.focus_handle(),
            horizontal: ScrollHandle::new(),
        }
    }
}

impl EventEmitter<PanelEvent> for WorkspaceDockPanel {}

impl Focusable for WorkspaceDockPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for WorkspaceDockPanel {
    fn panel_name(&self) -> &'static str {
        self.section.panel_id_name()
    }

    fn title(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = self.section.title_label();
        if let Some(ws) = self.workspace.upgrade() {
            let label = ws.read(cx).panel_dynamic_title(self.section, cx);
            SharedString::from(label)
        } else {
            SharedString::from(base)
        }
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        if let Some(ws) = self.workspace.upgrade() {
            Some(SharedString::from(ws.read(cx).panel_dynamic_title(self.section, cx)))
        } else {
            Some(SharedString::from(self.section.title_label()))
        }
    }

    fn closable(&self, _cx: &App) -> bool {
        false
    }

    fn zoomable(&self, _cx: &App) -> Option<PanelControl> {
        Some(PanelControl::Both)
    }

    fn dropdown_menu(&mut self, menu: PopupMenu, window: &mut Window, cx: &mut Context<Self>) -> PopupMenu {
        let section = self.section;
        let target = self.workspace.clone();
        let menu = menu.separator().item(
            PopupMenuItem::new("Pop out into new window")
                .icon(IconName::ExternalLink)
                .on_click(move |_, w, cx| {
                    let _ = target.update(cx, |ws, cx| ws.pop_panel(section, w, cx));
                }),
        );
        let target = self.workspace.clone();
        if menu.is_scrollable() {
            return crate::workspace::panel_windows::destinations(menu, &target, section);
        }
        let submenu = PopupMenu::build(window, cx, move |menu, _, _| {
            crate::workspace::panel_windows::destinations(menu, &target, section)
        });
        menu.item(PopupMenuItem::submenu("Move panel", submenu))
    }

    fn toolbar_buttons(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Button>> {
        let section = self.section;
        let target = self.workspace.clone();
        let shortcut = target.upgrade()?.read(cx).keymap.display_for("toggle_panel_window");
        Some(vec![Button::new("pop-panel").icon(IconName::ExternalLink)
            .tooltip(format!("Pop out panel · {shortcut}"))
            .on_click(move |_, window, cx| {
                let _ = target.update(cx, |ws, cx| ws.pop_panel(section, window, cx));
            })])
    }

    fn inner_padding(&self, _cx: &App) -> bool {
        false
    }
}

impl Render for WorkspaceDockPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(ws) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let section = self.section;
        let (content, forward_target) = ws.update(cx, |workspace, cx| {
            let elem = workspace.render_dock_section(section, window, cx);
            let fwd = if matches!(section, WorkspaceSection::QueryEditor | WorkspaceSection::DataGrid | WorkspaceSection::Files) {
                workspace.section_focus_handle(section, cx)
            } else {
                None
            };
            (elem, fwd)
        });
        let panel_focus = self.focus_handle.clone();
        if panel_focus.is_focused(window)
            && let Some(target) = forward_target
            && !target.is_focused(window)
        {
            window.defer(cx, move |window, _cx| {
                target.focus(window);
            });
        }
        let mut viewport = div()
            .id("panel-viewport")
            .size_full()
            .overflow_x_scroll()
            .track_scroll(&self.horizontal);
        // Leave vertical wheel events to the grid, tree or editor inside.
        viewport.style().restrict_scroll_to_axis = Some(true);
        div()
            .size_full()
            .track_focus(&panel_focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !matches!(section, WorkspaceSection::QueryEditor | WorkspaceSection::DataGrid | WorkspaceSection::Files)
                    && !panel_focus.contains_focused(window, cx)
                {
                    panel_focus.focus(window);
                }
            })
            .min_w_0()
            .min_h_0()
            .relative()
            .child(viewport.child(
                div().size_full().min_w(rems(section.readable_width())).flex_none().child(content),
            ))
            .horizontal_scrollbar(&self.horizontal)
            .into_any_element()
    }
}
