mod dock;
mod invalid_panel;
mod panel;
mod stack_panel;
mod state;
mod tab_panel;
mod tiles;

use anyhow::Result;
use gpui::{
    AnyElement, AnyView, App, AppContext, Axis, Bounds, Context, Corners, Edges, Entity, EntityId,
    EventEmitter, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Render, SharedString, Styled, Subscription, WeakEntity, Window, actions, canvas, div,
    prelude::FluentBuilder, px,
};
use std::sync::Arc;

pub use dock::*;
pub use panel::*;
pub use stack_panel::*;
pub use state::*;
pub use tab_panel::*;
pub use tiles::*;

pub(crate) fn init(cx: &mut App) {
    PanelRegistry::init(cx);
}

actions!(dock, [ToggleZoom, ClosePanel]);

pub enum DockEvent {
    /// The layout of the dock has changed, subscribers this to save the layout.
    ///
    /// This event is emitted when every time the layout of the dock has changed,
    /// So it emits may be too frequently, you may want to debounce the event.
    LayoutChanged,

    /// The drag item drop event.
    DragDrop(AnyDrag),

    /// Request to minimize the active panel with `panel_name` to the workspace Tab Shelf.
    MinimizePanel(SharedString),
}

/// Global tracking the screen bounds of the DockArea, active focused TabPanel, and any modal overlay
/// so `Scrollbar`s automatically stay visible ONLY on the currently active/focused panel.
#[derive(Clone, Copy, Debug, Default)]
pub struct FocusedPanelRegion {
    pub dock_area_bounds: Option<Bounds<Pixels>>,
    pub focused_panel_bounds: Option<Bounds<Pixels>>,
    pub focused_panel_radius: Pixels,
    pub focused_via_keyboard: bool,
    pub overlay_bounds: Option<Bounds<Pixels>>,
}

impl gpui::Global for FocusedPanelRegion {}

/// The main area of the dock.
pub struct DockArea {
    id: SharedString,
    /// The version is used to special the default layout, this is like the `panel_version` in [`Panel`](Panel).
    version: Option<usize>,
    pub(crate) bounds: Bounds<Pixels>,

    /// The center view of the dockarea.
    items: DockItem,

    /// The entity_id of the [`TabPanel`](TabPanel) where each toggle button should be displayed,
    toggle_button_panels: Edges<Option<EntityId>>,

    /// Whether to show the toggle button.
    toggle_button_visible: bool,
    /// The left dock of the dock_area.
    left_dock: Option<Entity<Dock>>,
    /// The bottom dock of the dock_area.
    bottom_dock: Option<Entity<Dock>>,
    /// The right dock of the dock_area.
    right_dock: Option<Entity<Dock>>,
    /// The top zoom view of the dock_area, if any.
    zoom_view: Option<AnyView>,

    /// Lock panels layout, but allow to resize.
    locked: bool,

    /// Currently focused `TabPanel` entity in this `DockArea` (for panel/tab focus highlight).
    focused_tab_panel: Option<EntityId>,

    /// The panel style, default is [`PanelStyle::Default`](PanelStyle::Default).
    pub(crate) panel_style: PanelStyle,

    _subscriptions: Vec<Subscription>,
}

/// DockItem is a tree structure that represents the layout of the dock.
#[derive(Clone)]
pub enum DockItem {
    /// Split layout
    Split {
        axis: Axis,
        /// Self size, only used for build split panels
        size: Option<Pixels>,
        items: Vec<DockItem>,
        /// Items sizes
        sizes: Vec<Option<Pixels>>,
        view: Entity<StackPanel>,
    },
    /// Tab layout
    Tabs {
        /// Self size, only used for build split panels
        size: Option<Pixels>,
        items: Vec<Arc<dyn PanelView>>,
        active_ix: usize,
        view: Entity<TabPanel>,
    },
    /// Panel layout
    Panel {
        /// Self size, only used for build split panels
        size: Option<Pixels>,
        view: Arc<dyn PanelView>,
    },
    /// Tiles layout
    Tiles {
        /// Self size, only used for build split panels
        size: Option<Pixels>,
        items: Vec<TileItem>,
        view: Entity<Tiles>,
    },
}

impl std::fmt::Debug for DockItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DockItem::Split {
                axis, items, sizes, ..
            } => f
                .debug_struct("Split")
                .field("axis", axis)
                .field("items", &items.len())
                .field("sizes", sizes)
                .finish(),
            DockItem::Tabs {
                items, active_ix, ..
            } => f
                .debug_struct("Tabs")
                .field("items", &items.len())
                .field("active_ix", active_ix)
                .finish(),
            DockItem::Panel { .. } => f.debug_struct("Panel").finish(),
            DockItem::Tiles { .. } => f.debug_struct("Tiles").finish(),
        }
    }
}

impl DockItem {
    /// Get the size of the DockItem.
    fn get_size(&self) -> Option<Pixels> {
        match self {
            Self::Split { size, .. } => *size,
            Self::Tabs { size, .. } => *size,
            Self::Panel { size, .. } => *size,
            Self::Tiles { size, .. } => *size,
        }
    }

    /// Set size for the DockItem.
    pub fn size(mut self, new_size: impl Into<Pixels>) -> Self {
        let new_size: Option<Pixels> = Some(new_size.into());
        match self {
            Self::Split { ref mut size, .. } => *size = new_size,
            Self::Tabs { ref mut size, .. } => *size = new_size,
            Self::Tiles { ref mut size, .. } => *size = new_size,
            Self::Panel { ref mut size, .. } => *size = new_size,
        }
        self
    }

    /// Set active index for the DockItem, only valid for [`DockItem::Tabs`].
    pub fn active_index(mut self, new_active_ix: usize) -> Self {
        debug_assert!(
            matches!(self, Self::Tabs { .. }),
            "active_ix can only be set for DockItem::Tabs"
        );

        if let Self::Tabs {
            ref mut active_ix, ..
        } = self
        {
            *active_ix = new_active_ix;
        }
        self
    }

    /// Create DockItem::Split with given split layout.
    pub fn split(
        axis: Axis,
        items: Vec<DockItem>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let sizes = items.iter().map(|item| item.get_size()).collect();
        Self::split_with_sizes(axis, items, sizes, dock_area, window, cx)
    }

    /// Create DockItem with vertical split layout.
    pub fn v_split(
        items: Vec<DockItem>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self::split(Axis::Vertical, items, dock_area, window, cx)
    }

    /// Create DockItem with horizontal split layout.
    pub fn h_split(
        items: Vec<DockItem>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self::split(Axis::Horizontal, items, dock_area, window, cx)
    }

    /// Create DockItem with split layout, each item of panel have specified size.
    ///
    /// Please note that the `items` and `sizes` must have the same length.
    /// Set `None` in `sizes` to make the index of panel have auto size.
    pub fn split_with_sizes(
        axis: Axis,
        items: Vec<DockItem>,
        sizes: Vec<Option<Pixels>>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let mut items = items;
        let stack_panel = cx.new(|cx| {
            let mut stack_panel = StackPanel::new(axis, window, cx);
            for (i, item) in items.iter_mut().enumerate() {
                let view = item.view();
                let size = sizes.get(i).copied().flatten();
                stack_panel.add_panel(view.clone(), size, dock_area.clone(), window, cx)
            }

            stack_panel
        });

        window.defer(cx, {
            let stack_panel = stack_panel.clone();
            let dock_area = dock_area.clone();
            move |window, cx| {
                _ = dock_area.update(cx, |this, cx| {
                    this.subscribe_panel(&stack_panel, window, cx);
                });
            }
        });

        Self::Split {
            axis,
            size: None,
            items,
            sizes,
            view: stack_panel,
        }
    }

