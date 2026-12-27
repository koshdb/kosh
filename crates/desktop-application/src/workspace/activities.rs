//! Snapshot the available actions at startup and on package changes. Rendering
//! the activity bar must never probe driver paths or open a database.
use super::*;
use extension_runtime::{ActivityIcon, DB_CLIENT, MCP, ShellAction};
use gpui::{ClipboardItem, KeyDownEvent};
use ui_components::Selectable as _;

pub(super) struct View {
    id: String,
    owner: String,
    title: String,
    icon: IconName,
    entries: Vec<(String, Action)>,
}

#[derive(Clone)]
enum Action {
    Command(ShellAction),
    Connect(EngineKind),
    Package(&'static str),
}

fn icon(name: ActivityIcon) -> IconName {
    match name {
        ActivityIcon::Database => IconName::Database,
        ActivityIcon::Table => IconName::Table2,
        ActivityIcon::Terminal => IconName::SquareTerminal,
        ActivityIcon::Folder => IconName::FolderOpen,
        ActivityIcon::Layers => IconName::Layers,
        ActivityIcon::Puzzle => IconName::Puzzle,
        ActivityIcon::Palette => IconName::Palette,
        ActivityIcon::Settings => IconName::Settings,
        ActivityIcon::History => IconName::Clock,
        ActivityIcon::Search => IconName::Search,
    }
}

pub(super) struct Visibility {
    pub key: String,
    pub title: String,
    pub owner: String,
}

pub(super) fn views(host: &ExtensionHost, prefs: &UiPreferences) -> (Vec<View>, Vec<Visibility>) {
    let mut views = Vec::new();
    for ext in host
        .loaded_extensions()
        .into_iter()
        .filter(|e| e.status == "Active")
    {
        let m = ext.manifest;
        for activity in m.contributes.activities {
            views.push(View {
                id: activity.id,
                owner: m.id.clone(),
                title: activity.name,
                icon: icon(activity.icon),
                entries: activity
                    .items
                    .into_iter()
                    .map(|i| (i.label, Action::Command(i.action)))
                    .collect(),
            });
        }
    }
    if host.active(DB_CLIENT) {
        for e in EngineKind::all_builtin() {
            if matches!(e, EngineKind::MariaDb | EngineKind::Valkey) {
                continue;
            }
            if !database_drivers::session_manager::is_builtin(e)
                && !crate::driver_store::package(e)
                    .is_some_and(|pkg| pkg.path(host.config_dir()).is_file())
            {
                continue;
            }
            let mut entries = vec![("New connection".into(), Action::Connect(e.clone()))];
            match e {
                EngineKind::S3 => {
                    entries.push(("Browse files".into(), Action::Command(ShellAction::Files)))
                }
                EngineKind::MySql => entries.push((
                    "New MariaDB connection".into(),
                    Action::Connect(EngineKind::MariaDb),
                )),
                EngineKind::Redis => entries.push((
                    "New Valkey connection".into(),
                    Action::Connect(EngineKind::Valkey),
                )),
                _ => {}
            }
            entries.push(("Driver details".into(), Action::Package(e.id())));
            views.push(View {
                id: format!("driver.{}", e.id()),
                owner: DB_CLIENT.into(),
                title: e.display_name().into(),
                icon: engine_icon(e),
                entries,
            });
        }
    }
    let mut settings = Vec::with_capacity(views.len());
    views.retain(|view| {
        let key = format!("{}/{}", view.owner, view.id);
        let visible = !prefs.hidden_activities.contains(&key);
        settings.push(Visibility {
            key,
            title: view.title.clone(),
            owner: view.owner.clone(),
        });
        visible
    });
    (views, settings)
}

impl KoshWorkspace {
    pub(super) fn may_toggle(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) -> bool {
        if !enabled
            && self.profiles.iter().any(|p| {
                let EngineKind::External(driver) = &p.engine else {
                    return false;
                };
                (self.manager.is_connected(p.id)
                    || self.connecting_ids.contains_key(&p.id)
                    || self.closing_ids.contains(&p.id))
                    && self
                        .extensions
                        .driver_packages(driver)
                        .is_some_and(|(package, host)| id == package || id == host)
            })
        {
            self.status_notice = "Disconnect sessions using this package first.".into();
            cx.notify();
            return false;
        }
        if id == DB_CLIENT && !enabled {
            // A worker may have terminated without an explicit disconnect.
            self.database_client_users.retain(|id, _| self.manager.is_connected(*id));
        }
        if id == DB_CLIENT
            && !enabled
            && (self.manager.active_connection_count() > 0
                || !self.connecting_ids.is_empty()
                || !self.closing_ids.is_empty()
                || !self.catalog.busy.is_empty())
        {
            self.status_notice = "Disconnect all sessions and finish driver installs before disabling Database Client.".into();
            cx.notify();
            return false;
        }
        true
    }

