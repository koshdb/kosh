use super::*;
use ui_components::Disableable as _;
use ui_components::input::Input;
use ui_components::menu::{DropdownMenu as _, PopupMenuItem};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Sidebar {
    #[default]
    Explorer,
    Projects,
    Marketplace,
    Activity(usize),
}

impl KoshWorkspace {
    pub(super) fn browsing(&self) -> bool {
        self.tabs.get(self.active_tab_idx).is_some_and(|tab| {
            tab.view.browser && tab.table_context.is_some() && tab.grid.is_some()
        })
    }

    pub(super) fn worksheet(&self) -> bool {
        self.tabs
            .get(self.active_tab_idx)
            .is_some_and(|t| t.view.worksheet && t.grid.is_some() && t.editor.is_some())
    }

    // All three presentations share the tab, editor, staged edits and grid.
    // Do not rebuild the result or touch the connection on a layout change.
    pub(super) fn show_worksheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Selecting the grid may replace the visible editor in its group.
        // Resolve both the selection and editor host in one main-window update.
        if window.window_handle() != self.main_window.window_handle() {
            self.on_main(cx, |ws, main, cx| ws.show_worksheet(main, cx));
            return;
        }
        if self.tabs.is_empty() {
            self.new_console_tab(window, cx);
        }
        self.ensure_tab_hydrated(self.active_tab_idx, window, cx);
        self.hide_catalog();
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        let input = tab.editor.as_ref().map(|ed| ed.focus_handle(cx));
        tab.view.worksheet = true;
        if tab.table_context.is_some() {
            tab.view.browser = true;
            if let Some(grid) = &tab.grid {
                grid.update(cx, |g, cx| g.set_browser_layout(true, cx));
            }
        }
        self.reveal_section_preserving_focus(WorkspaceSection::DataGrid, window, cx);
        if let Some(input) = input {
            let host = if self.editor_panel_visible(cx) { WorkspaceSection::QueryEditor } else { WorkspaceSection::DataGrid };
            self.focus_in_section(host, input, window, cx);
            if !self.floating(host) {
                window.activate_window();
            }
        } else {
            self.focus_section_window(WorkspaceSection::DataGrid, window, cx);
        }
        self.schedule_console_save(window, cx);
        cx.notify();
    }

    // During grid rendering its panel entity is already borrowed. Compare
    // view IDs instead of asking each active dock panel for its title.
    fn editor_panel_visible(&self, cx: &App) -> bool {
        !self.catalog_visible()
            && (self.floating(WorkspaceSection::QueryEditor) || self
                .dock_panels
                .get(WorkspaceSection::QueryEditor.panel_id_name())
                .is_some_and(|editor| {
                    self.dock_area
                        .read(cx)
                        .is_panel_selected(editor.panel_id(cx), cx)
                }))
    }

    pub(super) fn worksheet_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use ui_components::resizable::{resizable_panel, v_resizable};
        let tab = &self.tabs[self.active_tab_idx];
        let results = if self.browsing() {
            self.table_panel(window, cx)
        } else {
            div()
                .size_full()
                .overflow_hidden()
                .children(tab.grid.clone())
                .into_any_element()
        };
        // Custom layouts can already show the editor alongside the grid. An input
        // must have a single mounted view for native selection and IME to work.
        if self.editor_panel_visible(cx) {
            return results;
        }
        let theme = &self.theme;
        let command = if tab.engine == EngineKind::S3 {
            "S3"
        } else {
            tab.engine.short_badge()
        };
        let mut editor = v_flex()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .bg(theme.bg_surface)
            .child(
                h_flex()
                    .w_full()
                    .pl(cx.theme().panel_grip_inset().max(px(5.)))
                    .pr_1()
                    .gap_1()
                    .bg(theme.bg_header)
                    .child(if self.show_document_tabs(cx) {
                        self.document_strip(cx).into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .child(format!("{command}  ·  {}", tab.title))
                            .into_any_element()
                    })
                    .child(
                        Button::new("worksheet-run")
                            .compact()
                            .primary()
                            .icon(IconName::Play)
                            .label("Run")
                            .tooltip(format!(
                                "Run selection or statement · {}",
                                self.keymap.display_for("run_query")
                            ))
                            .on_click(
                                cx.listener(|this, _, w, cx| this.run_editor_query(false, w, cx)),
                            ),
                    )
                    .child(
                        Button::new("worksheet-history")
                            .compact()
                            .ghost()
                            .icon(IconName::Clock)
                            .tooltip("History")
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.reveal_section(WorkspaceSection::History, w, cx)
                            })),
                    )
                    .child(
                        Button::new("worksheet-close")
                            .compact()
                            .ghost()
                            .icon(IconName::PanelBottom)
                            .tooltip("Return to grid")
                            .on_click(cx.listener(|this, _, w, cx| {
                                let i = this.active_tab_idx;
                                if let Some(t) = this.tabs.get_mut(i) {
                                    t.view.worksheet = false;
                                }
                                this.reveal_section(WorkspaceSection::DataGrid, w, cx);
                                this.schedule_console_save(w, cx);
                                cx.notify();
                            })),
                    ),
            );
        if let Some(err) = &tab.last_error {
            editor = editor.child(
                div()
                    .px_2()
                    .text_xs()
                    .truncate()
                    .text_color(theme.text_secondary)
                    .child(err.clone()),
            );
        }
        if let Some(input) = &tab.editor {
            editor = editor.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(Input::new(input).appearance(false).bordered(false).h_full()),
            );
        }
        let height = f32::from(window.viewport_size().height);
        div()
            .size_full()
            .overflow_hidden()
            .child(
                v_resizable("worksheet-split")
                    .child(
                        resizable_panel()
                            .size(px((height * 0.27).clamp(94., 280.)))
                            .size_range(px(64.)..px(1800.))
                            .child(editor),
                    )
                    .child(
                        resizable_panel()
                            .size(px((height * 0.58).max(112.)))
                            .size_range(px(80.)..px(4096.))
                            .child(results),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn set_table_layout(
        &mut self,
        browser: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        if tab.table_context.is_none() || tab.view.browser == browser {
            return;
        }
        tab.view.browser = browser;
        if let Some(grid) = &tab.grid {
            grid.update(cx, |g, cx| g.set_browser_layout(browser, cx));
        }
        self.schedule_console_save(window, cx);
        cx.notify();
    }

    pub(super) fn show_table(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return;
        };
        if enabled && tab.table_context.is_none() {
            self.show_sidebar(Sidebar::Explorer, window, cx);
            self.status_notice = "Choose a table in Explorer to browse its rows.".into();
            return;
        }
        tab.view.worksheet = false;
        self.hide_catalog();
        self.set_table_layout(enabled, window, cx);
        let section = if enabled {
            WorkspaceSection::DataGrid
        } else {
            WorkspaceSection::QueryEditor
        };
        self.reveal_section(section, window, cx);
        self.schedule_console_save(window, cx);
        cx.notify();
    }

    pub(super) fn show_sidebar(
        &mut self,
        side: Sidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if side == Sidebar::Explorer && !self.require_db_extension(window, cx) {
            return;
        }
        if self.sidebar != side {
            self.activity_cursor = 0;
        }
        self.sidebar = side;
        self.invalidate_sidebar(cx);
        self.reveal_section(WorkspaceSection::Explorer, window, cx);
        cx.notify();
    }

    pub(super) fn rail(&self, automatic_shelf: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let size = adaptive_control_size(&self.prefs);
        let open = self
            .dock_area
            .read(cx)
            .is_panel_active_and_open(WorkspaceSection::Explorer.panel_id_name(), cx);
        let mut buttons = v_flex()
            .id("activity-rail")
            .py_1()
            .w(rems(3.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .items_center()
            .gap_0p5()
            .bg(theme.bg_sidebar)
            .rounded_l(cx.theme().panel_radius)
            .border_r_1()
            .border_color(theme.border);
        let mut navigation = Vec::new();
        if self.extensions.active(extension_runtime::DB_CLIENT) {
            navigation.push((Sidebar::Explorer, "Explorer".to_owned(), IconName::Database, "focus_explorer"));
        }
        navigation.extend([
            (Sidebar::Projects, "Projects".into(), IconName::Folder, "open_projects"),
            (Sidebar::Marketplace, "Extensions and drivers".into(), IconName::Puzzle, "focus_packages"),
        ]);
        let fixed = navigation.len();
        navigation.extend(self.rail_items().map(|(index, label, glyph)|
            (Sidebar::Activity(index), label.to_string(), glyph, "focus_activities")
        ));
        for (i, (side, title, icon, shortcut)) in navigation.into_iter().enumerate() {
            let selected = open && self.sidebar == side;
            let hint = format!("{} · {}", title, self.keymap.display_for(shortcut));
            if i == fixed {
                buttons = buttons.child(div().w(rems(1.6)).my_0p5().h(px(1.)).bg(theme.border));
            }
            buttons = buttons.child(
                Button::new(("activity", i)).ghost().w_full().h(rems(2.45)).flex_none()
                    .justify_center().relative().cursor_pointer()
                    .text_color(if selected { theme.text_primary } else { theme.text_secondary })
                    .when(selected, |item| item.bg(theme.accent.opacity(0.09)).child(
                        div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(theme.accent)
                    ))
                    .child(Icon::new(icon).size(rems(1.25)))
                    .tooltip(hint)
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        if selected { ws.hide_sidebar(window, cx) }
                        else { ws.show_sidebar(side, window, cx) }
                    })),
            );
        }
        buttons
            .child(
                Button::new("rail-search")
                    .ghost()
                    .icon(IconName::Search)
                    .tooltip(format!("Quick Open · {}", self.keymap.display_for("quick_open")))
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.open_search_with_mode(SearchMode::QuickOpen, w, cx)
                    })),
            )
            .when(automatic_shelf, |rail| {
                let workspace = cx.weak_entity();
                rail.child(
                    Button::new("rail-restore")
                        .ghost()
                        .icon(IconName::PanelBottomOpen)
                        .tooltip("Restore minimized panels and tabs")
                        .dropdown_menu(move |menu, window, cx| {
                            let Some(ws) = workspace.upgrade() else {
                                return menu;
                            };
                            let state = ws.read(cx);
                            let available = (window.viewport_size().height - px(20.)).min(px(420.));
                            let rows = 1
                                + state.minimized_dock_panels.len()
                                + state.tabs.iter().filter(|t| t.minimized).count();
                            let mut menu = menu
                                .label("Restore")
                                .min_w(px(196.))
                                .scrollable(window.rem_size() * rows as f32 * 2.25 > available)
                                .max_h(available);
                            for (name, _) in &state.minimized_dock_panels {
                                let Some(section) = WorkspaceSection::from_panel_id_name(name)
                                else {
                                    continue;
                                };
                                let target = workspace.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(state.panel_dynamic_title(section, cx))
                                        .on_click(move |_, window, cx| {
                                            let _ = target.update(cx, |ws, cx| {
                                                ws.reveal_section(section, window, cx)
                                            });
                                        }),
                                );
                            }
                            for tab in state.tabs.iter().filter(|t| t.minimized) {
                                let id = tab.id;
                                let target = workspace.clone();
                                menu = menu.item(PopupMenuItem::new(tab.title.clone()).on_click(
                                    move |_, window, cx| {
                                        let _ = target.update(cx, |ws, cx| {
                                            if let Some(ix) =
                                                ws.tabs.iter().position(|t| t.id == id)
                                            {
                                                ws.restore_or_focus_console_tab(ix, window, cx);
                                            }
                                        });
                                    },
                                ));
                            }
                            menu
                        }),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("rail-settings")
                    .ghost()
                    .with_size(size)
                    .icon(IconName::Settings)
                    .tooltip("Settings")
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.reveal_section(WorkspaceSection::Customize, w, cx)
                    })),
            )
    }

    pub(super) fn toggle_tool_window(
        &mut self, edge: DockPlacement, section: WorkspaceSection,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        if window.window_handle() != self.main_window.window_handle() {
            self.on_main(cx, move |ws, main, cx| {
                ws.toggle_tool_window(edge, section, main, cx);
                let dock = ws.dock_area.read(cx);
                if dock.panel_count_at(edge, cx) > 0 && dock.is_dock_open(edge, cx) {
                    main.activate_window();
                }
            });
            return;
        }
        let dock = self.dock_area.read(cx);
        let name = section.panel_id_name();
        if dock.panel_count_at(edge, cx) > 0 {
            let closing = dock.is_dock_open(edge, cx);
            self.dock_area.update(cx, |area, cx| area.toggle_dock(edge, window, cx));
            if closing {
                self.ensure_valid_workspace_focus(None, window, cx);
            } else if self.dock_area.read(cx).is_panel_active_and_open(name, cx) {
                self.reveal_section(section, window, cx);
            }
            self.schedule_layout_save(window, cx);
        } else if dock.is_panel_active_and_open(name, cx) {
            self.minimize_dock_panel(name, window, cx);
        } else {
            let restore = self.minimized_dock_panels.iter().rev()
                .find(|(_, placement)| *placement == edge)
                .and_then(|(name, _)| WorkspaceSection::from_panel_id_name(name));
            self.reveal_section(restore.unwrap_or(section), window, cx);
        }
        cx.notify();
    }

    fn hide_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_tool_window(DockPlacement::Left, WorkspaceSection::Explorer, window, cx);
    }

    pub(super) fn sidebar_header(
        &self,
        title: &str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if self.floating(WorkspaceSection::Explorer) {
            return div().into_any_element();
        }
        h_flex()
            .w_full()
            .flex_none()
            .h(rems(2.15))
            .pl(cx.theme().panel_grip_inset().max(px(6.)))
            .pr_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            )
            .child(
                Button::new("hide-sidebar")
                    .ghost()
                    .xsmall()
                    .icon(IconName::PanelLeftClose)
                    .tooltip(format!("Hide sidebar · {}", self.keymap.display_for("toggle_left_dock")))
                    .on_click(cx.listener(|this, _, w, cx| this.hide_sidebar(w, cx))),
            )
            .into_any_element()
    }

    pub(super) fn project_names(&self) -> Vec<String> {
        let mut names = self.prefs.projects.clone();
        names.extend(
            self.profiles
                .iter()
                .filter(|p| !p.hidden || self.show_hidden_connections)
                .filter_map(|p| p.folder.clone()),
        );
        names.sort();
        names.dedup();
        names
    }

    pub(super) fn assign_project(
        &mut self,
        id: Uuid,
        project: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut profiles = self.profiles.clone();
        if let Some(p) = profiles.iter_mut().find(|p| p.id == id) {
            p.folder = project;
            if self.persist_profiles(profiles, cx) {
                self.status_notice = "Project membership saved.".into();
            }
            cx.notify();
        }
    }

    pub(super) fn select_project(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Selecting a project keeps existing documents bound to their original profiles.
        self.status_notice = project.as_ref().map_or_else(
            || "Showing all connections.".into(),
            |name| format!("Project · {name}"),
        );
        if let Some(name) = &project {
            let ids = self
                .profiles
                .iter()
                .filter(|p| {
                    p.folder.as_ref() == Some(name) && (!p.hidden || self.show_hidden_connections)
                })
                .map(|p| p.id)
                .collect::<HashSet<_>>();
            if let Some((index, _)) = self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, tab)| {
                    !tab.minimized && tab.connection_id.is_some_and(|id| ids.contains(&id))
                })
                .max_by_key(|(index, tab)| (*index == self.active_tab_idx, tab.last_used_seq))
            {
                if index != self.active_tab_idx {
                    self.activate_console_tab(index, false, window, cx);
                }
                let section = if self.browsing() || self.worksheet() {
                    WorkspaceSection::DataGrid
                } else {
                    WorkspaceSection::QueryEditor
                };
                self.reveal_section(section, window, cx);
            } else {
                self.status_notice =
                    "No open tabs in this project. Choose a connection in Explorer.".into();
            }
            if self.files.as_ref().is_some_and(|b| !ids.contains(&b.id)) {
                self.clear_files(cx);
            }
        }
        self.prefs.active_project = project;
        if self.extensions.save_preferences(&self.prefs).is_err() {
            self.status_notice = "Could not save the selected project.".into();
        }
        self.explorer_filter
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.show_sidebar(Sidebar::Explorer, window, cx);
    }

    pub(super) fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.project_input.read(cx).value().trim().to_owned();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            self.status_notice = "Use 1–64 characters for the project name.".into();
            cx.notify();
            return;
        }
        if !self.prefs.projects.contains(&name) {
            self.prefs.projects.push(name.clone());
        }
        self.project_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.select_project(Some(name), window, cx);
        self.show_sidebar(Sidebar::Projects, window, cx);
    }

    fn projects_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let names = self.project_names();
        let active = self.prefs.active_project.clone();
        let mut pane = v_flex()
            .id("project-list")
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.project_input)),
                    )
                    .child(
                        Button::new("create-project")
                            .icon(IconName::Plus)
                            .ghost()
                            .tooltip("Create project")
                            .on_click(cx.listener(|this, _, w, cx| this.add_project(w, cx))),
                    ),
            )
            .child(
                Button::new("all-projects")
                    .label("All connections")
                    .ghost()
                    .when(active.is_none(), |b| b.primary())
                    .on_click(cx.listener(|this, _, w, cx| this.select_project(None, w, cx))),
            );
        for (i, name) in names.into_iter().enumerate() {
            let selected = active.as_ref() == Some(&name);
            let count = self
                .profiles
                .iter()
                .filter(|p| p.folder.as_ref() == Some(&name))
                .count();
            pane = pane.child(
                Button::new(("project", i))
                    .ghost()
                    .icon(IconName::Folder)
                    .label(format!("{name}  ({count})"))
                    .when(selected, |b| b.primary())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.select_project(Some(name.clone()), w, cx)
                    })),
            );
        }
        if let Some(project) = active {
            pane = pane.child(
                div()
                    .mt_2()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(format!("Assign connections to {project}")),
            );
            for (ix, p) in self
                .profiles
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.hidden || self.show_hidden_connections)
            {
                let assigned = p.folder.as_ref() == Some(&project);
                let id = p.id;
                let next = (!assigned).then(|| project.clone());
                let label = if assigned {
                    format!("✓  {}", p.name)
                } else if let Some(prev) = &p.folder {
                    format!("{}  ({prev})", p.name)
                } else {
                    p.name.clone()
                };
                pane = pane.child(
                    Button::new(("assign", ix))
                        .ghost()
                        .label(label)
                        .tooltip(if assigned {
                            "Remove from project"
                        } else {
                            "Move to this project"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.assign_project(id, next.clone(), cx);
                        })),
                );
            }
        }
        pane.child(
            Button::new("project-connection")
                .icon(IconName::Plus)
                .label("New connection")
                .ghost()
                .on_click(cx.listener(|this, _, w, cx| this.open_connection_modal_focused(w, cx))),
        )
    }

    pub(super) fn sidebar_body(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match self.sidebar {
            Sidebar::Activity(i) => self.activity_panel(i, cx),
            Sidebar::Explorer => self
                .render_explorer_pane(&self.theme, window, cx)
                .into_any_element(),
            Sidebar::Projects => v_flex()
                .size_full()
                .child(self.sidebar_header("Projects", cx))
                .child(self.projects_panel(cx))
                .into_any_element(),
            Sidebar::Marketplace => self.packages_panel(cx).into_any_element(),
        }
    }

    pub(super) fn show_document_tabs(&self, cx: &App) -> bool {
        cx.theme().panel_grip_inset() == px(0.)
            || self
                .tabs
                .iter()
                .filter(|tab| !tab.minimized)
                .nth(1)
                .is_some()
    }

    pub(super) fn table_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return div().into_any_element();
        };
        let width = f32::from(window.viewport_size().width);
        let theme = &self.theme;
        // A split editor already carries this exact tab list.
        let editor_visible = self.editor_panel_visible(cx);
        let show_tabs = !editor_visible && self.show_document_tabs(cx);
        let mut content = v_flex()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .bg(theme.bg_surface)
            .when(show_tabs && !tab.view.worksheet, |panel| {
                panel.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .px_1()
                        .pl(cx.theme().panel_grip_inset().max(px(4.)))
                        .h(rems(2.15))
                        .bg(theme.bg_header)
                        .child(self.document_strip(cx))
                        .child(
                            Button::new("browser-worksheet")
                                .compact()
                                .ghost()
                                .icon(IconName::PanelBottom)
                                .when(width >= 930., |b| b.label("Split"))
                                .tooltip(format!("Editor and grid · {}", self.keymap.display_for("open_worksheet")))
                                .on_click(cx.listener(|this, _, w, cx| this.show_worksheet(w, cx))),
                        )
                        .child(
                            Button::new("browser-history")
                                .compact()
                                .ghost()
                                .icon(IconName::Clock)
                                .tooltip("Query history")
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.reveal_section(WorkspaceSection::History, w, cx)
                                })),
                        )
                        .child(
                            Button::new("browser-sql")
                                .compact()
                                .ghost()
                                .icon(IconName::SquareTerminal)
                                .when(width > 660., |b| b.label(if tab.engine.query_language() == database_domain::QueryLanguage::Sql { "SQL" } else { "Editor" }))
                                .tooltip(format!("Show editor · {}", self.keymap.display_for("focus_sql_editor")))
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.show_table(false, w, cx)),
                                ),
                        ),
                )
            });
        if let Some(grid) = &tab.grid {
            if grid.read(cx).result().columns.is_empty() && !self.loading_tabs.contains(&tab.id) {
                let profile = self.profiles.iter().find(|p| Some(p.id) == tab.connection_id);
                let connected = profile.is_some_and(|p| self.manager.is_connected(p.id));
                let connecting = profile.is_some_and(|p| self.connecting_ids.contains_key(&p.id));
                let target = profile.map_or_else(|| tab.title.clone(), |p| {
                    let table = tab.table_context.as_ref().map_or(tab.title.as_str(), |t| t.2.as_str());
                    format!("{}  /  {table}", p.name)
                });
                content = content.child(
                    v_flex()
                        .track_focus(&grid.focus_handle(cx))
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_2().px_3()
                        .child(Icon::new(IconName::Table2).size(rems(1.75)).text_color(theme.text_muted))
                        .child(div().text_base().font_weight(gpui::FontWeight::SEMIBOLD).child(target))
                        .child(div().text_sm().text_color(theme.text_secondary).child(
                            tab.last_error.clone().unwrap_or_else(|| {
                                if profile.is_none() { "This connection is unavailable. Select a table in Explorer." }
                                else if connecting { "Connecting…" }
                                else if connected { "Your filters are restored. Load the first page when ready." }
                                else { "Disconnected · Your table and filters are restored." }.into()
                            })
                        ))
                        .when_some(tab.active_table_where.clone(), |el, s| {
                            el.child(div().text_xs().text_color(theme.text_secondary).child(s))
                        })
                        .child(
                            Button::new("browse-reload")
                                .primary()
                                .disabled(connecting)
                                .label(if profile.is_none() { "Open Explorer" } else if connected { "Load rows" } else { "Connect and load rows" })
                                .on_click(cx.listener({
                                    let missing = profile.is_none();
                                    move |this, _, w, cx| {
                                        if missing { this.show_sidebar(Sidebar::Explorer, w, cx) }
                                        else { this.refresh_table_view(w, cx) }
                                    }
                                })),
                        ),
                );
            } else {
                content = content.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .child(grid.clone()),
                );
            }
        }
        content.into_any_element()
    }
}