    /// Create DockItem with panel layout
    pub fn panel(panel: Arc<dyn PanelView>) -> Self {
        Self::Panel {
            size: None,
            view: panel,
        }
    }

    /// Create DockItem with tiles layout
    ///
    /// This items and metas should have the same length.
    pub fn tiles(
        items: Vec<DockItem>,
        metas: Vec<impl Into<TileMeta> + Copy>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        assert!(items.len() == metas.len());

        let tile_panel = cx.new(|cx| {
            let mut tiles = Tiles::new(window, cx);
            for (ix, item) in items.clone().into_iter().enumerate() {
                match item {
                    DockItem::Tabs { view, .. } => {
                        let meta: TileMeta = metas[ix].into();
                        let tile_item =
                            TileItem::new(Arc::new(view), meta.bounds).z_index(meta.z_index);
                        tiles.add_item(tile_item, dock_area, window, cx);
                    }
                    DockItem::Panel { view, .. } => {
                        let meta: TileMeta = metas[ix].into();
                        let tile_item =
                            TileItem::new(view.clone(), meta.bounds).z_index(meta.z_index);
                        tiles.add_item(tile_item, dock_area, window, cx);
                    }
                    _ => {
                        // Ignore non-tabs items
                    }
                }
            }
            tiles
        });

        window.defer(cx, {
            let tile_panel = tile_panel.clone();
            let dock_area = dock_area.clone();
            move |window, cx| {
                _ = dock_area.update(cx, |this, cx| {
                    this.subscribe_panel(&tile_panel, window, cx);
                    this.subscribe_tiles_item_drop(&tile_panel, window, cx);
                });
            }
        });

        Self::Tiles {
            size: None,
            items: tile_panel.read(cx).panels.clone(),
            view: tile_panel,
        }
    }

    /// Create DockItem with tabs layout, items are displayed as tabs.
    ///
    /// The `active_ix` is the index of the active tab, if `None` the first tab is active.
    pub fn tabs(
        items: Vec<Arc<dyn PanelView>>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let mut new_items: Vec<Arc<dyn PanelView>> = vec![];
        for item in items.into_iter() {
            new_items.push(item)
        }
        Self::new_tabs(new_items, None, dock_area, window, cx)
    }

    pub fn tab<P: Panel>(
        item: Entity<P>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self::new_tabs(vec![Arc::new(item.clone())], None, dock_area, window, cx)
    }

    fn new_tabs(
        items: Vec<Arc<dyn PanelView>>,
        active_ix: Option<usize>,
        dock_area: &WeakEntity<DockArea>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let active_ix = active_ix.unwrap_or(0);
        let tab_panel = cx.new(|cx| {
            let mut tab_panel = TabPanel::new(None, dock_area.clone(), window, cx);
            for item in items.iter() {
                tab_panel.add_panel(item.clone(), window, cx)
            }
            tab_panel.active_ix = active_ix;
            tab_panel
        });

        Self::Tabs {
            size: None,
            items,
            active_ix,
            view: tab_panel,
        }
    }

    /// Returns the views of the dock item.
    pub fn view(&self) -> Arc<dyn PanelView> {
        match self {
            Self::Split { view, .. } => Arc::new(view.clone()),
            Self::Tabs { view, .. } => Arc::new(view.clone()),
            Self::Tiles { view, .. } => Arc::new(view.clone()),
            Self::Panel { view, .. } => view.clone(),
        }
    }

    /// Find existing panel in the dock item.
    pub fn find_panel(&self, panel: Arc<dyn PanelView>) -> Option<Arc<dyn PanelView>> {
        match self {
            Self::Split { items, .. } => {
                items.iter().find_map(|item| item.find_panel(panel.clone()))
            }
            Self::Tabs { items, .. } => items.iter().find(|item| *item == &panel).cloned(),
            Self::Panel { view, .. } => Some(view.clone()),
            Self::Tiles { items, .. } => items
                .iter()
                .find(|item| item.panel == panel.clone())
                .map(|item| item.panel.clone()),
        }
    }

    /// Add a panel to the dock item.
    pub fn add_panel(
        &mut self,
        panel: Arc<dyn PanelView>,
        dock_area: &WeakEntity<DockArea>,
        bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        match self {
            Self::Tabs { view, items, .. } => {
                let target_name = panel.panel_name(cx);
                let already_present = view.read(cx).panels.iter().any(|p| {
                    p.view().entity_id() == panel.view().entity_id()
                        || (!target_name.is_empty() && p.panel_name(cx) == target_name)
                });
                if !already_present {
                    items.push(panel.clone());
                }
                view.update(cx, |tab_panel, cx| {
                    tab_panel.add_panel(panel, window, cx);
                });
            }
            Self::Split { view, items, .. } => {
                let mut live_tabs = Vec::new();
                DockArea::collect_stack_tab_panels(view, cx, &mut live_tabs);
                let adding_explorer = panel.panel_name(cx) == "KoshExplorerPanel"
                    || panel.panel_name(cx) == "DBSutraExplorerPanel";
                let preferred_tp = if adding_explorer {
                    live_tabs
                        .iter()
                        .find(|tp| {
                            tp.read(cx).panels.iter().any(|p| {
                                matches!(
                                    p.panel_name(cx),
                                    "KoshExplorerPanel" | "DBSutraExplorerPanel"
                                )
                            })
                        })
                        .or_else(|| live_tabs.first())
                } else {
                    live_tabs
                        .iter()
                        .find(|tp| {
                            let panels = &tp.read(cx).panels;
                            !panels.is_empty()
                                && !panels.iter().all(|p| {
                                    matches!(
                                        p.panel_name(cx),
                                        "KoshExplorerPanel" | "DBSutraExplorerPanel"
                                    )
                                })
                        })
                        .or_else(|| live_tabs.first())
                };
                if let Some(tp) = preferred_tp {
                    tp.update(cx, |tab_panel, cx| {
                        tab_panel.add_panel(panel.clone(), window, cx);
                    });
                    return;
                }
                // Unable to find tabs, create new tabs
                let new_item = Self::tabs(vec![panel.clone()], dock_area, window, cx);
                items.push(new_item.clone());
                view.update(cx, |stack_panel, cx| {
                    stack_panel.add_panel(new_item.view(), None, dock_area.clone(), window, cx);
                });
            }
            Self::Tiles { view, items, .. } => {
                let tile_item = TileItem::new(
                    Arc::new(cx.new(|cx| {
                        let mut tab_panel = TabPanel::new(None, dock_area.clone(), window, cx);
                        tab_panel.add_panel(panel.clone(), window, cx);
                        tab_panel
                    })),
                    bounds.unwrap_or_else(|| TileMeta::default().bounds),
                );

                items.push(tile_item.clone());
                view.update(cx, |tiles, cx| {
                    tiles.add_item(tile_item, dock_area, window, cx);
                });
            }
            Self::Panel { .. } => {}
        }
    }

    /// Remove a panel from the dock item.
    pub fn remove_panel(&self, panel: Arc<dyn PanelView>, window: &mut Window, cx: &mut App) {
        match self {
            DockItem::Tabs { view, .. } => {
                view.update(cx, |tab_panel, cx| {
                    tab_panel.remove_panel(panel, window, cx);
                });
            }
            DockItem::Split { items, view, .. } => {
                // For each child item, set collapsed state
                for item in items {
                    item.remove_panel(panel.clone(), window, cx);
                }
                view.update(cx, |split, cx| {
                    split.remove_panel(panel, window, cx);
                });
            }
            DockItem::Tiles { view, .. } => {
                view.update(cx, |tiles, cx| {
                    tiles.remove(panel, window, cx);
                });
            }
            DockItem::Panel { .. } => {}
        }
    }