    pub(super) fn driver_available(&self, id: Option<Uuid>) -> bool {
        match self
            .profiles
            .iter()
            .find(|p| Some(p.id) == id)
            .map(|p| &p.engine)
        {
            Some(EngineKind::External(driver)) => self.extensions.driver_packages(driver).is_some(),
            _ => self.extensions.active(DB_CLIENT),
        }
    }

    pub(super) fn require_profile_driver(
        &mut self,
        id: Option<Uuid>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.driver_available(id) {
            return true;
        }
        if self
            .profiles
            .iter()
            .any(|p| Some(p.id) == id && matches!(p.engine, EngineKind::External(_)))
        {
            self.status_notice = "Enable the installed driver and its host extension first.".into();
            self.open_sheet(Page::Extensions, w, cx);
            return false;
        }
        self.require_db_extension(w, cx)
    }

    pub(super) fn require_db_extension(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.extensions.active(DB_CLIENT) {
            return true;
        }
        self.status_notice = "Enable Database Client to use this driver.".into();
        self.open_installed_package(Page::Extensions, DB_CLIENT, window, cx);
        false
    }

    pub(super) fn refresh_extension_views(&mut self, cx: &mut Context<Self>) {
        let (next, settings) = views(&self.extensions, &self.prefs);
        self.activity_settings = settings;
        if let Sidebar::Activity(i) = self.sidebar {
            let index = self.activities.get(i).and_then(|previous| {
                next.iter()
                    .position(|v| v.owner == previous.owner && v.id == previous.id)
            });
            self.sidebar = match index {
                Some(index) => {
                    self.activity_cursor = self
                        .activity_cursor
                        .min(next[index].entries.len().saturating_sub(1));
                    Sidebar::Activity(index)
                }
                None => Sidebar::Marketplace,
            };
        } else if self.sidebar == Sidebar::Explorer && !self.extensions.active(DB_CLIENT) {
            self.sidebar = Sidebar::Marketplace;
        }
        self.activities = next;
        self.manager
            .replace_external_drivers(self.extensions.external_drivers());
        self.invalidate_sidebar(cx);
        cx.notify();
    }

    pub(super) fn invalidate_sidebar(&self, cx: &mut Context<Self>) {
        if let Some(panel) = self
            .dock_panels
            .get(WorkspaceSection::Explorer.panel_id_name())
        {
            App::notify(cx, panel.view().entity_id());
        }
    }

    pub(super) fn rail_items(&self) -> impl Iterator<Item = (usize, &str, IconName)> {
        self.activities
            .iter()
            .enumerate()
            .map(|(i, v)| (i, v.title.as_str(), v.icon.clone()))
    }

    pub(super) fn activity_title(&self, i: usize) -> &str {
        self.activities
            .get(i)
            .map_or("Extensions", |v| v.title.as_str())
    }

