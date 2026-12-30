use std::sync::Arc;

use gpui::{
    App, AppContext, Context, DismissEvent, Div, DragMoveEvent, Empty, Entity,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, WeakEntity, Window, div, prelude::FluentBuilder, px, relative, rems,
};
use rust_i18n::t;

use crate::{
    ActiveTheme, AxisExt, IconName, Placement, Selectable, Sizable,
    button::{Button, ButtonVariants as _},
    dock::PanelInfo,
    h_flex,
    menu::{PopupMenu, PopupMenuItem},
    tab::{Tab, TabBar},
    v_flex,
};

use super::{
    ClosePanel, DockArea, DockEvent, DockPlacement, Panel, PanelControl, PanelEvent, PanelState,
    PanelView, StackPanel, ToggleZoom,
};

#[derive(Clone)]
struct TabState {
    closable: bool,
    zoomable: Option<PanelControl>,
    draggable: bool,
    droppable: bool,
    active_panel: Option<Arc<dyn PanelView>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DragHoverKind {
    Panel,
    Group,
}

#[derive(Clone)]
pub(crate) struct DragPanel {
    pub(crate) panel: Arc<dyn PanelView>,
    pub(crate) tab_panel: Entity<TabPanel>,
}

impl DragPanel {
    pub(crate) fn new(panel: Arc<dyn PanelView>, tab_panel: Entity<TabPanel>) -> Self {
        Self { panel, tab_panel }
    }
}

impl Render for DragPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("drag-panel")
            .cursor_grab()
            .py_1()
            .px_3()
            .w_24()
            .overflow_hidden()
            .whitespace_nowrap()
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .text_color(cx.theme().tab_foreground)
            .bg(cx.theme().tab_active)
            .opacity(0.75)
            .child(self.panel.title(window, cx))
    }
}

/// Payload for dragging an entire `TabPanel` group (all tabs together) via its grip or tab strip.
#[derive(Clone)]
pub(crate) struct DragTabGroup {
    pub(crate) tab_panel: Entity<TabPanel>,
    pub(crate) title: SharedString,
    pub(crate) count: usize,
}

impl DragTabGroup {
    pub(crate) fn new(tab_panel: Entity<TabPanel>, title: SharedString, count: usize) -> Self {
        Self {
            tab_panel,
            title,
            count,
        }
    }
}

impl Render for DragTabGroup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("drag-tab-group")
            .cursor_grab()
            .gap_1p5()
            .py_1()
            .px_3()
            .border_1()
            .border_color(cx.theme().drag_border)
            .rounded(cx.theme().radius)
            .text_xs()
            .text_color(cx.theme().tab_foreground)
            .bg(cx.theme().tab_active)
            .opacity(0.88)
            .child(self.title.clone())
            .when(self.count > 1, |this| {
                this.child(
                    div()
                        .px_1p5()
                        .rounded(cx.theme().radius_xs())
                        .bg(cx.theme().primary.opacity(0.18))
                        .text_color(cx.theme().primary)
                        .child(format!("{} tabs", self.count)),
                )
            })
    }
}

pub struct TabPanel {
    focus_handle: FocusHandle,
    dock_area: WeakEntity<DockArea>,
    /// The stock_panel can be None, if is None, that means the panels can't be split or move
    stack_panel: Option<WeakEntity<StackPanel>>,
    pub(crate) panels: Vec<Arc<dyn PanelView>>,
    pub(crate) active_ix: usize,
    /// If this is true, the Panel closable will follow the active panel's closable,
    /// otherwise this TabPanel will not able to close
    ///
    /// This is used for Dock to limit the last TabPanel not able to close, see [`super::Dock::new`].
    pub(crate) closable: bool,

    tab_bar_scroll_handle: ScrollHandle,
    zoomed: bool,
    collapsed: bool,
    /// When drag move, will get the placement of the panel to be split
    will_split_placement: Option<Placement>,
    /// Active drag type currently hovering this panel bounds
    drag_hover_kind: Option<DragHoverKind>,
    /// Screen bounds of this TabPanel for spatial directional focus navigation
    pub(crate) last_bounds: Option<gpui::Bounds<Pixels>>,
    /// Is TabPanel used in Tiles.
    in_tiles: bool,
    /// True when the pointer is hovering the slim top drag bezel in single-tab edge-grip mode.
    single_header_hovered: bool,
    panel_menu: Option<Entity<PopupMenu>>,
    menu_subscription: Option<gpui::Subscription>,
}