    pub fn set_collapsed(&self, collapsed: bool, window: &mut Window, cx: &mut App) {
        match self {
            DockItem::Tabs { view, .. } => {
                view.update(cx, |tab_panel, cx| {
                    tab_panel.set_collapsed(collapsed, window, cx);
                });
            }
            DockItem::Split { items, .. } => {
                // For each child item, set collapsed state
                for item in items {
                    item.set_collapsed(collapsed, window, cx);
                }
            }
            DockItem::Tiles { .. } => {}
            DockItem::Panel { view, .. } => view.set_active(!collapsed, window, cx),
        }
    }

    /// Recursively traverses to activate the first panel matching `panel_name`.
    pub fn activate_panel_by_name(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        match self {
            DockItem::Tabs { view, .. } => {
                let target_ix = view
                    .read(cx)
                    .panels
                    .iter()
                    .position(|p| p.panel_name(cx) == name);
                if let Some(ix) = target_ix {
                    view.update(cx, |tp, cx| tp.set_active_ix(ix, window, cx));
                    true
                } else {
                    false
                }
            }
            DockItem::Split { items, .. } => items
                .iter()
                .any(|item| item.activate_panel_by_name(name, window, cx)),
            DockItem::Tiles { .. } | DockItem::Panel { .. } => false,
        }
    }

    /// Recursively traverses to find the left-most and top-most TabPanel.
    pub(crate) fn left_top_tab_panel(&self, cx: &App) -> Option<Entity<TabPanel>> {
        match self {
            DockItem::Tabs { view, .. } => Some(view.clone()),
            DockItem::Split { view, .. } => view.read(cx).left_top_tab_panel(true, cx),
            DockItem::Tiles { .. } => None,
            DockItem::Panel { .. } => None,
        }
    }

    /// Recursively traverses to find the right-most and top-most TabPanel.
    pub(crate) fn right_top_tab_panel(&self, cx: &App) -> Option<Entity<TabPanel>> {
        match self {
            DockItem::Tabs { view, .. } => Some(view.clone()),
            DockItem::Split { view, .. } => view.read(cx).right_top_tab_panel(true, cx),
            DockItem::Tiles { .. } => None,
            DockItem::Panel { .. } => None,
        }
    }
}

impl DockArea {
    pub fn new(
        id: impl Into<SharedString>,
        version: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let stack_panel = cx.new(|cx| StackPanel::new(Axis::Horizontal, window, cx));

        let dock_item = DockItem::Split {
            axis: Axis::Horizontal,
            size: None,
            items: vec![],
            sizes: vec![],
            view: stack_panel.clone(),
        };

        let mut this = Self {
            id: id.into(),
            version,
            bounds: Bounds::default(),
            items: dock_item,
            zoom_view: None,
            toggle_button_panels: Edges::default(),
            toggle_button_visible: true,
            left_dock: None,
            right_dock: None,
            bottom_dock: None,
            locked: false,
            focused_tab_panel: None,
            panel_style: PanelStyle::default(),
            _subscriptions: vec![],
        };

        this.subscribe_panel(&stack_panel, window, cx);

        this
    }

