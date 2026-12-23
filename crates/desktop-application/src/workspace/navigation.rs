use super::*;
use ui_components::input::Input;
use ui_components::menu::{DropdownMenu as _, PopupMenuItem};
use workbench::MarketFilter;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Sidebar {
    #[default]
    Explorer,
    Projects,
    Marketplace,
}

impl KoshWorkspace {
    pub(super) fn browsing(&self) -> bool {
        self.tabs.get(self.active_tab_idx).is_some_and(|tab| {
            tab.view.browser && tab.table_context.is_some() && tab.grid.is_some()
        })
    }

    // Both presentations own the same tab, editor, staged edits and grid.
    // Do not rebuild the result or touch the connection on a layout change.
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
        self.sidebar = side;
        self.reveal_section(WorkspaceSection::Explorer, window, cx);
        match side {
            Sidebar::Explorer => self.explorer_filter.focus_handle(cx).focus(window),
            Sidebar::Projects => self.project_input.focus_handle(cx).focus(window),
            Sidebar::Marketplace => self.market_input.focus_handle(cx).focus(window),
        }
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
            .w(px(36.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .items_center()
            .gap_1()
            .bg(theme.bg_sidebar)
            .rounded(cx.theme().panel_radius)
            .border_1()
            .border_color(theme.border);
        for (id, title, icon, side) in [
            ("explore", "Explorer", IconName::Database, Sidebar::Explorer),
            ("projects", "Projects", IconName::Folder, Sidebar::Projects),
            (
                "extensions",
                "Extensions and drivers",
                IconName::Puzzle,
                Sidebar::Marketplace,
            ),
        ] {
            let selected = open && self.sidebar == side;
            buttons = buttons.child(
                Button::new(id)
                    .ghost()
                    .icon(icon)
                    .tooltip(title)
                    .when(selected, |b| b.primary())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if selected {
                            let id = WorkspaceSection::Explorer.panel_id_name();
                            if this.dock_area.read(cx).find_panel_placement(id, cx)
                                == Some(DockPlacement::Left)
                            {
                                this.dock_area.update(cx, |area, cx| {
                                    area.toggle_dock(DockPlacement::Left, window, cx)
                                });
                                this.schedule_layout_save(window, cx);
                            } else {
                                this.minimize_dock_panel(id, window, cx);
                            }
                            cx.notify();
                        } else {
                            this.show_sidebar(side, window, cx);
                        }
                    })),
            );
        }
        buttons
            .child(
                Button::new("rail-search")
                    .ghost()
                    .icon(IconName::Search)
                    .tooltip("Quick open")
                    .on_click(cx.listener(|this, _, w, cx| {
                        this.open_search_with_mode(SearchMode::QuickOpen, w, cx)
                    })),
            )
            .child(
                Button::new("rail-table")
                    .ghost()
                    .icon(IconName::Table2)
                    .tooltip("Table view")
                    .on_click(cx.listener(|this, _, w, cx| this.show_table(true, w, cx))),
            )
            .child(
                Button::new("rail-sql")
                    .ghost()
                    .icon(IconName::SquareTerminal)
                    .tooltip("SQL editor and full grid toolbar")
                    .on_click(cx.listener(|this, _, w, cx| this.show_table(false, w, cx))),
            )
            .child(
                Button::new("rail-sessions")
                    .ghost()
                    .icon(IconName::Layers)
                    .tooltip("Manage sessions")
                    .on_click(cx.listener(|this, _, w, cx| this.open_sheet(Page::Sessions, w, cx))),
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
                            let rows = 1 + state.minimized_dock_panels.len()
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

    fn select_project(
        &mut self,
        project: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let mut names = self.prefs.projects.clone();
        names.extend(self.profiles.iter().filter_map(|p| p.folder.clone()));
        names.sort();
        names.dedup();
        let active = self.prefs.active_project.clone();
        let mut pane = v_flex()
            .id("project-list")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .child(
                h_flex()
                    .pl(cx.theme().panel_grip_inset())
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
                    .child(format!("Connections in {project}")),
            );
            for (ix, p) in self.profiles.iter().enumerate().filter(|(_, p)| !p.hidden) {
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
                            let mut profiles = this.profiles.clone();
                            if let Some(p) = profiles.iter_mut().find(|p| p.id == id) {
                                p.folder = next.clone();
                                if this.persist_profiles(profiles, cx) {
                                    this.status_notice = "Project membership saved.".into();
                                }
                                cx.notify();
                            }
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

    fn packages_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let needle = self.market_input.read(cx).value().to_lowercase();
        let mut pane = v_flex()
            .id("package-list")
            .size_full()
            .overflow_y_scroll()
            .gap_1()
            .p_2()
            .child(
                h_flex()
                    .pl(cx.theme().panel_grip_inset())
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.market_input).cleanable(true)),
                    )
                    .child(
                        Button::new("all-packages")
                            .ghost()
                            .compact()
                            .icon(IconName::Ellipsis)
                            .tooltip("Marketplace and offline installs")
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.open_sheet(Page::Extensions, w, cx)
                            })),
                    ),
            );
        for (group, (label, filter)) in [
            ("Installed", MarketFilter::Installed),
            ("Available", MarketFilter::Available),
        ]
        .into_iter()
        .enumerate()
        {
            let mut count = 0;
            pane = pane.child(
                div()
                    .mt_1()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(label),
            );
            for (kind, page) in [Page::Drivers, Page::Extensions, Page::Themes]
                .into_iter()
                .enumerate()
            {
                for (title, detail, icon) in self.package_summaries(page, filter) {
                    if !title.to_lowercase().contains(&needle) {
                        continue;
                    }
                    count += 1;
                    let name = title.clone();
                    pane = pane.child(
                        Button::new(("package", group * 100000 + kind * 10000 + count))
                            .ghost()
                            .compact()
                            .icon(icon)
                            .label(title)
                            .tooltip(detail)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.highlight_package(page, filter, &name, w, cx)
                            })),
                    );
                }
            }
            if count == 0 {
                pane = pane.child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child("No matches"),
                );
            }
        }
        pane
    }

    pub(super) fn sidebar_body(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match self.sidebar {
            Sidebar::Explorer => self
                .render_explorer_pane(&self.theme, window, cx)
                .into_any_element(),
            Sidebar::Projects => self.projects_panel(cx).into_any_element(),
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
        let editor_visible = self
            .dock_panels
            .get(WorkspaceSection::QueryEditor.panel_id_name())
            .is_some_and(|editor| {
                self.dock_area
                    .read(cx)
                    .is_panel_selected(editor.panel_id(cx), cx)
            });
        let show_tabs = !editor_visible && self.show_document_tabs(cx);
        let mut tabs = h_flex()
            .id("table-tabs")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .gap_1();
        for (index, t) in self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| show_tabs && !t.minimized)
        {
            let active = index == self.active_tab_idx;
            tabs = tabs.child(
                Button::new(("browse-tab", index))
                    .ghost()
                    .compact()
                    .icon(if t.table_context.is_some() {
                        IconName::Table2
                    } else {
                        IconName::SquareTerminal
                    })
                    .label(t.title.clone())
                    .when(active, |b| b.primary())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.restore_or_focus_console_tab(index, w, cx)
                    })),
            );
        }
        let mut content = v_flex()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .bg(theme.bg_surface)
            .when(show_tabs, |panel| {
                panel.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .px_1()
                        .pl(cx.theme().panel_grip_inset().max(px(4.)))
                        .py_1()
                        .bg(theme.bg_header)
                        .child(tabs)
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
                                .when(width > 660., |b| b.label("SQL"))
                                .tooltip("Show the SQL editor and full grid toolbar")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.show_table(false, w, cx)),
                                ),
                        ),
                )
            });
        if let Some(grid) = &tab.grid {
            if grid.read(cx).result().columns.is_empty() && !self.loading_tabs.contains(&tab.id) {
                content = content.child(
                    v_flex()
                        .track_focus(&grid.focus_handle(cx))
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            div().text_sm().child(
                                tab.last_error.clone().unwrap_or_else(|| {
                                    format!("{} · Table view restored", tab.title)
                                }),
                            ),
                        )
                        .when_some(tab.active_table_where.clone(), |el, s| {
                            el.child(div().text_xs().text_color(theme.text_secondary).child(s))
                        })
                        .child(
                            Button::new("browse-reload")
                                .primary()
                                .label("Load rows")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.refresh_table_view(w, cx)),
                                ),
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
