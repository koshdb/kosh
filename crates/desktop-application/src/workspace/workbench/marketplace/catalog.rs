//! The rail keeps the current query intact. Opening a package replaces only
//! the editor presentation, never the query, staged changes or connection.
use super::*;
use gpui::KeyDownEvent;

mod details;
mod sidebar;
mod tabs;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(in crate::workspace) struct CatalogState {
    visible: bool,
    tabs: tabs::PackageTabs,
    category: Option<Page>,
    filter: MarketFilter,
    selected: Option<(Page, String)>,
    scroll: ScrollHandle,
    pub(in crate::workspace) busy: HashSet<String>,
}

pub(in crate::workspace::workbench) fn engine_family(engine: &EngineKind) -> &str {
    match engine {
        EngineKind::MariaDb => "mysql",
        EngineKind::Valkey => "redis",
        _ => engine.id(),
    }
}

const CATEGORIES: [(Option<Page>, IconName, &str); 4] = [
    (None, IconName::Layers, "All packages · A"),
    (Some(Page::Drivers), IconName::Database, "Drivers · D"),
    (Some(Page::Extensions), IconName::Puzzle, "Extensions · E"),
    (Some(Page::Themes), IconName::Palette, "Themes · T"),
];

const FILTERS: [(MarketFilter, &str); 3] = [
    (MarketFilter::All, "All"),
    (MarketFilter::Installed, "Installed"),
    (MarketFilter::Available, "Available"),
];

struct Entry {
    page: Page,
    row: Row,
}

impl Entry {
    fn id(&self) -> &str {
        match &self.row.action {
            Choice::Driver(engine) => engine.id(),
            Choice::Theme(id) | Choice::TogglePack(id, _) => id,
            Choice::InstallPack(pack) => pack.id,
            _ => unreachable!("Only drivers, themes and snippet packs are listed"),
        }
    }

    fn matches(&self, needle: &str) -> bool {
        needle.is_empty()
            || self.row.title.to_lowercase().contains(needle)
            || self.id().to_lowercase().contains(needle)
            || self.row.detail.to_lowercase().contains(needle)
    }

    fn key(&self) -> (Page, String) {
        (self.page, self.id().to_owned())
    }

    fn source(&self) -> Option<crate::registry::Listing<'static>> {
        let slug = match &self.row.action {
            Choice::Driver(engine) => engine_family(engine),
            _ => match PACKS
                .iter()
                .find(|pack| pack.page() == self.page && pack.id == self.id())
            {
                Some(pack) if pack.page() == Page::Themes => "themes",
                Some(pack) => pack.id,
                None => return None,
            },
        };
        let id = format!("koshdb/{slug}");
        crate::registry::listings()
            .ok()?
            .into_iter()
            .find(|entry| entry.id == id)
    }
}

impl CatalogState {
    fn index(&self, items: &[Entry]) -> usize {
        self.selected
            .as_ref()
            .and_then(|(page, id)| {
                items
                    .iter()
                    .position(|item| item.page == *page && item.id() == id)
            })
            .unwrap_or_default()
    }

    fn select(&mut self, items: &[Entry], index: usize) {
        self.selected = items.get(index).map(Entry::key);
        self.scroll.scroll_to_item(index);
    }

    fn move_cursor(&mut self, key: &str, items: &[Entry]) {
        let i = self.index(items);
        let last = items.len().saturating_sub(1);
        let next = match key {
            "up" | "arrowup" => i.saturating_sub(1),
            "down" | "arrowdown" => (i + 1).min(last),
            "home" => 0,
            "end" => last,
            "pageup" => i.saturating_sub(6),
            "pagedown" => (i + 6).min(last),
            _ => return,
        };
        self.select(items, next);
    }

    fn reset_selection(&mut self) {
        self.selected = None;
        self.scroll.scroll_to_item(0);
    }
}

impl KoshWorkspace {
    pub(super) fn catalog_origin(&self, cx: &App) -> impl PartialEq + use<> {
        (
            self.catalog.category,
            self.catalog.filter,
            self.catalog.selected.clone(),
            self.catalog.tabs.active_key().cloned(),
            self.market_input.read(cx).value().to_string(),
        )
    }

    pub(in crate::workspace) fn catalog_visible(&self) -> bool {
        self.catalog.visible
    }

    pub(in crate::workspace) fn hide_catalog(&mut self) {
        self.catalog.visible = false;
    }

