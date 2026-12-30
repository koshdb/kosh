//! One live panel entity per section, regardless of which window presents it.
use super::*;
use gpui::{AnyWindowHandle, AsyncWindowContext, WeakEntity, WindowBounds, WindowOptions, size};
use ui_components::{
    Root,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
};

#[derive(Clone, Copy)]
pub(super) struct PanelWindow {
    pub(super) section: WorkspaceSection,
    pub(super) handle: AnyWindowHandle,
    pub(super) home: DockPlacement,
    group: gpui::EntityId,
    index: usize,
}

struct PanelHost {
    workspace: WeakEntity<KoshWorkspace>,
    section: WorkspaceSection,
    mounted: bool,
    caption: String,
}

const EDGES: [(DockPlacement, &str, IconName); 4] = [
    (DockPlacement::Left, "Dock left", IconName::PanelLeft),
    (
        DockPlacement::Center,
        "Dock in center",
        IconName::WindowRestore,
    ),
    (DockPlacement::Right, "Dock right", IconName::PanelRight),
    (
        DockPlacement::Bottom,
        "Dock at bottom",
        IconName::PanelBottom,
    ),
];

pub(crate) fn destinations(
    menu: PopupMenu,
    workspace: &WeakEntity<KoshWorkspace>,
    section: WorkspaceSection,
) -> PopupMenu {
    EDGES.into_iter().fold(menu, |menu, (edge, label, icon)| {
        let target = workspace.clone();
        menu.item(
            PopupMenuItem::new(label)
                .icon(icon)
                .on_click(move |_, window, cx| {
                    let _ = target.update(cx, |ws, cx| {
                        ws.dock_section(section, Some(edge), window, cx)
                    });
                }),
        )
    })
}