    pub(super) fn activity_panel(&self, i: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(view) = self.activities.get(i) else {
            return self.packages_panel(cx).into_any_element();
        };
        let t = &self.theme;
        let mut body = v_flex()
            .id("activity-menu")
            .size_full()
            .overflow_y_scroll()
            .px_1()
            .gap_1()
            .track_focus(&self.activity_focus)
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(t.text_muted)
                    .child(view.owner.clone()),
            );
        for (index, (label, action)) in view.entries.iter().enumerate() {
            let symbol = match action {
                Action::Connect(_) => IconName::Plus,
                Action::Package(_) => IconName::Puzzle,
                Action::Command(cmd) => match cmd {
                    ShellAction::Table => IconName::Table2,
                    ShellAction::Worksheet => IconName::PanelBottom,
                    ShellAction::Query | ShellAction::McpConfig => IconName::SquareTerminal,
                    ShellAction::History => IconName::Clock,
                    ShellAction::Explorer | ShellAction::Drivers => IconName::Database,
                    ShellAction::Projects | ShellAction::Files => IconName::FolderOpen,
                    ShellAction::Extensions => IconName::Puzzle,
                    ShellAction::Themes => IconName::Palette,
                    ShellAction::Settings | ShellAction::Keys => IconName::Settings,
                    ShellAction::QuickOpen => IconName::Search,
                    _ => IconName::Layers,
                },
            };
            body = body.child(
                Button::new(("activity-item", index))
                    .ghost()
                    .small()
                    .w_full()
                    .justify_start()
                    .icon(symbol)
                    .label(label.clone())
                    .tooltip(label.clone())
                    .when(self.activity_cursor == index, |b| b.selected(true))
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.run_activity(i, index, w, cx)),
                    ),
            );
        }
        v_flex()
            .size_full()
            .child(self.sidebar_header(&view.title, cx))
            .child(body)
            .child(
                div()
                    .text_xs()
                    .text_color(t.text_muted)
                    .px_2()
                    .py_1()
                    .child("↑ ↓ Select    ↵ Open    ← → Switch"),
            )
            .into_any_element()
    }

    pub(super) fn activity_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.activity_focus.is_focused(w) || event.keystroke.modifiers.modified() {
            return false;
        }
        let Sidebar::Activity(i) = self.sidebar else {
            return false;
        };
        let Some(view) = self.activities.get(i) else {
            return false;
        };
        let last = view.entries.len().saturating_sub(1);
        match event.keystroke.key.as_str() {
            "up" => self.activity_cursor = self.activity_cursor.saturating_sub(1),
            "down" => self.activity_cursor = (self.activity_cursor + 1).min(last),
            "home" => self.activity_cursor = 0,
            "end" => self.activity_cursor = last,
            "left" => self.show_sidebar(
                Sidebar::Activity((i + self.activities.len() - 1) % self.activities.len()),
                w,
                cx,
            ),
            "right" => self.show_sidebar(Sidebar::Activity((i + 1) % self.activities.len()), w, cx),
            "enter" | "space" => self.run_activity(i, self.activity_cursor, w, cx),
            "escape" => self.show_sidebar(Sidebar::Explorer, w, cx),
            _ => return false,
        }
        self.invalidate_sidebar(cx);
        cx.notify();
        true
    }

    fn run_activity(&mut self, i: usize, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some((_, action)) = self
            .activities
            .get(i)
            .and_then(|v| v.entries.get(index))
            .cloned()
        else {
            return;
        };
        self.activity_cursor = index;
        use ShellAction::*;
        match action {
            Action::Connect(engine) => {
                if !self.require_db_extension(w, cx) {
                    return;
                }
                self.open_connection_modal_focused(w, cx);
                if let Some(modal) = self.connection_modal.as_mut() {
                    modal.select_engine(engine, w, cx);
                }
            }
            Action::Package(id) => self.open_installed_package(Page::Drivers, id, w, cx),
            Action::Command(cmd) => match cmd {
                Explorer => self.show_sidebar(Sidebar::Explorer, w, cx),
                Projects => self.show_sidebar(Sidebar::Projects, w, cx),
                Query => self.show_table(false, w, cx),
                Table => self.show_table(true, w, cx),
                Worksheet => self.show_worksheet(w, cx),
                Sessions => self.open_sheet(Page::Sessions, w, cx),
                Files => self.show_files(w, cx),
                History => self.reveal_section(WorkspaceSection::History, w, cx),
                Diagram => self.open_sheet(Page::Diagram, w, cx),
                Drivers => self.open_sheet(Page::Drivers, w, cx),
                Themes => self.open_sheet(Page::Themes, w, cx),
                Extensions => self.open_sheet(Page::Extensions, w, cx),
                Keys => self.open_sheet(Page::Keys, w, cx),
                Settings => self.reveal_section(WorkspaceSection::Customize, w, cx),
                QuickOpen => self.open_search_with_mode(SearchMode::QuickOpen, w, cx),
                McpConfig => {
                    if !self.extensions.active(MCP) {
                        self.open_installed_package(Page::Extensions, MCP, w, cx);
                        return;
                    }
                    match std::env::current_exe() {
                        Ok(file) => {
                            let config =
                                mcp_config(&file, std::env::var("FLATPAK_ID").ok().as_deref());
                            cx.write_to_clipboard(ClipboardItem::new_string(config.to_string()));
                            self.status_notice =
                                "Copied the local MCP server configuration.".into();
                        }
                        Err(err) => self.status_notice = format!("Cannot locate Kosh. {err}"),
                    }
                }
            },
        }
        cx.notify();
    }
}

fn mcp_config(executable: &std::path::Path, flatpak_id: Option<&str>) -> serde_json::Value {
    let launch = if flatpak_id == Some("cd.cc.kosh.Kosh") {
        serde_json::json!({"command":"flatpak","args":["run","cd.cc.kosh.Kosh","--stdio"]})
    } else {
        serde_json::json!({"command":executable.to_string_lossy(),"args":["--stdio"]})
    };
    serde_json::json!({"mcpServers":{"kosh":launch}})
}

#[cfg(test)]
mod tests {
    use super::mcp_config;

    #[test]
    fn host_launch_uses_a_fixed_flatpak_id_or_the_native_path() {
        let path = std::path::Path::new("/app/bin/kosh");
        let packaged = mcp_config(path, Some("cd.cc.kosh.Kosh"));
        assert_eq!(packaged["mcpServers"]["kosh"]["command"], "flatpak");
        assert_eq!(
            packaged["mcpServers"]["kosh"]["args"],
            serde_json::json!(["run", "cd.cc.kosh.Kosh", "--stdio"])
        );
        for id in [None, Some("other.app")] {
            assert_eq!(
                mcp_config(path, id)["mcpServers"]["kosh"]["command"],
                "/app/bin/kosh"
            );
        }
    }
}