impl Panel for TabPanel {
    fn panel_name(&self) -> &'static str {
        "TabPanel"
    }

    fn title(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.active_panel(cx)
            .map(|panel| panel.title(window, cx))
            .unwrap_or("Empty Tab".into_any_element())
    }

    fn closable(&self, cx: &App) -> bool {
        if !self.closable {
            return false;
        }

        // 1. When is the final panel in the dock, it will not able to close.
        // 2. When is in the Tiles, it will always able to close (by active panel state).
        if !self.draggable(cx) && !self.in_tiles {
            return false;
        }

        self.active_panel(cx)
            .map(|panel| panel.closable(cx))
            .unwrap_or(false)
    }

    fn zoomable(&self, cx: &App) -> Option<PanelControl> {
        self.active_panel(cx).and_then(|panel| panel.zoomable(cx))
    }

    fn visible(&self, cx: &App) -> bool {
        self.visible_panels(cx).next().is_some()
    }

    fn set_zoomed(&mut self, zoomed: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.zoomed = zoomed;
        cx.notify();
    }

    fn dropdown_menu(
        &mut self,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PopupMenu {
        if let Some(panel) = self.active_panel(cx) {
            panel.dropdown_menu(menu, window, cx)
        } else {
            menu
        }
    }

    fn toolbar_buttons(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<Button>> {
        self.active_panel(cx)
            .and_then(|panel| panel.toolbar_buttons(window, cx))
    }

    fn dump(&self, cx: &App) -> PanelState {
        let mut state = PanelState::new(self);
        state.info = PanelInfo::tabs(self.active_ix);
        for panel in self.panels.iter() {
            state.add_child(panel.dump(cx));
        }
        state
    }

    fn inner_padding(&self, cx: &App) -> bool {
        self.active_panel(cx)
            .is_none_or(|panel| panel.inner_padding(cx))
    }
}

impl TabPanel {
    pub fn new(
        stack_panel: Option<WeakEntity<StackPanel>>,
        dock_area: WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        cx.on_focus_in(&focus_handle, window, |this, window, cx| {
            this.mark_focused(window, cx);
        })
        .detach();
        Self {
            focus_handle,
            dock_area,
            stack_panel,
            panels: Vec::new(),
            active_ix: 0,
            tab_bar_scroll_handle: ScrollHandle::new(),
            will_split_placement: None,
            drag_hover_kind: None,
            last_bounds: None,
            zoomed: false,
            collapsed: false,
            closable: true,
            in_tiles: false,
            single_header_hovered: false,
            panel_menu: None,
            menu_subscription: None,
        }
    }

    /// Mark the TabPanel as being used in Tiles.
    pub(super) fn set_in_tiles(&mut self, in_tiles: bool) {
        self.in_tiles = in_tiles;
    }

    pub(super) fn set_parent(&mut self, view: WeakEntity<StackPanel>) {
        self.stack_panel = Some(view);
    }

    /// Return current active_panel View
    pub fn active_panel(&self, cx: &App) -> Option<Arc<dyn PanelView>> {
        let panel = self.panels.get(self.active_ix);

        if let Some(panel) = panel {
            if panel.visible(cx) {
                Some(panel.clone())
            } else {
                // Return the first visible panel
                self.visible_panels(cx).next()
            }
        } else {
            None
        }
    }

    pub fn tab_entries(&self, cx: &App) -> Vec<(String, String)> {
        self.panels
            .iter()
            .map(|p| {
                let pname = p.panel_name(cx).to_string();
                let label = p
                    .tab_name(cx)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| pname.clone());
                (pname, label)
            })
            .collect()
    }

    pub fn tab_panel_names(&self, cx: &App) -> Vec<String> {
        self.panels
            .iter()
            .map(|p| p.panel_name(cx).to_string())
            .collect()
    }

    pub fn activate_ix_preserving_focus(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.panels.len() || ix == self.active_ix {
            return;
        }
        let last_active_ix = self.active_ix;
        self.active_ix = ix;
        self.tab_bar_scroll_handle.scroll_to_item(ix);
        cx.spawn_in(window, async move |view, cx| {
            _ = cx.update(|window, cx| {
                _ = view.update(cx, |view, cx| {
                    if let Some(last_active) = view.panels.get(last_active_ix) {
                        last_active.set_active(false, window, cx);
                    }
                    if let Some(active) = view.panels.get(view.active_ix) {
                        active.set_active(true, window, cx);
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub fn select_next_tab(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() <= 1 {
            return;
        }
        let next = if reverse {
            if self.active_ix == 0 {
                self.panels.len() - 1
            } else {
                self.active_ix - 1
            }
        } else {
            (self.active_ix + 1) % self.panels.len()
        };
        self.set_active_ix(next, window, cx);
    }

    /// Trap `Tab` / `Shift+Tab` inside this `TabPanel` so focus never leaks into neighboring dock panels.
    fn trap_tab_focus(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.contains_focused(window, cx) {
            return;
        }
        crate::root::request_tab_autoscroll(cx);
        let prev_focus = window.focused(cx);
        if reverse {
            window.focus_prev();
        } else {
            window.focus_next();
        }
        if self.focus_handle.contains_focused(window, cx) {
            return;
        }

        let first_outside = window.focused(cx);
        for _ in 0..512 {
            if reverse {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            if self.focus_handle.contains_focused(window, cx) {
                return;
            }
            if window.focused(cx) == first_outside {
                break;
            }
        }

        if let Some(prev) = prev_focus {
            window.focus(&prev);
        } else {
            self.focus_active_panel(window, cx);
        }
    }

    pub fn select_tab_ix(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.is_empty() {
            return;
        }
        let clamped = ix.min(self.panels.len() - 1);
        self.set_active_ix(clamped, window, cx);
    }

    pub fn set_active_ix(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_focused(window, cx);
        if ix == self.active_ix {
            return;
        }

        let last_active_ix = self.active_ix;

        self.active_ix = ix;
        self.tab_bar_scroll_handle.scroll_to_item(ix);
        self.focus_active_panel(window, cx);

        // Sync the active state to all panels
        cx.spawn_in(window, async move |view, cx| {
            _ = cx.update(|window, cx| {
                _ = view.update(cx, |view, cx| {
                    if let Some(last_active) = view.panels.get(last_active_ix) {
                        last_active.set_active(false, window, cx);
                    }
                    if let Some(active) = view.panels.get(view.active_ix) {
                        active.set_active(true, window, cx);
                    }
                });
            });
        })
        .detach();

        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    /// Add a panel to the end of the tabs
    pub fn add_panel(
        &mut self,
        panel: Arc<dyn PanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_panel_with_active(panel, true, window, cx);
    }

    fn add_panel_with_active(
        &mut self,
        panel: Arc<dyn PanelView>,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        assert_ne!(
            panel.panel_name(cx),
            "StackPanel",
            "can not allows add `StackPanel` to `TabPanel`"
        );

        let new_name = panel.panel_name(cx);
        if let Some(existing_ix) = self.panels.iter().position(|p| {
            p.view().entity_id() == panel.view().entity_id()
                || (!new_name.is_empty() && p.panel_name(cx) == new_name)
        }) {
            if active {
                self.set_active_ix(existing_ix, window, cx);
            }
            return;
        }

        panel.on_added_to(cx.entity().downgrade(), window, cx);
        self.panels.push(panel);
        // set the active panel to the new panel
        if active {
            self.set_active_ix(self.panels.len() - 1, window, cx);
        }
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    /// Add panel to try to split
    pub fn add_panel_at(
        &mut self,
        panel: Arc<dyn PanelView>,
        placement: Placement,
        size: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |view, cx| {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.will_split_placement = Some(placement);
                    view.split_panel(panel, placement, size, window, cx)
                })
                .ok()
            })
            .ok()
        })
        .detach();
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    pub(super) fn insert_panel_at(
        &mut self,
        panel: Arc<dyn PanelView>,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_name = panel.panel_name(cx);
        if let Some(existing_ix) = self.panels.iter().position(|p| {
            p.view().entity_id() == panel.view().entity_id()
                || (!new_name.is_empty() && p.panel_name(cx) == new_name)
        }) {
            self.set_active_ix(existing_ix, window, cx);
            return;
        }

        let ix = ix.min(self.panels.len());
        panel.on_added_to(cx.entity().downgrade(), window, cx);
        self.panels.insert(ix, panel);
        self.set_active_ix(ix, window, cx);
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    /// Remove a panel from the tab panel
    pub fn remove_panel(
        &mut self,
        panel: Arc<dyn PanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detach_panel(panel, window, cx);
        self.remove_self_if_empty(window, cx);
        cx.emit(PanelEvent::ZoomOut);
        cx.emit(PanelEvent::LayoutChanged);
    }

    fn detach_panel(
        &mut self,
        panel: Arc<dyn PanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.panels.iter().position(|p| p.view() == panel.view()) else {
            return;
        };
        self.panels.remove(index);
        panel.on_removed(window, cx);
        // Keep the same document selected if a preceding tab was closed.
        // The next document may occupy the same numeric index as the old one.
        if index < self.active_ix {
            self.active_ix -= 1;
        } else if index == self.active_ix {
            self.active_ix = index.min(self.panels.len().saturating_sub(1));
            if let Some(next) = self.panels.get(self.active_ix) {
                next.set_active(true, window, cx);
                self.focus_active_panel(window, cx);
            }
        }
        self.tab_bar_scroll_handle.scroll_to_item(self.active_ix);
        cx.notify();
    }

    /// Check to remove self from the parent StackPanel, if there is no panel left
    fn remove_self_if_empty(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panels.is_empty() {
            return;
        }

        let tab_view = cx.entity().clone();
        if let Some(stack_panel) = self.stack_panel.as_ref() {
            _ = stack_panel.update(cx, |view, cx| {
                view.remove_panel(Arc::new(tab_view), window, cx);
            });
        }
    }

    pub(super) fn set_collapsed(
        &mut self,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.collapsed = collapsed;
        if let Some(panel) = self.panels.get(self.active_ix) {
            panel.set_active(!collapsed, window, cx);
        }
        cx.notify();
    }

    fn is_locked(&self, cx: &App) -> bool {
        let Some(dock_area) = self.dock_area.upgrade() else {
            return true;
        };

        if dock_area.read(cx).is_locked() {
            return true;
        }

        if self.zoomed {
            return true;
        }

        self.stack_panel.is_none()
    }

    /// Return true if self or parent only have last panel.
    fn is_last_panel(&self, cx: &App) -> bool {
        if let Some(parent) = &self.stack_panel
            && let Some(stack_panel) = parent.upgrade()
                && !stack_panel.read(cx).is_last_panel(cx) {
                    return false;
                }

        self.panels.len() <= 1
    }

    /// Return all visible panels
    fn visible_panels<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = Arc<dyn PanelView>> + 'a {
        self.panels.iter().filter_map(|panel| {
            if panel.visible(cx) {
                Some(panel.clone())
            } else {
                None
            }
        })
    }

    /// Return true if the tab panel is draggable.
    ///
    /// E.g. if the parent and self only have one panel, it is not draggable.
    fn draggable(&self, cx: &App) -> bool {
        !self.is_locked(cx) && !self.is_last_panel(cx)
    }

    /// Return true if the tab panel is droppable.
    ///
    /// E.g. if the tab panel is locked, it is not droppable.
    fn droppable(&self, cx: &App) -> bool {
        !self.is_locked(cx)
    }

    fn render_toolbar(
        &mut self,
        state: &TabState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.collapsed {
            return div();
        }

        let zoomed = self.zoomed;
        let zoomable_toolbar_visible = state.zoomable.is_some_and(|v| v.toolbar_visible());
        let active_panel_name = self
            .active_panel(cx)
            .map(|p| SharedString::from(p.panel_name(cx).to_string()));
        let can_minimize = !zoomed
            && active_panel_name.as_ref().is_some_and(|n| !n.is_empty())
            && (self.panels.len() > 1
                || self.dock_area.upgrade().is_some_and(|da| {
                    da.read(cx).has_other_panels(cx.entity().entity_id(), cx)
                }));

        h_flex()
            .gap_1()
            .occlude()
            .when_some(self.toolbar_buttons(window, cx), |this, buttons| {
                this.children(
                    buttons
                        .into_iter()
                        .map(|btn| btn.xsmall().ghost().tab_stop(false)),
                )
            })
            .when(can_minimize, |this| {
                let panel_name = active_panel_name.clone().unwrap_or_default();
                let dock_area = self.dock_area.clone();
                this.child(
                    Button::new("minimize-to-shelf")
                        .icon(IconName::WindowMinimize)
                        .xsmall()
                        .ghost()
                        .tab_stop(false)
                        .tooltip("Minimize Panel to Tab Shelf")
                        .on_click(move |_, _, cx| {
                            if let Some(da) = dock_area.upgrade() {
                                da.update(cx, |_, cx| {
                                    cx.emit(DockEvent::MinimizePanel(panel_name.clone()));
                                });
                            }
                        }),
                )
            })
            .map(|this| {
                let value = if zoomed {
                    Some(("zoom-out", IconName::Minimize, t!("Dock.Zoom Out")))
                } else if zoomable_toolbar_visible {
                    Some(("zoom-in", IconName::Maximize, t!("Dock.Zoom In")))
                } else {
                    None
                };

                if let Some((id, icon, tooltip)) = value {
                    this.child(
                        Button::new(id)
                            .icon(icon)
                            .xsmall()
                            .ghost()
                            .tab_stop(false)
                            .tooltip_with_action(tooltip, &ToggleZoom, None)
                            .when(zoomed, |this| this.selected(true))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.on_action_toggle_zoom(&ToggleZoom, window, cx)
                            })),
                    )
                } else {
                    this
                }
            })
    }

    fn render_dock_toggle_button(
        &self,
        placement: DockPlacement,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        if self.zoomed {
            return None;
        }

        let dock_area = self.dock_area.upgrade()?.read(cx);
        if !dock_area.toggle_button_visible {
            return None;
        }
        if !dock_area.is_dock_collapsible(placement, cx) {
            return None;
        }

        let view_entity_id = cx.entity().entity_id();
        let toggle_button_panels = dock_area.toggle_button_panels;

        // Check if current TabPanel's entity_id matches the one stored in DockArea for this placement
        if !match placement {
            DockPlacement::Left => {
                dock_area.left_dock.is_some() && toggle_button_panels.left == Some(view_entity_id)
            }
            DockPlacement::Right => {
                dock_area.right_dock.is_some() && toggle_button_panels.right == Some(view_entity_id)
            }
            DockPlacement::Bottom => {
                dock_area.bottom_dock.is_some()
                    && toggle_button_panels.bottom == Some(view_entity_id)
            }
            DockPlacement::Center => unreachable!(),
        } {
            return None;
        }

        let is_open = dock_area.is_dock_open(placement, cx);

        let icon = match placement {
            DockPlacement::Left => {
                if is_open {
                    IconName::PanelLeft
                } else {
                    IconName::PanelLeftOpen
                }
            }
            DockPlacement::Right => {
                if is_open {
                    IconName::PanelRight
                } else {
                    IconName::PanelRightOpen
                }
            }
            DockPlacement::Bottom => {
                if is_open {
                    IconName::PanelBottom
                } else {
                    IconName::PanelBottomOpen
                }
            }
            DockPlacement::Center => unreachable!(),
        };

        Some(
            Button::new(SharedString::from(format!("toggle-dock:{:?}", placement)))
                .icon(icon)
                .xsmall()
                .ghost()
                .tab_stop(false)
                .tooltip(match is_open {
                    true => t!("Dock.Collapse"),
                    false => t!("Dock.Expand"),
                })
                .on_click(cx.listener({
                    let dock_area = self.dock_area.clone();
                    move |_, _, window, cx| {
                        _ = dock_area.update(cx, |dock_area, cx| {
                            dock_area.toggle_dock(placement, window, cx);
                        });
                    }
                })),
        )
    }

    fn mark_focused(&self, window: &mut Window, cx: &mut Context<Self>) {
        let my_id = cx.entity().entity_id();
        let dock_area = self.dock_area.clone();
        window.defer(cx, move |_, cx| {
            let _ = dock_area.update(cx, |dock_area, cx| {
                dock_area.set_focused_tab_panel(Some(my_id), cx);
            });
        });
    }

    fn is_panel_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        let dock_focused = self
            .dock_area
            .upgrade()
            .map(|d| d.read(cx).is_tab_panel_focused(cx.entity().entity_id()))
            .unwrap_or(false);
        dock_focused || self.focus_handle(cx).contains_focused(window, cx)
    }

    fn open_panel_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.active_panel(cx) else { return };
        if self.panel_menu.take().is_some() {
            self.menu_subscription = None;
            self.focus_active_panel(window, cx);
            cx.notify();
            return;
        }
        let title = active.tab_name(cx).unwrap_or_else(|| active.panel_name(cx).into());
        let name = SharedString::from(active.panel_name(cx));
        let dock = self.dock_area.clone();
        let zoomed = self.zoomed;
        let zoomable = self.zoomable(cx).is_some();
        let closable = self.closable(cx);
        let can_hide = !zoomed && (self.panels.len() > 1 || dock.upgrade().is_some_and(|d|
            d.read(cx).has_other_panels(cx.entity().entity_id(), cx)));
        let target = cx.weak_entity();
        let items: Vec<_> = self.panels.iter().enumerate()
            .filter(|(_, panel)| panel.visible(cx))
            .map(|(ix, panel)| (ix, panel.tab_name(cx).unwrap_or_else(|| panel.panel_name(cx).into())))
            .collect();
        let current = self.active_ix;
        let popup = PopupMenu::build(window, cx, move |menu, window, cx| {
            let available = (window.viewport_size().height - px(20.)).min(px(440.));
            let scroll = window.rem_size() * (items.len() + 7) as f32 * 2.25 > available;
            let mut menu = menu.min_w(px(198.)).scrollable(scroll).max_h(available);
            if items.len() == 1 {
                menu = menu.label(title);
            }
            if items.len() > 1 {
                for (ix, text) in items {
                    let panel = target.clone();
                    menu = menu.item(PopupMenuItem::new(text).checked(current == ix)
                        .on_click(move |_, window, cx| {
                            let _ = panel.update(cx, |view, cx| {
                                view.select_tab_ix(ix, window, cx);
                                view.focus_active_panel(window, cx);
                            });
                        }));
                }
                menu = menu.separator();
            }
            menu = active.dropdown_menu(menu, window, cx);
            if zoomable {
                let panel = target.clone();
                menu = menu.item(PopupMenuItem::new(if zoomed { "Restore size" } else { "Maximize" })
                    .on_click(move |_, w, cx| {
                        let _ = panel.update(cx, |v, cx| v.on_action_toggle_zoom(&ToggleZoom, w, cx));
                    }));
            }
            if can_hide {
                menu = menu.item(PopupMenuItem::new("Minimize to shelf").on_click(move |_, _, cx| {
                    let _ = dock.update(cx, |_, cx| cx.emit(DockEvent::MinimizePanel(name.clone())));
                }));
            }
            if closable {
                menu = menu.item(PopupMenuItem::new("Close").on_click(move |_, w, cx| {
                    let _ = target.update(cx, |v, cx| v.on_action_close_panel(&ClosePanel, w, cx));
                }));
            }
            menu
        });
        popup.focus_handle(cx).focus(window);
        self.menu_subscription = Some(cx.subscribe_in(&popup, window, |this, menu, _: &DismissEvent, window, cx| {
            if menu.focus_handle(cx).contains_focused(window, cx) {
                this.focus_active_panel(window, cx);
            }
            this.panel_menu = None;
            this.menu_subscription = None;
            cx.notify();
        }));
        self.panel_menu = Some(popup);
        cx.notify();
    }

    fn render_panel_grip(&self, state: &TabState, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(panel) = state.active_panel.clone() else { return div().into_any_element() };
        let title = panel.tab_name(cx).unwrap_or_else(|| panel.panel_name(cx).into());
        let hint = if state.draggable { "Drag to move" } else { "Panel actions" };
        let label = format!("{title} · {hint} · Shift+F10");
        let color = cx.theme().tab_foreground;
        let hover = cx.theme().primary.opacity(0.18);
        let owner = cx.entity();
        let dot = || div().size(px(2.5)).rounded_full().bg(color);
        let dots = || h_flex().gap(px(2.5)).child(dot()).child(dot());
        v_flex()
            .id("panel-grip")
            .absolute().top(px(1.)).left(px(1.))
            .w(px(17.)).h(px(24.)).items_center().justify_center().gap(px(2.5))
            .rounded(cx.theme().radius_xs())
            .occlude()
            .hover(move |s| s.bg(hover))
            .cursor_pointer()
            .child(dots()).child(dots()).child(dots())
            .when(self.panel_menu.is_none(), |grip| {
                grip.tooltip(move |window, cx| crate::tooltip::Tooltip::new(label.clone()).build(window, cx))
            })
            .on_click(cx.listener(|view, _, w, cx| view.open_panel_menu(w, cx)))
            .when(state.draggable, |grip| {
                grip.cursor_grab().on_drag(DragPanel::new(panel, owner), |drag, _, _, cx| {
                    cx.stop_propagation();
                    cx.new(|_| drag.clone())
                })
            })
            .into_any_element()
    }

    fn render_title_bar(
        &mut self,
        state: &TabState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().clone();

        let Some(dock_area) = self.dock_area.upgrade() else {
            return div().into_any_element();
        };

        let left_dock_button = self.render_dock_toggle_button(DockPlacement::Left, window, cx);
        let bottom_dock_button = self.render_dock_toggle_button(DockPlacement::Bottom, window, cx);
        let right_dock_button = self.render_dock_toggle_button(DockPlacement::Right, window, cx);
        let has_extend_dock_button = left_dock_button.is_some() || bottom_dock_button.is_some();

        let is_bottom_dock = bottom_dock_button.is_some();

        let _panel_style = dock_area.read(cx).panel_style;
        let visible_panels = self.visible_panels(cx).collect::<Vec<_>>();
        let is_panel_focused = self.is_panel_focused(window, cx);
        let show_focus = cx.theme().show_focus_indicator;

        if visible_panels.len() == 1
            && let Some(panel) = visible_panels.first()
        {
            if !panel.visible(cx) {
                return div().into_any_element();
            }

            let title_style = panel.title_style(cx);
            let bar_r = cx.theme().panel_radius.max(px(0.));
            let header_mode = cx.theme().single_tab_header_mode.as_ref();

            if should_use_single_tab_smart_handle(self.collapsed, header_mode) {
                let is_compact_bar = header_mode == "compact";
                let revealed = is_compact_bar || self.single_header_hovered;
                // Keep slim height stable so right-side Close/Zoom/Minimize controls never jump away on hover.
                let bar_h = if is_compact_bar { px(22.) } else { px(19.) };
                let drag_panel = panel.clone();
                let drop_view = view.clone();
                let dock_hover_bg = cx.theme().accent.opacity(0.08);
                let dot_col = cx.theme().muted_foreground.opacity(0.75);
                let idle_pill_col = cx.theme().muted_foreground.opacity(0.42);
                let bar_bg = if revealed {
                    cx.theme().tab_bar
                } else {
                    gpui::Hsla::transparent_black()
                };
                let bar_border = cx.theme().border.opacity(0.65);
                let title_fg = cx.theme().muted_foreground;

                let mut root = h_flex()
                    .id("single-panel-smart-handle")
                    .w_full()
                    .h(bar_h)
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px_1p5()
                    .gap_1()
                    .rounded_tl(bar_r)
                    .rounded_tr(bar_r)
                    .bg(bar_bg)
                    .when(revealed, |s| s.border_b_1().border_color(bar_border))
                    .when_some(title_style, |this, t| {
                        this.when(revealed, |el| el.bg(t.background).text_color(t.foreground))
                    })
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        if view.single_header_hovered != *hovered {
                            view.single_header_hovered = *hovered;
                            cx.notify();
                        }
                    }))
                    .when(state.droppable, |this| {
                        this.drag_over::<DragPanel>(|el, _, _, cx| {
                            el.bg(cx.theme().drop_target)
                                .border_b_2()
                                .border_color(cx.theme().drag_border)
                        })
                        .on_drop(cx.listener(move |this, drag: &DragPanel, window, cx| {
                            cx.stop_propagation();
                            this.will_split_placement = None;
                            this.on_drop(drag, Some(0), true, window, cx);
                        }))
                        .drag_over::<DragTabGroup>(|el, _, _, cx| {
                            el.bg(cx.theme().drop_target)
                                .border_b_2()
                                .border_color(cx.theme().drag_border)
                        })
                        .on_drop(cx.listener(move |this, drag: &DragTabGroup, window, cx| {
                            cx.stop_propagation();
                            this.will_split_placement = None;
                            this.on_drop_group(drag, window, cx);
                        }))
                    });

                let title_el = revealed.then(|| panel.title(window, cx));
                let suffix_el = revealed.then(|| panel.title_suffix(window, cx)).flatten();
                let active_panel_name = SharedString::from(panel.panel_name(cx).to_string());
                let is_closable_native = state.closable && panel.closable(cx);
                let has_other_panels = dock_area
                    .read(cx)
                    .has_other_panels(cx.entity().entity_id(), cx);
                let can_close_or_hide = is_closable_native
                    || self.zoomed
                    || (has_other_panels && !active_panel_name.is_empty());
                let dock_area_close = self.dock_area.clone();
                let panel_name_close = active_panel_name.clone();
                let is_zoomed_now = self.zoomed;
                let toolbar_el = self.render_toolbar(state, window, cx);

                if has_extend_dock_button {
                    root = root.child(
                        h_flex()
                            .occlude()
                            .flex_shrink_0()
                            .gap_1()
                            .opacity(if revealed { 1.0 } else { 0.45 })
                            .children(left_dock_button)
                            .children(bottom_dock_button),
                    );
                }

                let dot = move || div().w(px(2.)).h(px(2.)).rounded_full().bg(dot_col);
                let mut grip_center = h_flex()
                    .id("tab")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .overflow_hidden()
                    .when(state.draggable, |d| {
                        d.cursor_grab().on_drag(
                            DragPanel {
                                panel: drag_panel.clone(),
                                tab_panel: drop_view.clone(),
                            },
                            |drag, _, _, cx| {
                                cx.stop_propagation();
                                cx.new(|_| drag.clone())
                            },
                        )
                    })
                    .hover(move |s| s.bg(dock_hover_bg));

                if let Some(title_node) = title_el {
                    grip_center = grip_center.child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .flex_shrink_0()
                            .child(h_flex().gap(px(1.5)).child(dot()).child(dot()))
                            .child(
                                div()
                                    .text_size(rems(0.72))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(title_fg)
                                    .truncate()
                                    .child(title_node),
                            ),
                    );
                } else {
                    grip_center = grip_center.child(
                        div()
                            .w(px(36.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(idle_pill_col),
                    );
                }

                root = root
                    .child(grip_center)
                    .children(suffix_el)
                    .child(
                        h_flex()
                            .occlude()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .opacity(if revealed { 1.0 } else { 0.55 })
                            .child(toolbar_el)
                            .when(can_close_or_hide, |bar| {
                                bar.child(
                                    Button::new("single-panel-close")
                                        .icon(IconName::Close)
                                        .xsmall()
                                        .ghost()
                                        .tab_stop(false)
                                        .tooltip(if is_closable_native {
                                            "Close Panel"
                                        } else if is_zoomed_now {
                                            "Exit Fullscreen & Hide Panel"
                                        } else {
                                            "Hide Panel to Tab Shelf"
                                        })
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            if view.closable(cx) {
                                                view.on_action_close_panel(&ClosePanel, window, cx);
                                                return;
                                            }
                                            if view.zoomed {
                                                view.on_action_toggle_zoom(&ToggleZoom, window, cx);
                                            }
                                            if !panel_name_close.is_empty()
                                                && let Some(da) = dock_area_close.upgrade()
                                            {
                                                da.update(cx, |_, cx| {
                                                    cx.emit(DockEvent::MinimizePanel(
                                                        panel_name_close.clone(),
                                                    ));
                                                });
                                            }
                                        })),
                                )
                            })
                            .children(right_dock_button),
                    );

                return root.into_any_element();
            }

            return h_flex()
                .justify_between()
                .text_size(rems(0.88))
                .font_weight(gpui::FontWeight::MEDIUM)
                .line_height(rems(1.1))
                .h(px(32.))
                .py_1()
                .pl_3()
                .pr_2()
                .rounded_tl(bar_r)
                .rounded_tr(bar_r)
                .bg(cx.theme().tab_bar)
                .border_b_1()
                .border_color(cx.theme().border)
                .when(left_dock_button.is_some(), |this| this.pl_2())
                .when(right_dock_button.is_some(), |this| this.pr_2())
                .when_some(title_style, |this, theme| {
                    this.bg(theme.background).text_color(theme.foreground)
                })
                .when(has_extend_dock_button, |this| {
                    this.child(
                        h_flex()
                            .flex_shrink_0()
                            .mr_1()
                            .gap_1()
                            .children(left_dock_button)
                            .children(bottom_dock_button),
                    )
                })
                .child(
                    div()
                        .id("tab")
                        .flex_1()
                        .min_w_16()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .when(state.draggable, |this| this.cursor_grab())
                        .child(panel.title(window, cx))
                        .when(state.draggable, |this| {
                            this.on_drag(
                                DragPanel {
                                    panel: panel.clone(),
                                    tab_panel: view,
                                },
                                |drag, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.new(|_| drag.clone())
                                },
                            )
                        }),
                )
                .children(panel.title_suffix(window, cx))
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .ml_1()
                        .gap_1()
                        .child(self.render_toolbar(state, window, cx))
                        .children(right_dock_button),
                )
                .into_any_element();
        }

        let tabs_count = self.panels.len();
        let group_title: SharedString = state
            .active_panel
            .as_ref()
            .map(|p| SharedString::from(p.panel_name(cx)))
            .unwrap_or_else(|| SharedString::from("Panel Group"));
        let group_drag = DragTabGroup::new(view.clone(), group_title, tabs_count);

        let show_overflow_grip = state.draggable
            && !self.collapsed
            && f32::from(self.tab_bar_scroll_handle.max_offset().width) > 4.0;
        let visible_panels: Vec<(usize, &Arc<dyn PanelView>)> = self
            .panels
            .iter()
            .enumerate()
            .filter(|(_, p)| p.visible(cx))
            .collect();
        let vis_to_panel_ix: Vec<usize> = visible_panels.iter().map(|(ix, _)| *ix).collect();
        let active_vis_ix = state
            .active_panel
            .as_ref()
            .and_then(|active| visible_panels.iter().position(|(_, p)| *p == active));
        let has_tab_overflow = !self.collapsed
            && f32::from(self.tab_bar_scroll_handle.max_offset().width) > 2.0;
        let dock_area_click = self.dock_area.clone();
        let is_collapsed_now = self.collapsed;

        TabBar::new("tab-bar")
            .tab_item_top_offset(px(0.))
            .track_scroll(&self.tab_bar_scroll_handle)
            .menu(has_tab_overflow)
            .when_some(active_vis_ix, |this, ix| this.selected_index(ix))
            .on_click(cx.listener(move |view, vis_ix: &usize, window, cx| {
                if let Some(&orig_ix) = vis_to_panel_ix.get(*vis_ix) {
                    view.set_active_ix(orig_ix, window, cx);
                    if is_bottom_dock && is_collapsed_now {
                        _ = dock_area_click.update(cx, |dock_area, cx| {
                            dock_area.toggle_dock(DockPlacement::Bottom, window, cx);
                        });
                    }
                }
            }))
            .when(has_extend_dock_button || show_overflow_grip, |this| {
                this.prefix(
                    h_flex()
                        .items_center()
                        .h_full()
                        .px_1p5()
                        .gap_1()
                        .when(show_overflow_grip, |this| {
                            let dot = || div().w(px(2.5)).h(px(2.5)).rounded_full().bg(cx.theme().muted_foreground);
                            this.child(
                                div()
                                    .id("panel-group-drag-grip")
                                    .cursor_grab()
                                    .px_1()
                                    .py_1()
                                    .rounded(cx.theme().radius_xs())
                                    .hover(|this| this.bg(cx.theme().accent.opacity(0.15)))
                                    .tooltip(|window, cx| {
                                        crate::tooltip::Tooltip::new("Drag entire panel group")
                                            .build(window, cx)
                                    })
                                    .child(
                                        h_flex()
                                            .gap(px(2.))
                                            .child(v_flex().gap(px(2.)).child(dot()).child(dot()).child(dot()))
                                            .child(v_flex().gap(px(2.)).child(dot()).child(dot()).child(dot())),
                                    )
                                    .on_drag(group_drag.clone(), |drag, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.new(|_| drag.clone())
                                    }),
                            )
                        })
                        .children(left_dock_button)
                        .children(bottom_dock_button),
                )
            })
            .children(self.panels.iter().enumerate().filter_map(|(ix, panel)| {
                let mut active = state.active_panel.as_ref() == Some(panel);
                let droppable = self.collapsed;

                if !panel.visible(cx) {
                    return None;
                }

                // Always not show active tab style, if the panel is collapsed
                if self.collapsed {
                    active = false;
                }

                Some(
                    Tab::default()
                        .map(|this| {
                            if let Some(tab_name) = panel.tab_name(cx) {
                                this.child(tab_name)
                            } else {
                                this.child(panel.title(window, cx))
                            }
                        })
                        .selected(active)
                        .focus_accent(active && is_panel_focused && show_focus)
                        .when(panel.closable(cx) && state.closable, |this| {
                            let panel_close = panel.clone();
                            this.on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.remove_panel(panel_close.clone(), window, cx);
                                }),
                            )
                        })
                        .when(!droppable, |this| {
                            this.when(state.draggable, |this| {
                                this.on_drag(
                                    DragPanel::new(panel.clone(), view.clone()),
                                    |drag, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.new(|_| drag.clone())
                                    },
                                )
                            })
                            .when(state.droppable, |this| {
                                this.drag_over::<DragPanel>(|this, _, _, cx| {
                                    this.rounded_l_none()
                                        .border_l_2()
                                        .border_r_0()
                                        .border_color(cx.theme().drag_border)
                                })
                                .on_drop(cx.listener(
                                    move |this, drag: &DragPanel, window, cx| {
                                        cx.stop_propagation();
                                        this.will_split_placement = None;
                                        this.on_drop(drag, Some(ix), true, window, cx)
                                    },
                                ))
                            })
                        }),
                )
            }))
            .last_empty_space(
                // empty space to allow dragging the whole panel group OR dropping a tab at the end
                div()
                    .id("tab-bar-empty-space")
                    .h_full()
                    .flex_grow()
                    .min_w_16()
                    .when(state.draggable && !self.collapsed, |this| {
                        this.cursor_grab().on_drag(group_drag, |drag, _, _, cx| {
                            cx.stop_propagation();
                            cx.new(|_| drag.clone())
                        })
                    })
                    .when(state.droppable, |this| {
                        this.drag_over::<DragPanel>(|this, _, _, cx| {
                            this.bg(cx.theme().drop_target)
                        })
                        .on_drop(cx.listener(
                            move |this, drag: &DragPanel, window, cx| {
                                cx.stop_propagation();
                                this.will_split_placement = None;

                                let ix = if drag.tab_panel == view {
                                    Some(tabs_count.saturating_sub(1))
                                } else {
                                    None
                                };

                                this.on_drop(drag, ix, false, window, cx)
                            },
                        ))
                        .drag_over::<DragTabGroup>(|this, _, _, cx| {
                            this.bg(cx.theme().drop_target)
                        })
                        .on_drop(cx.listener(
                            move |this, drag: &DragTabGroup, window, cx| {
                                cx.stop_propagation();
                                this.will_split_placement = None;
                                this.on_drop_group(drag, window, cx)
                            },
                        ))
                    }),
            )
            .when(!self.collapsed, |this| {
                this.suffix(
                    h_flex()
                        .items_center()
                        .h_full()
                        .px_2()
                        .gap_1()
                        .children(
                            self.active_panel(cx)
                                .and_then(|panel| panel.title_suffix(window, cx)),
                        )
                        .child(self.render_toolbar(state, window, cx))
                        .when_some(right_dock_button, |this, btn| this.child(btn)),
                )
            })
            .into_any_element()
    }

    fn render_active_panel(
        &self,
        state: &TabState,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.collapsed {
            return Empty {}.into_any_element();
        }

        let Some(active_panel) = state.active_panel.as_ref() else {
            return Empty {}.into_any_element();
        };

        let is_render_in_tabs = self.panels.len() > 1 && self.inner_padding(cx);
        let body_r = cx.theme().panel_radius;

        v_flex()
            .id("active-panel")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(cx.theme().background)
            .rounded_bl(body_r)
            .rounded_br(body_r)
            .overflow_hidden()
            .when(is_render_in_tabs, |this| this.pt_2())
            .child(
                div()
                    .id("tab-content")
                    .overflow_y_scroll()
                    .overflow_x_hidden()
                    .overflow_hidden()
                    .rounded_bl(body_r)
                    .rounded_br(body_r)
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        active_panel
                            .view()
                            .cached(StyleRefinement::default().absolute().size_full()),
                    ),
            )
            .into_any_element()
    }

    fn render_panel_drop_overlays(
        &self,
        _group_name: SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !cx.has_active_drag() {
            return div().into_any_element();
        }
        let Some(kind) = self.drag_hover_kind else {
            return div().into_any_element();
        };

        let label = match (kind, self.will_split_placement) {
            (DragHoverKind::Panel, Some(Placement::Left)) => "Split Left",
            (DragHoverKind::Panel, Some(Placement::Right)) => "Split Right",
            (DragHoverKind::Panel, Some(Placement::Top)) => "Split Top",
            (DragHoverKind::Panel, Some(Placement::Bottom)) => "Split Bottom",
            (DragHoverKind::Panel, None) => "Dock as Tab",
            (DragHoverKind::Group, Some(Placement::Left)) => "Split Group Left",
            (DragHoverKind::Group, Some(Placement::Right)) => "Split Group Right",
            (DragHoverKind::Group, Some(Placement::Top)) => "Split Group Top",
            (DragHoverKind::Group, Some(Placement::Bottom)) => "Split Group Bottom",
            (DragHoverKind::Group, None) => "Merge Panel Group",
        };

        let snap_box = div()
            .absolute()
            .map(|this| match self.will_split_placement {
                Some(placement) => {
                    let size = relative(0.5);
                    match placement {
                        Placement::Left => this.left_0().top_0().bottom_0().w(size),
                        Placement::Right => this.right_0().top_0().bottom_0().w(size),
                        Placement::Top => this.top_0().left_0().right_0().h(size),
                        Placement::Bottom => this.bottom_0().left_0().right_0().h(size),
                    }
                }
                None => this.top_0().left_0().size_full(),
            })
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().primary.opacity(0.18))
            .border_2()
            .border_color(cx.theme().drag_border)
            .rounded(cx.theme().panel_radius)
            .child(
                div()
                    .px_2p5()
                    .py_1()
                    .rounded(cx.theme().radius_sm())
                    .bg(cx.theme().primary)
                    .text_color(cx.theme().primary_foreground)
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(label),
            );

        div()
            .top_0()
            .right_0()
            .bottom_0()
            .left_0()
            .absolute()
            .child(snap_box)
            .into_any_element()
    }

    fn update_split_placement(
        &mut self,
        bounds: gpui::Bounds<Pixels>,
        position: gpui::Point<Pixels>,
        kind: DragHoverKind,
        cx: &mut Context<Self>,
    ) {
        let next_placement = if position.x < bounds.left() + bounds.size.width * 0.35 {
            Some(Placement::Left)
        } else if position.x > bounds.left() + bounds.size.width * 0.65 {
            Some(Placement::Right)
        } else if position.y < bounds.top() + bounds.size.height * 0.35 {
            Some(Placement::Top)
        } else if position.y > bounds.top() + bounds.size.height * 0.65 {
            Some(Placement::Bottom)
        } else {
            None
        };
        if self.drag_hover_kind != Some(kind) || self.will_split_placement != next_placement {
            self.drag_hover_kind = Some(kind);
            self.will_split_placement = next_placement;
            cx.notify();
        }
    }

    /// Calculate the split direction based on the current mouse position
    fn on_panel_drag_move(
        &mut self,
        drag: &DragMoveEvent<DragPanel>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = drag.bounds.contains(&drag.event.position);
        let self_single = drag.drag(cx).tab_panel == cx.entity() && self.panels.len() <= 1;
        if !inside || self_single {
            if self.drag_hover_kind.take().is_some() || self.will_split_placement.take().is_some() {
                cx.notify();
            }
            return;
        }
        self.update_split_placement(drag.bounds, drag.event.position, DragHoverKind::Panel, cx);
    }

    fn on_group_drag_move(
        &mut self,
        drag: &DragMoveEvent<DragTabGroup>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = drag.bounds.contains(&drag.event.position);
        let is_self = drag.drag(cx).tab_panel == cx.entity();
        if !inside || is_self {
            if self.drag_hover_kind.take().is_some() || self.will_split_placement.take().is_some() {
                cx.notify();
            }
            return;
        }
        self.update_split_placement(drag.bounds, drag.event.position, DragHoverKind::Group, cx);
    }

    /// Handle the drop event when dragging a panel
    ///
    /// - `active` - When true, the panel will be active after the drop
    fn on_drop(
        &mut self,
        drag: &DragPanel,
        ix: Option<usize>,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = drag.panel.clone();
        let is_same_tab = drag.tab_panel == cx.entity();

        // If target is same tab, avoid redundant detach/insert on self-drop or single-panel drops.
        if is_same_tab && self.will_split_placement.is_none() {
            let current_ix = self
                .panels
                .iter()
                .position(|p| p.view().entity_id() == panel.view().entity_id());
            if ix.is_none() || ix == current_ix {
                self.drag_hover_kind = None;
                return;
            }
        }
        if is_same_tab && ix.is_none() && self.panels.len() == 1 {
            self.will_split_placement = None;
            self.drag_hover_kind = None;
            return;
        }

        // Here is looks like remove_panel on a same item, but it difference.
        //
        // We must to split it to remove_panel, unless it will be crash by error:
        // Cannot update ui::dock::tab_panel::TabPanel while it is already being updated
        if is_same_tab {
            self.detach_panel(panel.clone(), window, cx);
        } else {
            drag.tab_panel.update(cx, |view, cx| {
                view.detach_panel(panel.clone(), window, cx);
                view.remove_self_if_empty(window, cx);
            });
        }

        // Insert into new tabs
        if let Some(placement) = self.will_split_placement {
            self.split_panel(panel, placement, None, window, cx);
        } else {
            if let Some(ix) = ix {
                self.insert_panel_at(panel, ix, window, cx)
            } else {
                self.add_panel_with_active(panel, active, window, cx)
            }
        }

        self.will_split_placement = None;
        self.drag_hover_kind = None;
        self.remove_self_if_empty(window, cx);
        self.mark_focused(window, cx);
        cx.emit(PanelEvent::LayoutChanged);
    }

    fn on_drop_group(
        &mut self,
        drag: &DragTabGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if drag.tab_panel == cx.entity() {
            return;
        }

        let (panels, src_active_ix) = drag.tab_panel.update(cx, |view, cx| {
            let prev_active = view.active_ix;
            let panels = std::mem::take(&mut view.panels);
            for panel in panels.iter() {
                panel.on_removed(window, cx);
            }
            view.active_ix = 0;
            view.remove_self_if_empty(window, cx);
            (panels, prev_active)
        });

        if panels.is_empty() {
            return;
        }

        if let Some(placement) = self.will_split_placement {
            let dock_area = self.dock_area.clone();
            let new_tab_panel = cx.new(|cx| Self::new(None, dock_area, window, cx));
            new_tab_panel.update(cx, |view, cx| {
                for (ix, panel) in panels.into_iter().enumerate() {
                    view.add_panel_with_active(panel, ix == src_active_ix, window, cx);
                }
            });
            self.split_tab_panel(new_tab_panel, placement, None, window, cx);
        } else {
            for (ix, panel) in panels.into_iter().enumerate() {
                self.add_panel_with_active(panel, ix == src_active_ix, window, cx);
            }
        }

        self.will_split_placement = None;
        self.drag_hover_kind = None;
        self.mark_focused(window, cx);
        cx.emit(PanelEvent::LayoutChanged);
    }

    /// Add panel with split placement
    fn split_panel(
        &self,
        panel: Arc<dyn PanelView>,
        placement: Placement,
        size: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock_area = self.dock_area.clone();
        let new_tab_panel = cx.new(|cx| Self::new(None, dock_area, window, cx));
        new_tab_panel.update(cx, |view, cx| {
            view.add_panel(panel, window, cx);
        });
        self.split_tab_panel(new_tab_panel, placement, size, window, cx);
    }

    fn split_tab_panel(
        &self,
        new_tab_panel: Entity<TabPanel>,
        placement: Placement,
        size: Option<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock_area = self.dock_area.clone();
        let stack_panel = match self.stack_panel.as_ref().and_then(|panel| panel.upgrade()) {
            Some(panel) => panel,
            None => return,
        };

        let parent_axis = stack_panel.read(cx).axis;

        let ix = stack_panel
            .read(cx)
            .index_of_panel(Arc::new(cx.entity().clone()))
            .unwrap_or_default();

        if parent_axis.is_vertical() && placement.is_vertical() {
            stack_panel.update(cx, |view, cx| {
                view.insert_panel_at(
                    Arc::new(new_tab_panel),
                    ix,
                    placement,
                    size,
                    dock_area.clone(),
                    window,
                    cx,
                );
            });
        } else if parent_axis.is_horizontal() && placement.is_horizontal() {
            stack_panel.update(cx, |view, cx| {
                view.insert_panel_at(
                    Arc::new(new_tab_panel),
                    ix,
                    placement,
                    size,
                    dock_area.clone(),
                    window,
                    cx,
                );
            });
        } else {
            // 1. Create new StackPanel with new axis
            // 2. Move cx.entity() from parent StackPanel to the new StackPanel
            // 3. Add the new TabPanel to the new StackPanel at the correct index
            // 4. Add new StackPanel to the parent StackPanel at the correct index
            let tab_panel = cx.entity().clone();

            // Try to use the old stack panel, not just create a new one, to avoid too many nested stack panels
            let new_stack_panel = if stack_panel.read(cx).panels_len() <= 1 {
                stack_panel.update(cx, |view, cx| {
                    view.remove_all_panels(window, cx);
                    view.set_axis(placement.axis(), window, cx);
                });
                stack_panel.clone()
            } else {
                cx.new(|cx| {
                    let mut panel = StackPanel::new(placement.axis(), window, cx);
                    panel.parent = Some(stack_panel.downgrade());
                    panel
                })
            };

            new_stack_panel.update(cx, |view, cx| match placement {
                Placement::Left | Placement::Top => {
                    view.add_panel(Arc::new(new_tab_panel), size, dock_area.clone(), window, cx);
                    view.add_panel(
                        Arc::new(tab_panel.clone()),
                        None,
                        dock_area.clone(),
                        window,
                        cx,
                    );
                }
                Placement::Right | Placement::Bottom => {
                    view.add_panel(
                        Arc::new(tab_panel.clone()),
                        None,
                        dock_area.clone(),
                        window,
                        cx,
                    );
                    view.add_panel(Arc::new(new_tab_panel), size, dock_area.clone(), window, cx);
                }
            });

            if stack_panel != new_stack_panel {
                stack_panel.update(cx, |view, cx| {
                    view.replace_panel(
                        Arc::new(tab_panel.clone()),
                        new_stack_panel.clone(),
                        window,
                        cx,
                    );
                });
            }

            cx.spawn_in(window, async move |_, cx| {
                cx.update(|window, cx| {
                    tab_panel.update(cx, |view, cx| view.remove_self_if_empty(window, cx))
                })
            })
            .detach()
        }

        cx.emit(PanelEvent::LayoutChanged);
    }

    pub(crate) fn focus_active_panel(&self, window: &mut Window, cx: &App) {
        if let Some(active_panel) = self.active_panel(cx) {
            active_panel.focus_handle(cx).focus(window);
        }
    }

    fn on_action_toggle_zoom(
        &mut self,
        _: &ToggleZoom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.zoomable(cx).is_none() {
            return;
        }

        if !self.zoomed {
            cx.emit(PanelEvent::ZoomIn)
        } else {
            cx.emit(PanelEvent::ZoomOut)
        }
        self.set_zoomed(!self.zoomed, window, cx);
    }

    fn on_action_close_panel(
        &mut self,
        _: &ClosePanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.closable(cx) {
            return;
        }
        if let Some(panel) = self.active_panel(cx) {
            self.remove_panel(panel, window, cx);
        }

        // Remove self from the parent DockArea.
        // This is ensure to remove from Tiles
        if self.panels.is_empty() && self.in_tiles {
            let tab_panel = Arc::new(cx.entity());
            window.defer(cx, {
                let dock_area = self.dock_area.clone();
                move |window, cx| {
                    _ = dock_area.update(cx, |this, cx| {
                        this.remove_panel_from_all_docks(tab_panel, window, cx);
                    });
                }
            });
        }
    }

    // Bind actions to the tab panel, only when the tab panel is not collapsed.
    fn bind_actions(&self, cx: &mut Context<Self>) -> Div {
        v_flex().when(!self.collapsed, |this| {
            this.on_action(cx.listener(Self::on_action_toggle_zoom))
                .on_action(cx.listener(Self::on_action_close_panel))
        })
    }
}

