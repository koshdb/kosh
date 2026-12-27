use super::*;
use crate::theme_and_preferences_bridge::{primary_mod_held, shortcut_matches};

/// Tabs keep only presentation state. Re-read package status before displaying
/// or dispatching an action because a background install can change it.
struct PackageTab {
    key: (Page, String),
    title: String,
    icon: IconName,
    welcome: bool,
    preview: bool,
    scroll: ScrollHandle,
}

impl PackageTab {
    fn new(item: &Entry, preview: bool) -> Self {
        Self {
            key: item.key(),
            title: item.row.title.clone(),
            icon: item.row.icon.clone(),
            preview,
            welcome: false,
            scroll: ScrollHandle::default(),
        }
    }
}

#[derive(Default)]
pub(super) struct PackageTabs {
    open: Vec<PackageTab>,
    active: Option<usize>,
    closed: Vec<PackageTab>,
    scroll: ScrollHandle,
}

impl PackageTabs {
    pub(super) fn active_key(&self) -> Option<&(Page, String)> {
        self.open.get(self.active?).map(|t| &t.key)
    }

    pub(super) fn welcome(&self) -> bool {
        self.active
            .and_then(|i| self.open.get(i))
            .is_some_and(|t| t.welcome)
    }

    pub(super) fn count(&self) -> usize {
        self.open.len()
    }

    pub(super) fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    pub(super) fn scroll(&self) -> Option<&ScrollHandle> {
        self.open.get(self.active?).map(|t| &t.scroll)
    }

    pub(super) fn clear_focus(&mut self) {
        self.active = None;
    }

    fn focus(&mut self, i: usize) {
        if i < self.open.len() {
            self.active = Some(i);
            self.scroll.scroll_to_item(i);
        }
    }

    pub(super) fn display(&mut self, item: &Entry, preview: bool) {
        let key = item.key();
        self.closed.retain(|t| t.key != key);
        let index = if let Some(i) = self.open.iter().position(|t| t.key == key) {
            self.open[i].preview &= preview;
            i
        } else if preview && let Some(i) = self.open.iter().position(|t| t.preview) {
            self.open[i] = PackageTab::new(item, true);
            i
        } else {
            self.open.push(PackageTab::new(item, preview));
            self.open.len() - 1
        };
        self.focus(index);
    }

    pub(super) fn installed(&mut self, item: &Entry) {
        let key = item.key();
        self.closed.retain(|tab| tab.key != key);
        let tab = if let Some(tab) = self.open.iter_mut().find(|tab| tab.key == key) {
            tab
        } else {
            self.open.push(PackageTab::new(item, false));
            self.open.last_mut().unwrap()
        };
        tab.welcome = true;
        tab.preview = false;
        tab.scroll.set_offset(Point::default());
    }

    pub(super) fn dismiss_welcome(&mut self) {
        if let Some(i) = self.active {
            self.open[i].welcome = false;
        }
    }

    fn close(&mut self, i: usize) {
        if i >= self.open.len() {
            return;
        }
        let mut tab = self.open.remove(i);
        tab.preview = false;
        self.closed.push(tab);
        if self.closed.len() > 16 {
            self.closed.remove(0);
        }
        if self.open.is_empty() {
            self.active = None;
        } else if let Some(active) = self.active {
            let next = if active > i {
                active - 1
            } else {
                active.min(self.open.len() - 1)
            };
            self.focus(next);
        }
    }

    pub(super) fn reopen(&mut self) {
        if let Some(tab) = self.closed.pop() {
            self.open.push(tab);
            self.focus(self.open.len() - 1);
        }
    }

    fn cycle(&mut self, reverse: bool) {
        let n = self.open.len();
        if n == 0 {
            return;
        }
        let i = match (self.active, reverse) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.focus(i);
    }
}