    pub(in crate::workspace) fn catalog_title(&self) -> &'static str {
        match self.catalog.category {
            Some(Page::Drivers) => "Drivers",
            Some(Page::Themes) => "Themes",
            Some(Page::Extensions) => "Extensions",
            _ => "Marketplace",
        }
    }

    fn catalog_items(&self, cx: &App) -> Vec<Entry> {
        let needle = self.market_input.read(cx).value().trim().to_lowercase();
        [Page::Drivers, Page::Extensions, Page::Themes]
            .into_iter()
            .filter(|page| self.catalog.category.is_none_or(|active| active == *page))
            .flat_map(|page| {
                self.market_rows(page, self.catalog.filter)
                    .into_iter()
                    .map(move |row| Entry { page, row })
            })
            .filter(|item| item.matches(&needle))
            .collect()
    }

    pub(super) fn selected_catalog_page(&self, _cx: &App) -> Option<Page> {
        if !self.catalog_visible() {
            return None;
        }
        self.catalog
            .tabs
            .active_key()
            .map(|(page, _)| *page)
            .or(self.catalog.category)
    }

    fn catalog_entry(&self, page: Page, id: &str) -> Option<Entry> {
        self.market_rows(page, MarketFilter::All)
            .into_iter()
            .map(|row| Entry { page, row })
            .find(|entry| entry.id() == id)
    }

    fn active_catalog_entry(&self) -> Option<Entry> {
        let (page, id) = self.catalog.tabs.active_key()?;
        self.catalog_entry(*page, id)
    }

    pub(in crate::workspace) fn open_installed_package(
        &mut self,
        page: Page,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_catalog(page, MarketFilter::Installed, Some(id), window, cx);
    }

    pub(in crate::workspace::workbench) fn open_catalog(
        &mut self,
        page: Page,
        filter: MarketFilter,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.is_some() {
            self.close_all_modals(window, cx);
        }
        self.market_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.catalog.category = Some(page);
        self.catalog.filter = filter;
        self.catalog.selected = id.map(|id| (page, id.to_owned()));
        self.show_sidebar(Sidebar::Marketplace, window, cx);
        self.show_catalog_item(id.is_none(), window, cx);
    }

    fn show_catalog_item(&mut self, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.catalog_items(cx);
        let i = self.catalog.index(&items);
        self.catalog.select(&items, i);
        if let Some(item) = items.get(i) {
            self.catalog.tabs.display(item, preview);
        } else {
            self.catalog.tabs.clear_focus();
        }
        self.focus_catalog_body(window, cx);
    }

    fn focus_catalog_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog.visible = true;
        self.show_section(WorkspaceSection::QueryEditor, true, window, cx);
        self.focus_handle.focus(window);
        cx.notify();
    }

    pub(in crate::workspace) fn note_driver_install(
        &mut self,
        engine: &EngineKind,
        cx: &mut Context<Self>,
    ) {
        self.refresh_extension_views(cx);
        if let Some(item) = self.catalog_entry(Page::Drivers, engine.id()) {
            self.catalog.tabs.installed(&item);
            cx.notify();
        }
    }

    pub(in crate::workspace::workbench) fn driver_ready(
        &mut self,
        engine: &EngineKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_tab = self
            .catalog
            .tabs
            .active_key()
            .is_some_and(|(page, id)| *page == Page::Drivers && id == engine.id());
        if self.catalog_visible()
            && same_tab
            && !self.has_modal_open()
            && self.focus_handle.is_focused(window)
            && self
                .dock_area
                .read(cx)
                .is_panel_active_and_open(WorkspaceSection::QueryEditor.panel_id_name(), cx)
        {
            self.reveal_installed_pack(Page::Drivers, engine.id(), window, cx);
        } else {
            // Completing a download must never steal focus from a different document.
            self.note_driver_install(engine, cx);
        }
    }

    pub(in crate::workspace::workbench) fn reveal_installed_pack(
        &mut self,
        page: Page,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_extension_views(cx);
        if let Some(item) = self.catalog_entry(page, id) {
            self.catalog.tabs.installed(&item);
        }
        self.open_catalog(page, MarketFilter::Installed, Some(id), window, cx);
    }

    pub(in crate::workspace) fn on_catalog_input(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            // A programmatic clear while opening an installed theme must
            // preserve that theme's selection, even with deferred events.
            InputEvent::Change if self.market_input.focus_handle(cx).is_focused(window) => {
                self.catalog.reset_selection();
                cx.notify();
            }
            InputEvent::PressEnter { .. } if !self.has_modal_open() => {
                // Enter in search only opens details. Approval is a separate action.
                self.show_catalog_item(false, window, cx);
            }
            _ => {}
        }
    }

    fn select_catalog_filter(
        &mut self,
        category: Option<Page>,
        filter: MarketFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog.category = category;
        self.catalog.filter = filter;
        self.catalog.reset_selection();
        self.show_catalog_item(true, window, cx);
    }

    fn move_catalog_cursor(&mut self, key: &str, cx: &mut Context<Self>) {
        let items = self.catalog_items(cx);
        self.catalog.move_cursor(key, &items);
        if self.catalog_visible()
            && let Some(item) = items.get(self.catalog.index(&items))
        {
            self.catalog.tabs.display(item, true);
        }
        cx.notify();
    }

    fn minimize_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_catalog();
        let section = if self.browsing() || self.worksheet() {
            WorkspaceSection::DataGrid
        } else {
            WorkspaceSection::QueryEditor
        };
        self.reveal_section(section, window, cx);
        cx.notify();
    }

    pub(in crate::workspace) fn catalog_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.handle_catalog_tabs(ev, window, cx) {
            return true;
        }
        if !self.catalog_visible()
            || !self.focus_handle.is_focused(window)
            || !self
                .dock_area
                .read(cx)
                .is_panel_active_and_open(WorkspaceSection::QueryEditor.panel_id_name(), cx)
        {
            return false;
        }
        let modifiers = ev.keystroke.modifiers;
        if modifiers.platform || modifiers.control || modifiers.alt || modifiers.shift {
            return false;
        }
        let key = ev.keystroke.key.as_str();
        match key {
            "up" | "down" | "home" | "end" | "pageup" | "pagedown" => {
                self.move_catalog_cursor(key, cx)
            }
            "enter" | "space" if ev.is_held => (),
            "enter" | "space" => {
                if let Some(item) = self.active_catalog_entry() {
                    if self.welcome_action(&item).is_some() {
                        self.start_catalog_action(window, cx);
                    } else {
                        self.activate_catalog_entry(item, window, cx);
                    }
                }
            }
            "a" | "d" | "e" | "t" => {
                let i = match key {
                    "d" => 1,
                    "e" => 2,
                    "t" => 3,
                    _ => 0,
                };
                self.select_catalog_filter(CATEGORIES[i].0, self.catalog.filter, window, cx);
            }
            "1" | "2" | "3" => {
                let i = match key {
                    "1" => 0,
                    "2" => 1,
                    _ => 2,
                };
                self.select_catalog_filter(self.catalog.category, FILTERS[i].0, window, cx);
            }
            "/" => self.show_sidebar(Sidebar::Marketplace, window, cx),
            "r" => self.open_sheet(Page::Sources, window, cx),
            "f" => self.install_from_picker(window, cx),
            "w" => cx.open_url("https://kosh.cc.cd/marketplace/"),
            "s" => {
                if let Some(listing) = self.active_catalog_entry().and_then(|item| item.source()) {
                    cx.open_url(&listing.source());
                }
            }
            "l" => self.open_catalog_list(window, cx),
            "x" => {
                self.close_catalog_tab(window, cx);
            }
            "u" => self.reopen_catalog_tab(window, cx),
            "backspace" if self.catalog.tabs.welcome() => {
                self.catalog.tabs.dismiss_welcome();
                cx.notify();
            }
            "escape" => self.minimize_catalog(window, cx),
            _ => return false,
        }
        true
    }

    fn open_catalog_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.selected_catalog_page(cx) {
            self.open_marketplace(page, self.catalog.filter, window, cx);
        }
    }
}

impl KoshWorkspace {
    fn entry_action(&self, item: &Entry) -> Option<&'static str> {
        match &item.row.action {
            Choice::Driver(engine) => {
                if !self.extensions.active(extension_runtime::DB_CLIENT) {
                    return Some("Show Database Client");
                }
                if self.catalog.busy.contains(engine_family(engine)) {
                    return None;
                }
                if is_builtin(engine) {
                    return Some("New connection");
                }
                let package = package(engine)?;
                Some(if package.path(self.extensions.config_dir()).exists() {
                    "Verify and connect"
                } else {
                    "Install driver"
                })
            }
            Choice::InstallPack(_) => Some("Install"),
            Choice::Theme(id) => (id != &self.prefs.active_theme_id).then_some("Apply theme"),
            Choice::TogglePack(_, enabled) => Some(if *enabled { "Enable" } else { "Disable" }),
            _ => None,
        }
    }

    fn activate_catalog_entry(&mut self, item: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.entry_action(&item).is_some() {
            self.catalog.tabs.display(&item, false);
            self.catalog.tabs.dismiss_welcome();
            self.apply_choice(item.page, item.row.title, item.row.action, window, cx);
        }
    }
}