impl Focusable for TabPanel {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        if let Some(active_panel) = self.active_panel(cx) {
            active_panel.focus_handle(cx)
        } else {
            self.focus_handle.clone()
        }
    }
}
impl EventEmitter<DismissEvent> for TabPanel {}
impl EventEmitter<PanelEvent> for TabPanel {}
impl Render for TabPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let focus_handle = self.focus_handle(cx);
        let active_panel = self.active_panel(cx);
        let state = TabState {
            closable: self.closable(cx),
            draggable: self.draggable(cx),
            droppable: self.droppable(cx),
            zoomable: self.zoomable(cx),
            active_panel,
        };

        let grip = !self.collapsed && state.active_panel.is_some()
            && cx.theme().panel_grip_inset() > px(0.);
        let panel_gap = cx.theme().panel_gap;
        let panel_radius = cx.theme().panel_radius;
        let border_col = cx.theme().border;
        let is_focused = self.is_panel_focused(window, cx);
        let contains_kb_focus = self.focus_handle(cx).contains_focused(window, cx);
        let drop_group: SharedString =
            format!("tp-drop-{}", cx.entity().entity_id().as_u64()).into();

        self.bind_actions(cx)
            .id("tab-panel")
            .group(drop_group.clone())
            .track_focus(&focus_handle)
            .relative()
            .tab_group()
            .size_full()
            .overflow_hidden()
            .rounded(panel_radius)
            .when(state.droppable && !self.collapsed, |this| {
                this.on_drag_move(cx.listener(Self::on_panel_drag_move))
                    .on_drag_move(cx.listener(Self::on_group_drag_move))
                    .on_drop(cx.listener(|this, drag: &DragPanel, window, cx| {
                        this.on_drop(drag, None, true, window, cx)
                    }))
                    .on_drop(cx.listener(|this, drag: &DragTabGroup, window, cx| {
                        this.on_drop_group(drag, window, cx)
                    }))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.mark_focused(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _, window, cx| {
                    view.mark_focused(window, cx);
                }),
            )
            .when(self.panels.is_empty(), |this| {
                this.bg(cx.theme().background)
            })
            .on_action(cx.listener(|this, _: &crate::root::Tab, window, cx| {
                this.trap_tab_focus(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::root::TabPrev, window, cx| {
                this.trap_tab_focus(true, window, cx);
            }))
            .child({
                let tp_bounds_view = cx.entity().clone();
                let panel_collapsed = self.collapsed;
                gpui::canvas(
                    move |bounds, _, cx| {
                        tp_bounds_view.update(cx, |tp, _| tp.last_bounds = Some(bounds));
                        if (is_focused || contains_kb_focus) && !panel_collapsed {
                            let mut region = cx
                                .try_global::<super::FocusedPanelRegion>()
                                .copied()
                                .unwrap_or_default();
                            if contains_kb_focus || !region.focused_via_keyboard {
                                region.focused_panel_bounds = Some(bounds);
                                region.focused_panel_radius = panel_radius;
                                if contains_kb_focus {
                                    region.focused_via_keyboard = true;
                                }
                                cx.set_global(region);
                            }
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
            })
            .when(!grip, |root| root.child(self.render_title_bar(&state, window, cx)))
            .when(grip, |root| {
                root.when(self.inner_padding(cx), |r| r.pl(cx.theme().panel_grip_inset()))
                    .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                            view.open_panel_menu(window, cx);
                            cx.stop_propagation();
                        }
                    }))
            })
            .child(self.render_active_panel(&state, window, cx))
            .when(grip, |root| root.child(self.render_panel_grip(&state, cx)))
            .when_some(self.panel_menu.clone(), |root, menu| {
                let origin = self.last_bounds.map(|b| b.origin).unwrap_or_default();
                root.child(gpui::deferred(gpui::anchored()
                    .position(origin + gpui::point(px(18.), px(4.)))
                    .snap_to_window_with_margin(px(6.))
                    .child(div().occlude().child(menu))).with_priority(2))
            })
            .when(state.droppable && !self.collapsed, |this| {
                this.child(self.render_panel_drop_overlays(drop_group, cx))
            })
            .when(panel_gap > px(0.) || panel_radius > px(0.), |this| {
                this.child(
                    div()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .left_0()
                        .absolute()
                        .rounded(panel_radius)
                        .border_1()
                        .border_color(border_col),
                )
            })
    }
}

#[inline]
pub(crate) fn should_use_single_tab_smart_handle(collapsed: bool, header_mode: &str) -> bool {
    !collapsed && header_mode != "always"
}

#[cfg(test)]
mod tests {
    use super::should_use_single_tab_smart_handle;

    #[test]
    fn single_tab_smart_handle_applies_regardless_of_panel_style() {
        assert!(should_use_single_tab_smart_handle(false, "slim"));
        assert!(should_use_single_tab_smart_handle(false, "compact"));
        assert!(!should_use_single_tab_smart_handle(false, "always"));
        assert!(!should_use_single_tab_smart_handle(true, "slim"));
    }
}