    /// Return the bounds of the dock area.
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }

    /// Track the currently focused `TabPanel` so Kosh can draw a customizable focus indicator.
    pub fn set_focused_tab_panel(&mut self, panel_id: Option<EntityId>, cx: &mut Context<Self>) {
        if self.focused_tab_panel != panel_id {
            self.focused_tab_panel = panel_id;
            cx.notify();
        }
    }

    /// Returns whether the given `TabPanel` entity is currently the focused panel.
    pub fn is_tab_panel_focused(&self, panel_id: EntityId) -> bool {
        self.focused_tab_panel == Some(panel_id)
    }

    /// Returns the entity ID of the focused `TabPanel`, if any.
    pub fn focused_tab_panel(&self) -> Option<EntityId> {
        self.focused_tab_panel
    }

    fn collect_stack_tab_panels(
        stack: &Entity<StackPanel>,
        cx: &App,
        out: &mut Vec<Entity<TabPanel>>,
    ) {
        for child in &stack.read(cx).panels {
            if let Ok(tp) = child.view().downcast::<TabPanel>() {
                out.push(tp);
            } else if let Ok(sub_stack) = child.view().downcast::<StackPanel>() {
                Self::collect_stack_tab_panels(&sub_stack, cx, out);
            }
        }
    }

    fn collect_tab_panels_from(item: &DockItem, cx: &App, out: &mut Vec<Entity<TabPanel>>) {
        match item {
            // Menu construction may be updating this exact tab group. Callers
            // must be able to skip it by identity before borrowing the view.
            DockItem::Tabs { view, .. } => out.push(view.clone()),
            // The constructor's items become stale after moving or closing a group.
            DockItem::Split { view, .. } => Self::collect_stack_tab_panels(view, cx, out),
            DockItem::Tiles { .. } | DockItem::Panel { .. } => {}
        }
    }

    /// Collect all active `TabPanel`s in layout order (Left Dock -> Center -> Right Dock -> Bottom Dock).
    pub fn all_tab_panels(&self, cx: &App) -> Vec<Entity<TabPanel>> {
        let mut out = Vec::new();
        if let Some(d) = &self.left_dock {
            let rd = d.read(cx);
            if rd.is_open() {
                Self::collect_tab_panels_from(&rd.panel, cx, &mut out);
            }
        }
        Self::collect_tab_panels_from(&self.items, cx, &mut out);
        if let Some(d) = &self.right_dock {
            let rd = d.read(cx);
            if rd.is_open() {
                Self::collect_tab_panels_from(&rd.panel, cx, &mut out);
            }
        }
        if let Some(d) = &self.bottom_dock {
            let rd = d.read(cx);
            if rd.is_open() {
                Self::collect_tab_panels_from(&rd.panel, cx, &mut out);
            }
        }
        out
    }

    fn all_tab_panels_including_closed(&self, cx: &App) -> Vec<Entity<TabPanel>> {
        let mut out = Vec::new();
        if let Some(d) = &self.left_dock {
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut out);
        }
        Self::collect_tab_panels_from(&self.items, cx, &mut out);
        if let Some(d) = &self.right_dock {
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut out);
        }
        if let Some(d) = &self.bottom_dock {
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut out);
        }
        out
    }

    /// Return `true` if any `TabPanel` other than `exclude_tp` holds at least one panel.
    pub fn has_other_panels(&self, exclude_tp: EntityId, cx: &App) -> bool {
        self.all_tab_panels_including_closed(cx)
            .into_iter()
            .filter(|tp| tp.entity_id() != exclude_tp)
            .any(|tp| !tp.read(cx).panels.is_empty())
    }

    pub fn same_tab_group(&self, first: &str, second: &str, cx: &App) -> bool {
        self.all_tab_panels(cx).into_iter().any(|group| {
            let panels = &group.read(cx).panels;
            panels.iter().any(|p| p.panel_name(cx) == first)
                && panels.iter().any(|p| p.panel_name(cx) == second)
        })
    }

    pub fn panel_count_at(&self, placement: DockPlacement, cx: &App) -> usize {
        let item = match placement {
            DockPlacement::Left => self.left_dock.as_ref().map(|d| &d.read(cx).panel),
            DockPlacement::Bottom => self.bottom_dock.as_ref().map(|d| &d.read(cx).panel),
            DockPlacement::Right => self.right_dock.as_ref().map(|d| &d.read(cx).panel),
            DockPlacement::Center => Some(&self.items),
        };
        let Some(item) = item else { return 0 };
        let mut groups = Vec::new();
        Self::collect_tab_panels_from(item, cx, &mut groups);
        groups.iter().map(|g| g.read(cx).panels.len()).sum()
    }

    /// Count total panels across all dock regions.
    pub fn total_panel_count(&self, cx: &App) -> usize {
        self.all_tab_panels_including_closed(cx)
            .into_iter()
            .map(|tp| tp.read(cx).panels.len())
            .sum()
    }

    /// Return the static `panel_name` of whichever panel currently holds keyboard focus,
    /// falling back to the last focused `TabPanel`'s active panel.
    pub fn active_panel_name(&self, window: &Window, cx: &App) -> Option<String> {
        let panels = self.visible_tab_panels(cx);
        let focused_tp = panels
            .iter()
            .find(|tp| tp.read(cx).focus_handle(cx).contains_focused(window, cx))
            .or_else(|| {
                self.focused_tab_panel
                    .and_then(|fid| panels.iter().find(|tp| tp.entity_id() == fid))
            })
            .or_else(|| panels.first());
        focused_tp
            .and_then(|tp| tp.read(cx).active_panel(cx))
            .map(|p| p.panel_name(cx).to_string())
    }

    /// Find which dock placement currently holds `panel_name`.
    pub fn find_panel_placement(&self, name: &str, cx: &App) -> Option<DockPlacement> {
        let mut checks: [(DockPlacement, Vec<Entity<TabPanel>>); 4] = [
            (DockPlacement::Center, Vec::new()),
            (DockPlacement::Left, Vec::new()),
            (DockPlacement::Right, Vec::new()),
            (DockPlacement::Bottom, Vec::new()),
        ];
        Self::collect_tab_panels_from(&self.items, cx, &mut checks[0].1);
        if let Some(d) = &self.left_dock {
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut checks[1].1);
        }
        if let Some(d) = &self.right_dock {
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut checks[2].1);
        }
        if let Some(d) = &self.bottom_dock {
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut checks[3].1);
        }
        for (placement, tps) in checks {
            if tps
                .into_iter()
                .any(|tp| tp.read(cx).panels.iter().any(|p| p.panel_name(cx) == name))
            {
                return Some(placement);
            }
        }
        None
    }

    /// Return `true` if `name` is currently docked inside an open (non-collapsed) dock region or center workspace.
    pub fn is_panel_open(&self, name: &str, cx: &App) -> bool {
        self.all_tab_panels(cx)
            .into_iter()
            .any(|tp| tp.read(cx).panels.iter().any(|p| p.panel_name(cx) == name))
    }

    /// Return `true` only if `name` is docked inside an open dock AND is currently the selected active tab of its `TabPanel`.
    pub fn is_panel_active_and_open(&self, name: &str, cx: &App) -> bool {
        self.visible_tab_panels(cx).into_iter().any(|tp| {
            tp.read(cx)
                .active_panel(cx)
                .is_some_and(|p| p.panel_name(cx) == name)
        })
    }

    /// Compare identities without reading sibling panel entities. A panel
    /// may ask this during its own render, while its entity is borrowed.
    pub fn is_panel_selected(&self, id: EntityId, cx: &App) -> bool {
        self.visible_tab_panels(cx).into_iter().any(|tab| {
            let tab = tab.read(cx);
            tab.panels.get(tab.active_ix).is_some_and(|panel| panel.panel_id(cx) == id)
        })
    }

    /// Remove the panel named `name` from whichever dock container owns it, returning its previous placement.
    pub fn remove_panel_by_name(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DockPlacement> {
        let placement = self.find_panel_placement(name, cx)?;
        for tp in self.all_tab_panels_including_closed(cx) {
            let panel = tp
                .read(cx)
                .panels
                .iter()
                .find(|p| p.panel_name(cx) == name)
                .cloned();
            if let Some(panel) = panel {
                tp.update(cx, |tp, cx| tp.remove_panel(panel, window, cx));
                if placement != DockPlacement::Center
                    && self.panel_count_at(placement, cx) == 0
                    && self.is_dock_open(placement, cx)
                {
                    self.toggle_dock(placement, window, cx);
                }
                self.update_toggle_button_tab_panels(window, cx);
                cx.emit(DockEvent::LayoutChanged);
                cx.notify();
                return Some(placement);
            }
        }
        None
    }

    /// Shift keyboard & visual focus to the next (or previous) docked `TabPanel`.
    pub fn focus_next_panel(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let panels = self.all_tab_panels(cx);
        if panels.is_empty() {
            return;
        }
        let cur_idx = self
            .focused_tab_panel
            .and_then(|fid| panels.iter().position(|p| p.entity_id() == fid));
        let next_idx = match cur_idx {
            Some(i) => {
                if reverse {
                    if i == 0 { panels.len() - 1 } else { i - 1 }
                } else {
                    (i + 1) % panels.len()
                }
            }
            None => 0,
        };
        let target = panels[next_idx].clone();
        self.focus_group(target.entity_id(), window, cx);
        target.read(cx).focus_active_panel(window, cx);
        cx.notify();
    }

    /// Move focus spatially to the nearest dock `TabPanel` in `dir` (`Left`, `Right`, `Top`, `Bottom`).
    /// Falls back to cycling next/prev panel if geometry has not settled or at an outer edge.
    pub fn focus_panel_in_direction(
        &mut self,
        dir: crate::Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::Placement;
        let panels = self.all_tab_panels(cx);
        if panels.is_empty() {
            return;
        }
        let cur_ix = self
            .focused_tab_panel
            .and_then(|fid| panels.iter().position(|p| p.entity_id() == fid));

        if let Some(ci) = cur_ix
            && let Some(cur_bounds) = panels[ci].read(cx).last_bounds
        {
            let cur_cx = f32::from(cur_bounds.center().x);
            let cur_cy = f32::from(cur_bounds.center().y);
            let mut best: Option<(f32, usize)> = None;

            for (ix, tp) in panels.iter().enumerate() {
                if ix == ci {
                    continue;
                }
                let Some(b) = tp.read(cx).last_bounds else {
                    continue;
                };
                if f32::from(b.size.width) < 4.0 || f32::from(b.size.height) < 4.0 {
                    continue;
                }
                let cx_cand = f32::from(b.center().x);
                let cy_cand = f32::from(b.center().y);
                let dx = cx_cand - cur_cx;
                let dy = cy_cand - cur_cy;
                let (in_dir, primary, secondary) = match dir {
                    Placement::Left => (dx < -12.0, -dx, dy.abs()),
                    Placement::Right => (dx > 12.0, dx, dy.abs()),
                    Placement::Top => (dy < -12.0, -dy, dx.abs()),
                    Placement::Bottom => (dy > 12.0, dy, dx.abs()),
                };
                if in_dir {
                    let score = primary + secondary * 1.35;
                    if best.is_none_or(|(bscore, _)| score < bscore) {
                        best = Some((score, ix));
                    }
                }
            }

            if let Some((_, target_ix)) = best {
                let target = panels[target_ix].clone();
                self.focus_group(target.entity_id(), window, cx);
                target.read(cx).focus_active_panel(window, cx);
                cx.notify();
                return;
            }
        }

        let reverse = matches!(dir, Placement::Left | Placement::Top);
        self.focus_next_panel(reverse, window, cx);
    }

    /// Return all open tabs across every `TabPanel` as `(panel_entity_id, panel_group_ix, tab_ix, panel_name)`.
    /// Uses static `panel_name` identifiers only so it cannot trigger re-entrant entity borrows during `render`.
    pub fn all_panel_tab_ids(&self, cx: &App) -> Vec<(EntityId, usize, usize, String)> {
        let mut out = Vec::new();
        for (group_ix, tp) in self.all_tab_panels(cx).into_iter().enumerate() {
            let pid = tp.entity_id();
            for (tab_ix, pname) in tp.read(cx).tab_panel_names(cx).into_iter().enumerate() {
                out.push((pid, group_ix, tab_ix, pname));
            }
        }
        out
    }

    /// Return all dock panel tabs annotated with their dock region, group/tab index, static panel name,
    /// and whether the tab is currently active inside its group.
    pub fn all_panel_tab_locations(
        &self,
        cx: &App,
    ) -> Vec<(EntityId, &'static str, usize, usize, String, bool)> {
        let mut out = Vec::new();
        let mut regions: Vec<(&'static str, Vec<Entity<TabPanel>>)> = Vec::new();

        if let Some(d) = &self.left_dock {
            let mut v = Vec::new();
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut v);
            regions.push(("Left Dock", v));
        }
        {
            let mut v = Vec::new();
            Self::collect_tab_panels_from(&self.items, cx, &mut v);
            regions.push(("Center", v));
        }
        if let Some(d) = &self.right_dock {
            let mut v = Vec::new();
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut v);
            regions.push(("Right Dock", v));
        }
        if let Some(d) = &self.bottom_dock {
            let mut v = Vec::new();
            Self::collect_tab_panels_from(&d.read(cx).panel, cx, &mut v);
            regions.push(("Bottom Dock", v));
        }

        let mut group_ix = 0usize;
        for (dock_label, groups) in regions {
            for tp in groups {
                let pid = tp.entity_id();
                let r = tp.read(cx);
                let active_ix = r.active_ix;
                for (tab_ix, pname) in r.tab_panel_names(cx).into_iter().enumerate() {
                    out.push((
                        pid,
                        dock_label,
                        group_ix,
                        tab_ix,
                        pname,
                        tab_ix == active_ix,
                    ));
                }
                group_ix += 1;
            }
        }
        out
    }

    /// Return all open tabs across every `TabPanel` as `(panel_entity_id, panel_group_ix, tab_ix, panel_name, tab_label)`.
    pub fn all_panel_tabs(&self, cx: &App) -> Vec<(EntityId, usize, usize, String, String)> {
        let mut out = Vec::new();
        for (group_ix, tp) in self.all_tab_panels(cx).into_iter().enumerate() {
            let pid = tp.entity_id();
            for (tab_ix, (pname, label)) in tp.read(cx).tab_entries(cx).into_iter().enumerate() {
                out.push((pid, group_ix, tab_ix, pname, label));
            }
        }
        out
    }

    /// Focus the exact tab `(panel_id, tab_ix)` in whichever `TabPanel` container currently holds it.
    pub fn focus_tab_panel_item(
        &mut self,
        panel_id: EntityId,
        tab_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let panels = self.all_tab_panels(cx);
        let Some(tp) = panels.into_iter().find(|p| p.entity_id() == panel_id) else {
            return false;
        };
        let len = tp.read(cx).panels.len();
        if len == 0 {
            return false;
        }
        let target_ix = tab_ix.min(len - 1);
        self.focus_group(tp.entity_id(), window, cx);
        tp.update(cx, |tp, cx| {
            tp.set_active_ix(target_ix, window, cx);
            tp.focus_active_panel(window, cx);
        });
        cx.notify();
        true
    }

    /// Bring panel `name` to front of its `TabPanel` without stealing focus from the current editor.
    pub fn reveal_panel_preserving_focus(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        for tp in self.all_tab_panels(cx).into_iter().rev() {
            let match_ix = tp
                .read(cx)
                .panels
                .iter()
                .rposition(|p| p.panel_name(cx) == name);
            if let Some(ix) = match_ix {
                tp.update(cx, |tp, cx| tp.activate_ix_preserving_focus(ix, window, cx));
                return true;
            }
        }
        false
    }

    /// Focus and return true if the panel named `name` currently exists anywhere in this `DockArea`.
    /// When duplicate tabs exist, prefers the latest container & latest tab position.
    pub fn focus_panel_by_name(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let panels = self.all_tab_panels(cx);
        for tp in panels.into_iter().rev() {
            let match_ix = tp
                .read(cx)
                .panels
                .iter()
                .rposition(|p| p.panel_name(cx) == name);
            if let Some(ix) = match_ix {
                self.focus_group(tp.entity_id(), window, cx);
                tp.update(cx, |tp, cx| {
                    tp.set_active_ix(ix, window, cx);
                    tp.focus_active_panel(window, cx);
                });
                cx.notify();
                return true;
            }
        }
        false
    }

    /// Switch tabs inside the currently focused `TabPanel` (Ctrl+Tab / Ctrl+Shift+Tab behavior).
    pub fn switch_tab_in_focused_panel(
        &self,
        reverse: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let panels = self.visible_tab_panels(cx);
        let tp = self
            .focused_tab_panel
            .and_then(|fid| panels.iter().find(|p| p.entity_id() == fid))
            .or_else(|| panels.first())?
            .clone();
        let count = tp.read(cx).panels.len();
        if count <= 1 {
            return Some(count);
        }
        tp.update(cx, |tp, cx| tp.select_next_tab(reverse, window, cx));
        Some(count)
    }

    /// Jump directly to tab index `ix` inside the currently focused `TabPanel` (e.g. Cmd+1..9).
    pub fn select_tab_in_focused_panel(&self, ix: usize, window: &mut Window, cx: &mut App) -> bool {
        let panels = self.visible_tab_panels(cx);
        let Some(tp) = self
            .focused_tab_panel
            .and_then(|fid| panels.iter().find(|p| p.entity_id() == fid))
            .or_else(|| panels.first())
            .cloned()
        else {
            return false;
        };
        if tp.read(cx).panels.len() <= 1 {
            return false;
        }
        tp.update(cx, |tp, cx| tp.select_tab_ix(ix, window, cx));
        true
    }

    /// Return the items of the dock area.
    pub fn items(&self) -> &DockItem {
        &self.items
    }

    /// Subscribe to the tiles item drag item drop event
    fn subscribe_tiles_item_drop(
        &mut self,
        tile_panel: &Entity<Tiles>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._subscriptions
            .push(cx.subscribe(tile_panel, move |_, _, evt: &DragDrop, cx| {
                let item = evt.0.clone();
                cx.emit(DockEvent::DragDrop(item));
            }));
    }

    /// Set the panel style of the dock area.
    pub fn panel_style(mut self, style: PanelStyle) -> Self {
        self.panel_style = style;
        self
    }

    /// Clear fixed edge docks (`left_dock`, `right_dock`, `bottom_dock`) so all panels
    /// can live freely inside the dockable center `Split` tree.
    pub fn clear_edge_docks(&mut self, cx: &mut Context<Self>) {
        self.left_dock = None;
        self.right_dock = None;
        self.bottom_dock = None;
        cx.notify();
    }

    /// Set version of the dock area.
    pub fn set_version(&mut self, version: usize, _: &mut Window, cx: &mut Context<Self>) {
        self.version = Some(version);
        cx.notify();
    }

    // FIXME: Remove this method after 2025-01-01
    #[deprecated(note = "Use `set_center` instead")]
    pub fn set_root(&mut self, item: DockItem, window: &mut Window, cx: &mut Context<Self>) {
        self.set_center(item, window, cx);
    }

    /// The the DockItem as the center of the dock area.
    ///
    /// This is used to render at the Center of the DockArea.
    pub fn set_center(&mut self, item: DockItem, window: &mut Window, cx: &mut Context<Self>) {
        self.subscribe_item(&item, window, cx);
        self.items = item;
        self.update_toggle_button_tab_panels(window, cx);
        cx.notify();
    }

    pub fn set_left_dock(
        &mut self,
        panel: DockItem,
        size: Option<Pixels>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.subscribe_item(&panel, window, cx);
        let weak_self = cx.entity().downgrade();
        self.left_dock = Some(cx.new(|cx| {
            let mut dock = Dock::left(weak_self.clone(), window, cx);
            if let Some(size) = size {
                dock.set_size(size, window, cx);
            }
            dock.set_panel(panel, window, cx);
            dock.set_open(open, window, cx);
            dock
        }));
        self.update_toggle_button_tab_panels(window, cx);
    }

    pub fn set_bottom_dock(
        &mut self,
        panel: DockItem,
        size: Option<Pixels>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.subscribe_item(&panel, window, cx);
        let weak_self = cx.entity().downgrade();
        self.bottom_dock = Some(cx.new(|cx| {
            let mut dock = Dock::bottom(weak_self.clone(), window, cx);
            if let Some(size) = size {
                dock.set_size(size, window, cx);
            }
            dock.set_panel(panel, window, cx);
            dock.set_open(open, window, cx);
            dock
        }));
        self.update_toggle_button_tab_panels(window, cx);
    }

    pub fn set_right_dock(
        &mut self,
        panel: DockItem,
        size: Option<Pixels>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.subscribe_item(&panel, window, cx);
        let weak_self = cx.entity().downgrade();
        self.right_dock = Some(cx.new(|cx| {
            let mut dock = Dock::right(weak_self.clone(), window, cx);
            if let Some(size) = size {
                dock.set_size(size, window, cx);
            }
            dock.set_panel(panel, window, cx);
            dock.set_open(open, window, cx);
            dock
        }));
        self.update_toggle_button_tab_panels(window, cx);
    }

    /// Set locked state of the dock area, if locked, the dock area cannot be split or move, but allows to resize panels.
    pub fn set_locked(&mut self, locked: bool, _window: &mut Window, _cx: &mut App) {
        self.locked = locked;
    }

    /// Determine if the dock area is locked.
    #[inline]
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Determine if the dock area has a dock at the given placement.
    pub fn has_dock(&self, placement: DockPlacement) -> bool {
        match placement {
            DockPlacement::Left => self.left_dock.is_some(),
            DockPlacement::Bottom => self.bottom_dock.is_some(),
            DockPlacement::Right => self.right_dock.is_some(),
            DockPlacement::Center => false,
        }
    }

    /// Determine if the dock at the given placement is open.
    pub fn is_dock_open(&self, placement: DockPlacement, cx: &App) -> bool {
        match placement {
            DockPlacement::Left => self
                .left_dock
                .as_ref()
                .map(|dock| dock.read(cx).is_open())
                .unwrap_or(false),
            DockPlacement::Bottom => self
                .bottom_dock
                .as_ref()
                .map(|dock| dock.read(cx).is_open())
                .unwrap_or(false),
            DockPlacement::Right => self
                .right_dock
                .as_ref()
                .map(|dock| dock.read(cx).is_open())
                .unwrap_or(false),
            DockPlacement::Center => false,
        }
    }

    /// Set the dock at the given placement to be open or closed.
    ///
    /// Only the left, bottom, right dock can be toggled.
    pub fn set_dock_collapsible(
        &mut self,
        collapsible_edges: Edges<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(left_dock) = self.left_dock.as_ref() {
            left_dock.update(cx, |dock, cx| {
                dock.set_collapsible(collapsible_edges.left, window, cx);
            });
        }

        if let Some(bottom_dock) = self.bottom_dock.as_ref() {
            bottom_dock.update(cx, |dock, cx| {
                dock.set_collapsible(collapsible_edges.bottom, window, cx);
            });
        }

        if let Some(right_dock) = self.right_dock.as_ref() {
            right_dock.update(cx, |dock, cx| {
                dock.set_collapsible(collapsible_edges.right, window, cx);
            });
        }
    }

    /// Determine if the dock at the given placement is collapsible.
    pub fn is_dock_collapsible(&self, placement: DockPlacement, cx: &App) -> bool {
        match placement {
            DockPlacement::Left => self
                .left_dock
                .as_ref()
                .map(|dock| dock.read(cx).collapsible)
                .unwrap_or(false),
            DockPlacement::Bottom => self
                .bottom_dock
                .as_ref()
                .map(|dock| dock.read(cx).collapsible)
                .unwrap_or(false),
            DockPlacement::Right => self
                .right_dock
                .as_ref()
                .map(|dock| dock.read(cx).collapsible)
                .unwrap_or(false),
            DockPlacement::Center => false,
        }
    }

    /// Toggle the dock at the given placement.
    pub fn toggle_dock(
        &self,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dock = match placement {
            DockPlacement::Left => &self.left_dock,
            DockPlacement::Bottom => &self.bottom_dock,
            DockPlacement::Right => &self.right_dock,
            DockPlacement::Center => return,
        };

        if let Some(dock) = dock {
            dock.update(cx, |view, cx| {
                view.toggle_open(window, cx);
            })
        }
    }

    /// Ensure a panel with `panel_name` is visible and focused, opening any containing side/bottom dock if collapsed.
    pub fn reveal_panel(
        &self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.items.activate_panel_by_name(name, window, cx) {
            return true;
        }
        for dock in [&self.left_dock, &self.bottom_dock, &self.right_dock]
            .into_iter()
            .flatten()
        {
            let panel_item = dock.read(cx).panel.clone();
            let found = panel_item.activate_panel_by_name(name, window, cx);
            if found {
                dock.update(cx, |d, cx| {
                    if !d.is_open() {
                        d.set_open(true, window, cx);
                    }
                });
                return true;
            }
        }
        false
    }

    /// Set the visibility of the toggle button.
    pub fn set_toggle_button_visible(&mut self, visible: bool, _: &mut Context<Self>) {
        self.toggle_button_visible = visible;
    }

    /// Add a panel item to the dock area at the given placement.
    pub fn add_panel(
        &mut self,
        panel: Arc<dyn PanelView>,
        placement: DockPlacement,
        bounds: Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_name = panel.panel_name(cx);
        for tp in self.all_tab_panels(cx) {
            let existing_ix = tp.read(cx).panels.iter().position(|p| {
                p.view().entity_id() == panel.view().entity_id()
                    || (!target_name.is_empty() && p.panel_name(cx) == target_name)
            });
            if let Some(ix) = existing_ix {
                tp.update(cx, |tp, cx| tp.set_active_ix(ix, window, cx));
                self.focus_group(tp.entity_id(), window, cx);
                cx.notify();
                return;
            }
        }

        let weak_self = cx.entity().downgrade();
        match placement {
            DockPlacement::Left => {
                if let Some(dock) = self.left_dock.as_ref() {
                    dock.update(cx, |dock, cx| dock.add_panel(panel, window, cx))
                } else {
                    self.set_left_dock(
                        DockItem::tabs(vec![panel], &weak_self, window, cx),
                        None,
                        true,
                        window,
                        cx,
                    );
                }
            }
            DockPlacement::Bottom => {
                if let Some(dock) = self.bottom_dock.as_ref() {
                    dock.update(cx, |dock, cx| dock.add_panel(panel, window, cx))
                } else {
                    self.set_bottom_dock(
                        DockItem::tabs(vec![panel], &weak_self, window, cx),
                        None,
                        true,
                        window,
                        cx,
                    );
                }
            }
            DockPlacement::Right => {
                if let Some(dock) = self.right_dock.as_ref() {
                    dock.update(cx, |dock, cx| dock.add_panel(panel, window, cx))
                } else {
                    self.set_right_dock(
                        DockItem::tabs(vec![panel], &weak_self, window, cx),
                        None,
                        true,
                        window,
                        cx,
                    );
                }
            }
            DockPlacement::Center => {
                self.items
                    .add_panel(panel, &cx.entity().downgrade(), bounds, window, cx);
            }
        }
    }

    /// Add `panel` into the first existing live `TabPanel` containing one of `preferred_siblings`,
    /// falling back to any non-Explorer `TabPanel` before falling back to `DockPlacement::Center`.
    pub fn add_panel_with_preferred_siblings(
        &mut self,
        panel: Arc<dyn PanelView>,
        preferred_siblings: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_name = panel.panel_name(cx);
        let tab_panels = self.all_tab_panels(cx);

        for tp in &tab_panels {
            let existing_ix = tp.read(cx).panels.iter().position(|p| {
                p.view().entity_id() == panel.view().entity_id()
                    || (!target_name.is_empty() && p.panel_name(cx) == target_name)
            });
            if let Some(ix) = existing_ix {
                tp.update(cx, |tp, cx| tp.set_active_ix(ix, window, cx));
                self.focus_group(tp.entity_id(), window, cx);
                cx.notify();
                return;
            }
        }

        if let Some(target_tp) = tab_panels.iter().find(|tp| {
            tp.read(cx)
                .panels
                .iter()
                .any(|p| preferred_siblings.contains(&p.panel_name(cx)))
        }) {
            target_tp.update(cx, |tp, cx| tp.add_panel(panel, window, cx));
            self.focus_group(target_tp.entity_id(), window, cx);
            cx.notify();
            return;
        }

        if !matches!(
            target_name,
            "KoshExplorerPanel" | "DBSutraExplorerPanel"
        ) && let Some(fallback_tp) = tab_panels.iter().find(|tp| {
            let panels = &tp.read(cx).panels;
            !panels.is_empty()
                && !panels.iter().all(|p| {
                    matches!(
                        p.panel_name(cx),
                        "KoshExplorerPanel" | "DBSutraExplorerPanel"
                    )
                })
        })
        {
            fallback_tp.update(cx, |tp, cx| tp.add_panel(panel, window, cx));
            self.focus_group(fallback_tp.entity_id(), window, cx);
            cx.notify();
            return;
        }

        self.add_panel(panel, DockPlacement::Center, None, window, cx);
    }

    /// Restore the original tab position if the group survived. A sole tab
    /// can take its split with it, so fall back to the requested region.
    pub fn dock_panel_at(
        &mut self,
        panel: Arc<dyn PanelView>,
        destination: DockPlacement,
        origin: Option<(EntityId, &[&str])>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((group, before)) = origin
            && let Some(target) = self.all_tab_panels_including_closed(cx)
                .into_iter().find(|t| t.entity_id() == group)
        {
            // A hidden edge still owns its tab group. Resolve the insertion
            // point from that group before reopening it.
            target.update(cx, |tabs, cx| {
                let ix = tabs.tab_panel_names(cx).iter()
                    .rposition(|name| before.contains(&name.as_str()))
                    .map_or(0, |index| index + 1);
                tabs.insert_panel_at(panel, ix, window, cx);
            });
        } else {
            self.add_panel(panel, destination, None, window, cx);
        }
        if destination != DockPlacement::Center && !self.is_dock_open(destination, cx) {
            self.toggle_dock(destination, window, cx);
        }
        self.update_toggle_button_tab_panels(window, cx);
        cx.emit(DockEvent::LayoutChanged);
        cx.notify();
    }

    /// Remove panel from the DockArea at the given placement.
    pub fn remove_panel(
        &mut self,
        panel: Arc<dyn PanelView>,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match placement {
            DockPlacement::Left => {
                if let Some(dock) = self.left_dock.as_mut() {
                    dock.update(cx, |dock, cx| {
                        dock.remove_panel(panel, window, cx);
                    });
                }
            }
            DockPlacement::Right => {
                if let Some(dock) = self.right_dock.as_mut() {
                    dock.update(cx, |dock, cx| {
                        dock.remove_panel(panel, window, cx);
                    });
                }
            }
            DockPlacement::Bottom => {
                if let Some(dock) = self.bottom_dock.as_mut() {
                    dock.update(cx, |dock, cx| {
                        dock.remove_panel(panel, window, cx);
                    });
                }
            }
            DockPlacement::Center => {
                self.items.remove_panel(panel, window, cx);
            }
        }
        cx.notify();
    }

    /// Remove a panel from all docks.
    pub fn remove_panel_from_all_docks(
        &mut self,
        panel: Arc<dyn PanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_panel(panel.clone(), DockPlacement::Center, window, cx);
        self.remove_panel(panel.clone(), DockPlacement::Left, window, cx);
        self.remove_panel(panel.clone(), DockPlacement::Right, window, cx);
        self.remove_panel(panel.clone(), DockPlacement::Bottom, window, cx);
    }

    /// Load the state of the DockArea from the DockAreaState.
    ///
    /// See also [DockeArea::dump].
    pub fn load(
        &mut self,
        state: DockAreaState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.version = state.version;
        let weak_self = cx.entity().downgrade();

        if let Some(left_dock_state) = state.left_dock {
            self.left_dock = Some(left_dock_state.to_dock(weak_self.clone(), window, cx));
        }

        if let Some(right_dock_state) = state.right_dock {
            self.right_dock = Some(right_dock_state.to_dock(weak_self.clone(), window, cx));
        }

        if let Some(bottom_dock_state) = state.bottom_dock {
            self.bottom_dock = Some(bottom_dock_state.to_dock(weak_self.clone(), window, cx));
        }

        let items = state.center.to_item(weak_self, window, cx);
        self.subscribe_item(&items, window, cx);
        self.items = items;
        self.update_toggle_button_tab_panels(window, cx);
        Ok(())
    }

    /// Dump the dock panels layout to PanelState.
    ///
    /// See also [DockArea::load].
    pub fn dump(&self, cx: &App) -> DockAreaState {
        let root = self.items.view();
        let center = root.dump(cx);

        let left_dock = self
            .left_dock
            .as_ref()
            .map(|dock| DockState::new(dock.clone(), cx));
        let right_dock = self
            .right_dock
            .as_ref()
            .map(|dock| DockState::new(dock.clone(), cx));
        let bottom_dock = self
            .bottom_dock
            .as_ref()
            .map(|dock| DockState::new(dock.clone(), cx));

        DockAreaState {
            version: self.version,
            center,
            left_dock,
            right_dock,
            bottom_dock,
        }
    }

    /// Subscribe event on the panels
    #[allow(clippy::only_used_in_recursion)]
    fn subscribe_item(&mut self, item: &DockItem, window: &mut Window, cx: &mut Context<Self>) {
        match item {
            DockItem::Split { items, view, .. } => {
                for item in items {
                    self.subscribe_item(item, window, cx);
                }

                self._subscriptions.push(cx.subscribe_in(
                    view,
                    window,
                    move |_, _, event, window, cx| if let PanelEvent::LayoutChanged = event {
                        cx.spawn_in(window, async move |view, window| {
                            _ = view.update_in(window, |view, window, cx| {
                                view.update_toggle_button_tab_panels(window, cx)
                            });
                        })
                        .detach();
                        cx.emit(DockEvent::LayoutChanged);
                    },
                ));
            }
            DockItem::Tabs { .. } => {
                // We subscribe to the tab panel event in StackPanel's insert_panel
            }
            DockItem::Tiles { .. } => {
                // We subscribe to the tab panel event in Tiles's [`add_item`](Tiles::add_item)
            }
            DockItem::Panel { .. } => {
                // Not supported
            }
        }
    }

    /// Subscribe zoom event on the panel
    pub(crate) fn subscribe_panel<P: Panel>(
        &mut self,
        view: &Entity<P>,
        window: &mut Window,
        cx: &mut Context<DockArea>,
    ) {
        let subscription =
            cx.subscribe_in(
                view,
                window,
                move |_, panel, event, window, cx| match event {
                    PanelEvent::ZoomIn => {
                        let panel = panel.clone();
                        cx.spawn_in(window, async move |view, window| {
                            _ = view.update_in(window, |view, window, cx| {
                                view.set_zoomed_in(panel, window, cx);
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                    PanelEvent::ZoomOut => cx
                        .spawn_in(window, async move |view, window| {
                            _ = view.update_in(window, |view, window, cx| {
                                view.set_zoomed_out(window, cx);
                            });
                        })
                        .detach(),
                    PanelEvent::LayoutChanged => {
                        cx.notify();
                        cx.spawn_in(window, async move |view, window| {
                            _ = view.update_in(window, |view, window, cx| {
                                view.update_toggle_button_tab_panels(window, cx)
                            });
                        })
                        .detach();
                        cx.emit(DockEvent::LayoutChanged);
                    }
                },
            );

        self._subscriptions.push(subscription);
    }

    /// Returns the ID of the dock area.
    pub fn id(&self) -> SharedString {
        self.id.clone()
    }

    // Keep hidden groups in the layout, but never route commands or count
    // shared document strips through a group behind a maximized one.
    fn visible_tab_panels(&self, cx: &App) -> Vec<Entity<TabPanel>> {
        if let Some(zoom) = self.zoom_view.clone()
            && let Ok(panel) = zoom.downcast::<TabPanel>()
        {
            return vec![panel];
        }
        self.all_tab_panels(cx)
    }

    fn focus_group(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if self.zoom_view.as_ref().is_some_and(|view| view.entity_id() != id) {
            self.set_zoomed_out(window, cx);
        }
        self.focused_tab_panel = Some(id);
    }

    pub fn set_zoomed_in<P: Panel>(
        &mut self,
        panel: Entity<P>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.zoom_view = Some(panel.into());
        cx.notify();
    }

    pub fn set_zoomed_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.zoom_view.take() {
            if let Ok(group) = view.downcast::<TabPanel>() {
                group.update(cx, |group, cx| group.set_zoomed(false, window, cx));
            }
            cx.notify();
        }
    }

    fn render_items(&self, _window: &mut Window, _cx: &mut Context<Self>) -> AnyElement {
        match &self.items {
            DockItem::Split { view, .. } => view.clone().into_any_element(),
            DockItem::Tabs { view, .. } => view.clone().into_any_element(),
            DockItem::Tiles { view, .. } => view.clone().into_any_element(),
            DockItem::Panel { view, .. } => view.clone().view().into_any_element(),
        }
    }

    pub fn update_toggle_button_tab_panels(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // Left toggle button
        self.toggle_button_panels.left = self
            .items
            .left_top_tab_panel(cx)
            .map(|view| view.entity_id());

        // Right toggle button
        self.toggle_button_panels.right = self
            .items
            .right_top_tab_panel(cx)
            .map(|view| view.entity_id());

        // Bottom toggle button
        self.toggle_button_panels.bottom = self
            .bottom_dock
            .as_ref()
            .and_then(|dock| dock.read(cx).panel.left_top_tab_panel(cx))
            .map(|view| view.entity_id());
    }
}
impl EventEmitter<DockEvent> for DockArea {}
impl Render for DockArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().clone();

        div()
            .id("dock-area")
            .relative()
            .size_full()
            .overflow_hidden()
            .child(
                canvas(
                    move |bounds, _, cx| {
                        view.update(cx, |r, _| r.bounds = bounds);
                        let mut region = cx
                            .try_global::<FocusedPanelRegion>()
                            .copied()
                            .unwrap_or_default();
                        region.dock_area_bounds = Some(bounds);
                        region.focused_panel_bounds = None;
                        region.focused_panel_radius = px(0.);
                        region.focused_via_keyboard = false;
                        cx.set_global(region);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .map(|this| {
                if let Some(zoom_view) = self.zoom_view.clone() {
                    this.child(zoom_view)
                } else {
                    match &self.items {
                        DockItem::Tiles { view, .. } => {
                            // render tiles
                            this.child(view.clone())
                        }
                        _ => {
                            let app: &App = cx;
                            let panel_gap = crate::ActiveTheme::theme(app).panel_gap;
                            let tab_bar_bg = crate::ActiveTheme::theme(app).tab_bar;
                            let dock_gap_bg = if panel_gap > gpui::px(0.0) {
                                if tab_bar_bg.a >= 0.995 {
                                    tab_bar_bg
                                } else {
                                    tab_bar_bg.opacity((tab_bar_bg.a * 0.45).min(0.45))
                                }
                            } else {
                                gpui::transparent_black()
                            };
                            // render dock
                            this.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .size_full()
                                    .bg(dock_gap_bg)
                                    .when(panel_gap > gpui::px(0.0), |d| d.gap(panel_gap))
                                    // Left dock (only reserve slot when open so closed docks don't double panel_gap)
                                    .when_some(
                                        self.left_dock
                                            .as_ref()
                                            .filter(|d| d.read(cx).is_visible(cx))
                                            .cloned(),
                                        |this, dock| {
                                            this.child(div().flex().flex_none().child(dock))
                                        },
                                    )
                                    // Center
                                    .child(
                                        div()
                                            .flex()
                                            .flex_1()
                                            .flex_col()
                                            .overflow_hidden()
                                            .when(panel_gap > gpui::px(0.0), |d| d.gap(panel_gap))
                                            // Top center
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .overflow_hidden()
                                                    .child(self.render_items(window, cx)),
                                            )
                                            // Bottom Dock
                                            .when_some(
                                                self.bottom_dock.as_ref()
                                                    .filter(|d| d.read(cx).is_visible(cx)).cloned(),
                                                |this, dock| this.child(dock),
                                            ),
                                    )
                                    // Right Dock (only reserve slot when open so closed docks don't double right panel_gap)
                                    .when_some(
                                        self.right_dock
                                            .as_ref()
                                            .filter(|d| d.read(cx).is_visible(cx))
                                            .cloned(),
                                        |this, dock| {
                                            this.child(div().flex().flex_none().child(dock))
                                        },
                                    ),
                            )
                        }
                    }
                }
            })
            // Paint the active panel focus ring on the topmost layer over all sibling docks,
            // splitters, tab bars, and grids so no edge is ever occluded.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        let theme = crate::ActiveTheme::theme(cx);
                        if !theme.show_focus_indicator || theme.focus_border_width <= px(0.) {
                            return;
                        }
                        let Some(region) = cx.try_global::<FocusedPanelRegion>().copied() else {
                            return;
                        };
                        let Some(mut ring_bounds) = region.focused_panel_bounds else {
                            return;
                        };
                        if let Some(dock_bounds) = region.dock_area_bounds {
                            ring_bounds = ring_bounds.intersect(&dock_bounds);
                        }
                        if ring_bounds.size.width <= px(2.) || ring_bounds.size.height <= px(2.) {
                            return;
                        }
                        let scale = window.scale_factor().max(1.0);
                        let stroke_w = px(f32::from(theme.focus_border_width).max(1.0 / scale));
                        let max_r = (ring_bounds.size.width * 0.5).min(ring_bounds.size.height * 0.5);
                        let r = region.focused_panel_radius.max(px(0.)).min(max_r);
                        window.paint_quad(gpui::quad(
                            ring_bounds,
                            Corners::all(r),
                            gpui::transparent_black(),
                            Edges::all(stroke_w),
                            theme.primary.opacity(0.85),
                            gpui::BorderStyle::Solid,
                        ));
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}