impl KoshWorkspace {
    fn catalog_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.catalog_visible()
            && !self.has_modal_open()
            && (self.focus_handle.is_focused(window)
                || self.market_input.focus_handle(cx).is_focused(window))
            && self
                .dock_area
                .read(cx)
                .is_panel_active_and_open(WorkspaceSection::QueryEditor.panel_id_name(), cx)
    }

    pub(in crate::workspace) fn resume_catalog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.catalog.tabs.count() == 0 {
            return;
        }
        if self.catalog.tabs.active_key().is_none() {
            self.catalog.tabs.focus(0);
        }
        let key = self.catalog.tabs.active_key().cloned();
        self.catalog.selected = key.clone();
        if let Some((page, id)) = key {
            let items = self.catalog_items(cx);
            if let Some(i) = items
                .iter()
                .position(|item| item.page == page && item.id() == id)
            {
                self.catalog.scroll.scroll_to_item(i);
            } else {
                self.catalog.category = Some(page);
                self.catalog.filter = MarketFilter::All;
                self.market_input
                    .update(cx, |ed, cx| ed.set_value("", window, cx));
                self.catalog
                    .scroll
                    .scroll_to_item(self.catalog.index(&self.catalog_items(cx)));
            }
        }
        self.focus_catalog_body(window, cx);
    }

    pub(in crate::workspace) fn cycle_catalog_tab(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.catalog_has_focus(window, cx) {
            return false;
        }
        self.catalog.tabs.cycle(reverse);
        self.resume_catalog(window, cx);
        true
    }

    fn close_package_at(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog.tabs.close(i);
        if self.catalog.tabs.count() == 0 {
            self.minimize_catalog(window, cx);
        } else {
            self.resume_catalog(window, cx);
        }
    }

    pub(in crate::workspace) fn close_catalog_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.catalog_has_focus(window, cx) {
            return false;
        }
        if let Some(i) = self.catalog.tabs.active {
            self.close_package_at(i, window, cx);
        } else {
            self.minimize_catalog(window, cx);
        }
        true
    }

    pub(super) fn reopen_catalog_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog.tabs.reopen();
        self.resume_catalog(window, cx);
    }

    pub(super) fn handle_catalog_tabs(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let searching = self.market_input.focus_handle(cx).is_focused(window);
        if !(searching || self.catalog_has_focus(window, cx)) {
            return false;
        }
        if primary_mod_held(mods)
            && mods.shift
            && !mods.alt
            && key == "t"
            && self.catalog.tabs.can_reopen()
        {
            self.reopen_catalog_tab(window, cx);
            return true;
        }
        if shortcut_matches(cx, "close_active_tab", &ev.keystroke) {
            return self.close_catalog_tab(window, cx);
        }
        let ctrl_tab = mods.control && !mods.platform && !mods.alt && key == "tab";
        let arrow = !searching
            && !primary_mod_held(mods)
            && !mods.control
            && !mods.shift
            && matches!(key, "left" | "right");
        let previous = shortcut_matches(cx, "prev_tab", &ev.keystroke);
        if ctrl_tab || arrow || previous || shortcut_matches(cx, "next_tab", &ev.keystroke) {
            if searching && !self.catalog_visible() && self.catalog.tabs.count() > 0 {
                self.resume_catalog(window, cx);
                return true;
            }
            return self.cycle_catalog_tab(
                previous || (ctrl_tab && mods.shift) || (arrow && key == "left"),
                window,
                cx,
            );
        }
        false
    }

    pub(super) fn catalog_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let tabs = &self.catalog.tabs;
        h_flex()
            .id("package-tabs")
            .h_full()
            .min_w_0()
            .flex_1()
            .overflow_x_scroll()
            .track_scroll(&tabs.scroll)
            .children(tabs.open.iter().enumerate().map(|(i, tab)| {
                let active = tabs.active == Some(i);
                h_flex()
                    .flex_none()
                    .h_full()
                    .gap_0p5()
                    .pl_2()
                    .pr_0p5()
                    .border_r_1()
                    .border_color(theme.border)
                    .when(active, |e| {
                        e.bg(theme.bg_surface)
                            .border_b_2()
                            .border_color(theme.accent)
                    })
                    .when(!active, |e| e.hover(|s| s.bg(theme.bg_elevated)))
                    .child(
                        h_flex()
                            .id(("package-tab", i))
                            .h_full()
                            .gap_1()
                            .max_w(px(170.))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(if active {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .child(Icon::new(tab.icon.clone()).size(px(13.)))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .when(tab.preview, |d| d.italic())
                                    .child(tab.title.clone()),
                            )
                            .when(tab.welcome, |e| {
                                e.child(
                                    Icon::new(IconName::CircleCheck)
                                        .size(px(12.))
                                        .text_color(theme.success),
                                )
                            })
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.catalog.tabs.focus(i);
                                if let Some(tab) = this.catalog.tabs.open.get_mut(i) {
                                    tab.preview = false;
                                }
                                this.resume_catalog(w, cx);
                            })),
                    )
                    .child(
                        Button::new(("package-close", i))
                            .ghost()
                            .xsmall()
                            .compact()
                            .icon(IconName::Close)
                            .tooltip(format!(
                                "Close {} · {}",
                                tab.title,
                                shortcut_label(cx, "close_active_tab")
                            ))
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.close_package_at(i, w, cx)),
                            ),
                    )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn driver(engine: EngineKind) -> Entry {
        Entry {
            page: Page::Drivers,
            row: Row {
                icon: engine_icon(&engine),
                title: engine.display_name().to_owned(),
                detail: String::new(),
                action: Choice::Driver(engine),
            },
        }
    }

    #[test]
    fn arrow_navigation_reuses_preview_and_never_evicts_open_details() {
        let a = driver(EngineKind::MySql);
        let b = driver(EngineKind::MariaDb);
        let c = driver(EngineKind::S3);
        let mut tabs = PackageTabs::default();
        tabs.display(&a, true);
        tabs.display(&b, true);
        assert_eq!(tabs.count(), 1);
        tabs.display(&b, false);
        tabs.display(&a, true);
        tabs.display(&c, true);
        assert_eq!(tabs.count(), 2);
        tabs.cycle(false);
        assert!(tabs.active_key() == Some(&b.key()));
        tabs.cycle(true);
        assert!(tabs.active_key() == Some(&c.key()));
        tabs.display(&b, false);
        assert_eq!(tabs.count(), 2);
    }

    #[test]
    fn closing_another_tab_preserves_selection_and_reopen_preserves_welcome() {
        let a = driver(EngineKind::S3);
        let b = driver(EngineKind::MySql);
        let mut tabs = PackageTabs::default();
        tabs.display(&a, false);
        tabs.display(&b, true);
        tabs.installed(&b);
        assert!(tabs.welcome());
        tabs.close(0);
        assert!(tabs.active_key() == Some(&b.key()));
        tabs.close(0);
        assert_eq!(tabs.count(), 0);
        assert!(tabs.active_key().is_none());
        tabs.reopen();
        assert!(tabs.welcome());
        tabs.dismiss_welcome();
        tabs.reopen();
        assert!(tabs.active_key() == Some(&a.key()));
        tabs.cycle(false);
        assert!(!tabs.welcome());
        assert!(!tabs.can_reopen());
    }

    #[test]
    fn background_install_does_not_focus_the_wrong_package() {
        let a = driver(EngineKind::Sqlite);
        let b = driver(EngineKind::MySql);
        let mut tabs = PackageTabs::default();
        tabs.display(&a, false);
        tabs.installed(&b);
        tabs.installed(&b);
        assert_eq!(tabs.count(), 2);
        assert!(!tabs.welcome());
        assert!(tabs.active_key() == Some(&a.key()));
        tabs.cycle(false);
        assert!(tabs.welcome());
        tabs.close(1);
        tabs.display(&b, false);
        assert_eq!(tabs.count(), 2);
        assert!(!tabs.can_reopen());
    }

    #[test]
    fn minimization_and_empty_results_leave_open_tabs_intact() {
        let a = driver(EngineKind::MySql);
        let mut state = CatalogState::default();
        state.tabs.display(&a, false);
        state.visible = false;
        state.reset_selection();
        assert!(state.tabs.active_key() == Some(&a.key()));
        state.tabs.clear_focus();
        assert!(state.tabs.active_key().is_none());
        state.tabs.cycle(true);
        assert!(state.tabs.active_key() == Some(&a.key()));
        assert_eq!(state.tabs.count(), 1);
    }
}