impl Render for PanelHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // GPUI draws a window synchronously inside open_window. Don't read the
        // workspace during that first draw, before ownership has transferred.
        if !self.mounted {
            return div().into_any_element();
        }
        let section = self.section;
        self.workspace
            .update(cx, |ws, cx| {
                let name = section.panel_id_name();
                let panel = ws.dock_panels[name].view();
                let mut title = ws.panel_dynamic_title(section, cx);
                if matches!(
                    section,
                    WorkspaceSection::QueryEditor | WorkspaceSection::DataGrid
                ) && !ws.catalog_visible()
                    && let Some(tab) = ws.tabs.get(ws.active_tab_idx)
                {
                    title.push_str(" · ");
                    title.push_str(&tab.title);
                }
                let caption = format!("{title} — Kosh");
                if self.caption != caption {
                    window.set_window_title(&caption);
                    self.caption = caption;
                }
                let target = cx.weak_entity();
                let bar = h_flex()
                    .w_full()
                    .flex_none()
                    .h(rems(2.1))
                    .px_2()
                    .gap_1()
                    .bg(ws.theme.bg_sidebar)
                    .border_b_1()
                    .border_color(ws.theme.border)
                    .child(Icon::new(section.icon()).small())
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
                    .child(
                        Button::new("dock-back")
                            .ghost()
                            .small()
                            .icon(IconName::WindowRestore)
                            .label("Dock back")
                            .tooltip(format!(
                                "Return to original group · {}",
                                ws.keymap.display_for("toggle_panel_window")
                            ))
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.dock_section(section, None, window, cx)
                            })),
                    )
                    .child(
                        Button::new("choose-dock")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronDown)
                            .tooltip("Choose dock position")
                            .dropdown_menu(move |menu, _, _| destinations(menu, &target, section)),
                    );
                let root = ws
                    .workspace_frame(cx)
                    .bg(ws.theme.bg_surface)
                    .child(bar)
                    .child(div().flex_1().min_h_0().overflow_hidden().child(panel));
                ws.workspace_overlays(root, window, cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl KoshWorkspace {
    // A query or commit must finish even if its initiating panel is docked
    // before the server answers. Keep these tasks on the workbench lifetime.
    pub(super) fn spawn_workspace_task<R: 'static>(
        &self,
        window: &Window,
        cx: &Context<Self>,
        task: impl AsyncFnOnce(WeakEntity<Self>, &mut AsyncWindowContext) -> R + 'static,
    ) -> gpui::Task<R> {
        if window.window_handle() == self.main_window.window_handle() {
            return cx.spawn_in(window, task);
        }
        let mut main = self.main_window.clone();
        cx.spawn(async move |ws, _| task(ws, &mut main).await)
    }

    pub(super) fn on_main(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let main = self.main_window.window_handle();
        let target = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = main.update(cx, |_, w, cx| {
                let _ = target.update(cx, |ws, cx| f(ws, w, cx));
            });
        });
    }

    pub(super) fn focus_main_dock(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut DockArea, &mut Window, &mut Context<DockArea>) + 'static,
    ) {
        if self.main_window.window_handle() == window.window_handle() {
            self.dock_area
                .update(cx, |area, cx| change(area, window, cx));
        } else {
            self.on_main(cx, move |ws, main, cx| {
                ws.dock_area.update(cx, |area, cx| change(area, main, cx));
                main.activate_window();
            });
        }
    }

    pub(super) fn activate_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.is_window_active() && self.show_search_everywhere {
            self.search_window = window.window_handle();
            self.search_input.focus_handle(cx).focus(window);
            cx.notify();
        }
    }

    pub(super) fn close_panel_windows(&mut self, cx: &mut App) {
        for floating in self.panel_windows.drain(..) {
            let _ = floating.handle.update(cx, |_, w, _| w.remove_window());
        }
    }

    fn panel_window(&self, section: WorkspaceSection) -> Option<PanelWindow> {
        self.panel_windows
            .iter()
            .find(|w| w.section == section)
            .copied()
    }

    pub(super) fn floating(&self, section: WorkspaceSection) -> bool {
        self.panel_window(section).is_some()
    }

    pub(super) fn visible_section(&self, section: WorkspaceSection, cx: &App) -> bool {
        self.floating(section)
            || self
                .dock_area
                .read(cx)
                .is_panel_active_and_open(section.panel_id_name(), cx)
    }

    pub(super) fn active_section(&self, window: &Window, cx: &App) -> Option<WorkspaceSection> {
        self.panel_windows
            .iter()
            .find(|p| p.handle == window.window_handle())
            .map(|p| p.section)
            .or_else(|| {
                self.dock_area
                    .read(cx)
                    .active_panel_name(window, cx)
                    .and_then(|name| WorkspaceSection::from_panel_id_name(&name))
            })
    }

    pub(super) fn close_active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.window_handle() != self.main_window.window_handle() {
            self.toggle_panel_window(window, cx);
        } else if !self.close_catalog_tab(window, cx) {
            self.request_close_documents(self.active_tab_idx, false, window, cx);
        }
    }

    pub(super) fn toggle_panel_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_modal_open() {
            return;
        }
        if let Some(section) = self.active_section(window, cx) {
            if self.floating(section) {
                self.dock_section(section, None, window, cx);
            } else {
                self.pop_panel(section, window, cx);
            }
        }
    }

    fn movable(
        &mut self,
        section: WorkspaceSection,
        cx: &mut Context<Self>,
    ) -> Option<DockPlacement> {
        let area = self.dock_area.read(cx);
        let home = area.find_panel_placement(section.panel_id_name(), cx)?;
        if home == DockPlacement::Center && area.panel_count_at(home, cx) <= 1 {
            self.status_notice = "Keep one panel in the main workspace.".into();
            cx.notify();
            return None;
        }
        Some(home)
    }

    pub(crate) fn pop_panel(
        &mut self,
        section: WorkspaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_modal_open() {
            return;
        }
        if self.floating(section) || self.main_window.window_handle() != window.window_handle() {
            self.show_section(section, true, window, cx);
            return;
        }
        let Some(home) = self.movable(section, cx) else {
            return;
        };
        let name = section.panel_id_name();
        let Some((group, _, index, _)) = self
            .dock_area
            .read(cx)
            .all_panel_tab_ids(cx)
            .into_iter()
            .find(|(_, _, _, n)| n == name)
        else {
            return;
        };
        // Indices in the live group omit its detached siblings. Normalize to
        // the full order so two pop-outs can return in either order.
        let mut vacancies: Vec<_> = self
            .panel_windows
            .iter()
            .filter(|p| p.group == group)
            .map(|p| p.index)
            .collect();
        vacancies.sort_unstable();
        let index = vacancies
            .into_iter()
            .fold(index, |i, gap| i + usize::from(gap <= i));
        let workspace = cx.weak_entity();
        let host = cx.new(|_| PanelHost {
            workspace,
            section,
            mounted: false,
            caption: String::new(),
        });
        let width = if home == DockPlacement::Left || home == DockPlacement::Right {
            460.
        } else {
            920.
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(width), px(600.)), cx)),
            window_min_size: Some(size(px(320.), px(220.))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(section.title_label().into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            ..Default::default()
        };
        let result = cx.open_window(options, |popup, cx| {
            #[cfg(target_os = "linux")]
            popup.set_app_id("cd.cc.kosh.Kosh");
            host.update(cx, |_, cx| {
                cx.observe_window_activation(popup, |host, popup, cx| {
                    let _ = host
                        .workspace
                        .update(cx, |ws, cx| ws.activate_search(popup, cx));
                })
                .detach();
            });
            cx.new(|cx| Root::new(host.clone(), popup, cx))
        });
        let Ok(handle) = result else {
            self.status_notice = format!(
                "Could not open a window for {}. The panel stayed docked.",
                section.title_label()
            );
            cx.notify();
            return;
        };
        let handle = AnyWindowHandle::from(handle);
        self.dock_area.update(cx, |area, cx| {
            area.set_zoomed_out(window, cx);
            area.remove_panel_by_name(name, window, cx);
        });
        self.panel_windows.push(PanelWindow {
            section,
            handle,
            home,
            group,
            index,
        });
        host.update(cx, |view, cx| {
            view.mounted = true;
            cx.notify();
        });
        self.ensure_valid_workspace_focus(None, window, cx);
        self.focus_section_window(section, window, cx);
        self.status_notice = format!(
            "{} opened in its own window. Close it to dock back.",
            section.title_label()
        );
        self.schedule_layout_save(window, cx);
        cx.notify();
    }

    pub(super) fn focus_section_window(
        &self,
        section: WorkspaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self
            .section_focus_handle(section, cx)
            .unwrap_or_else(|| self.dock_panels[section.panel_id_name()].focus_handle(cx));
        self.focus_in_section(section, focus, window, cx);
    }

    pub(super) fn focus_in_section(
        &self,
        section: WorkspaceSection,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = self
            .panel_window(section)
            .map_or(self.main_window.window_handle(), |p| p.handle);
        if handle == window.window_handle() {
            focus.focus(window);
        } else {
            let _ = handle.update(cx, |_, target, _| {
                focus.focus(target);
                target.activate_window();
            });
        }
    }

    // Dock operations always use the main window's focus tree, even when
    // initiated from a separate window or a Quick Open result.
    pub(super) fn dock_section(
        &mut self,
        section: WorkspaceSection,
        edge: Option<DockPlacement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let main = self.main_window.window_handle();
        if main != window.window_handle() {
            self.on_main(cx, move |ws, main, cx| {
                ws.dock_section(section, edge, main, cx)
            });
            return;
        }
        let name = section.panel_id_name();
        let previous = self.panel_window(section);
        let destination = if let Some(p) = previous {
            edge.unwrap_or(p.home)
        } else {
            let Some(dest) = edge else { return };
            if self.dock_area.read(cx).find_panel_placement(name, cx) == Some(dest) {
                self.show_section(section, true, window, cx);
                return;
            }
            if self.movable(section, cx).is_none() {
                return;
            }
            self.dock_area.update(cx, |area, cx| {
                area.set_zoomed_out(window, cx);
                area.remove_panel_by_name(name, window, cx);
            });
            dest
        };
        let panel = self.dock_panels[name].clone();
        self.panel_windows.retain(|p| p.section != section);
        let origin = previous.filter(|p| p.home == destination).map(|p| {
            let earlier = self
                .panel_windows
                .iter()
                .filter(|q| q.group == p.group && q.index < p.index)
                .count();
            (p.group, p.index.saturating_sub(earlier))
        });
        if let Some(p) = previous.filter(|p| p.home != destination) {
            for sibling in &mut self.panel_windows {
                if sibling.group == p.group && sibling.index > p.index {
                    sibling.index -= 1;
                }
            }
        }
        self.dock_area.update(cx, |area, cx| {
            area.dock_panel_at(panel, destination, origin, window, cx);
            area.focus_panel_by_name(name, window, cx);
        });
        if let Some(p) = previous {
            let _ = p.handle.update(cx, |_, window, _| window.remove_window());
        }
        if self.show_search_everywhere && previous.is_some_and(|p| self.search_window == p.handle) {
            self.search_window = main;
            self.search_input.focus_handle(cx).focus(window);
        } else {
            self.focus_section_window(section, window, cx);
        }
        window.activate_window();
        self.status_notice = format!("Docked {}.", section.title_label());
        self.schedule_layout_save(window, cx);
        cx.notify();
    }
}
