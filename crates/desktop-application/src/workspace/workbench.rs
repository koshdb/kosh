mod marketplace;
mod sessions;

pub(super) use marketplace::CatalogState;
use marketplace::{MarketFilter, engine_family};

use super::schema_view::{Chart, Diagram, Relationship};
use super::*;
use crate::dialog_states::{modal_backdrop, modal_card};
use crate::driver_store::package;
use crate::toast_notifications::{ToastLevel, push_simple_toast};
use database_drivers::session_manager::is_builtin;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Sessions,
    Session(Uuid),
    Disconnect(Uuid),
    Reconnect(Uuid),
    Keys,
    Drivers,
    Themes,
    Extensions,
    Sources,
    Diagram,
    Install(Uuid, bool),
    Repair(&'static EngineKind),
}

#[derive(Clone)]
enum Choice {
    Open(Page),
    Connect(Uuid),
    Edit(Uuid),
    End(Uuid),
    Reconnect(Uuid),
    Keys(&'static str),
    Driver(EngineKind),
    Theme(String),
    InstallPack(&'static marketplace::Pack),
    TogglePack(String, bool),
    Source(String),
    Cancel,
}

struct Row {
    title: String,
    detail: String,
    icon: IconName,
    action: Choice,
}

pub(super) struct Sheet {
    id: Uuid,
    pub(super) page: Page,
    selected: usize,
    filter: MarketFilter,
    rows: Vec<Row>,
    graph: Option<Chart>,
}

impl Sheet {
    fn len(&self) -> usize {
        self.graph.as_ref().map_or(self.rows.len(), |chart| chart.model.len())
    }
}

impl KoshWorkspace {
    pub(super) fn open_sheet(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if page.is_market() {
            self.open_catalog(page, MarketFilter::All, None, window, cx);
        } else {
            self.open_marketplace(page, MarketFilter::All, window, cx);
        }
    }

    pub(super) fn open_marketplace(
        &mut self,
        page: Page,
        filter: MarketFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture_previous_focus(window, cx);
        self.context_menu = None;
        let rows = match page {
            Page::Sessions => self.session_rows(),
            Page::Session(id) => self.session_actions(id),
            Page::Disconnect(id) => self.disconnect_choices(id, false),
            Page::Reconnect(id) => self.disconnect_choices(id, true),
            Page::Keys => [
                ("VS Code", "Command palette", "search_everywhere"),
                ("DataGrip", "Find action", "search_everywhere"),
                ("DBeaver", "Execute script", "run_all_query"),
                ("Kosh", "Search everywhere", "search_everywhere"),
            ]
            .into_iter()
            .map(|(name, action, id)| Row {
                title: name.into(),
                detail: format!("{action} · {}", self.keymap.preview_shortcut(name, id)),
                icon: IconName::KeyRound,
                action: Choice::Keys(name),
            })
            .collect(),
            Page::Drivers | Page::Themes | Page::Extensions => self.market_rows(page, filter),
            Page::Sources => match crate::registry::listings() {
                Ok(list) => list
                    .into_iter()
                    .map(|e| Row {
                        title: format!("{}  ·  {}", e.id, e.version),
                        detail: if e.permissions.is_empty() {
                            format!("{} · data only", e.kind)
                        } else {
                            e.permissions.join(", ")
                        },
                        icon: IconName::Link2,
                        action: Choice::Source(e.source()),
                    })
                    .collect(),
                Err(error) => {
                    self.status_notice = format!("Registry unavailable · {error}");
                    cx.notify();
                    return;
                }
            },
            Page::Diagram => Vec::new(),
            Page::Repair(engine) => vec![
                Row {
                    title: "Cancel".into(),
                    detail: "Keep the current file".into(),
                    icon: IconName::KeyRound,
                    action: Choice::Cancel,
                },
                Row {
                    title: format!("Reinstall {}", engine.display_name()),
                    detail: package(engine)
                        .map(|pkg| pkg.size_label())
                        .unwrap_or_default(),
                    icon: engine_icon(engine),
                    action: Choice::Driver(engine.clone()),
                },
            ],
            Page::Install(id, _) => {
                let Some(profile) = self.profiles.iter().find(|p| p.id == id) else {
                    return;
                };
                let engine = database_drivers::external_driver_process::package_engine(profile);
                let Some(pkg) = package(engine) else {
                    return;
                };
                vec![
                    Row {
                        title: format!("Install {}", engine.display_name()),
                        detail: if engine != &profile.engine {
                            format!("{} · Open local libSQL file", pkg.size_label())
                        } else {
                            format!("{} · Connect", pkg.size_label())
                        },
                        icon: engine_icon(engine),
                        action: Choice::Driver(engine.clone()),
                    },
                    Row {
                        title: "Cancel".into(),
                        detail: "Stay disconnected".into(),
                        icon: IconName::Close,
                        action: Choice::Cancel,
                    },
                ]
            }
        };
        let mut selected = 0;
        let graph = if page == Page::Diagram {
            self.active_connection_id
                .and_then(|id| self.catalogs.get(&id).map(|c| Diagram::new(id, c.clone())))
                .map(|model| {
                    let chart = Chart::new(model, self.active_table_context.as_ref(), window, cx);
                    selected = chart.start;
                    chart
                })
        } else {
            None
        };
        let id = Uuid::new_v4();
        self.sheet = Some(Sheet {
            id,
            graph,
            page,
            selected,
            filter,
            rows,
        });
        if page == Page::Sessions {
            self.read_session_activity(id, window, cx);
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn copy_diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = self
            .sheet
            .as_ref()
            .and_then(|s| s.graph.as_ref().map(|g| g.model.snapshot.as_ref()))
            .ok_or_else(|| anyhow::anyhow!("Connect to load a schema"))
            .and_then(database_domain::schema_dot);
        let (level, message) = match graph {
            Ok(dot) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(dot));
                (
                    ToastLevel::Success,
                    "Copied Graphviz DOT to the clipboard".into(),
                )
            }
            Err(e) => (ToastLevel::Error, e.to_string()),
        };
        push_simple_toast("diagram", level, "Schema diagram", message, window, cx);
    }

    pub(super) fn dismiss_sheet(&mut self) {
        if self.sheet.is_some() {
            self.sample_memory();
        }
        if let Some(Sheet {
            page: Page::Install(id, _),
            ..
        }) = self.sheet.take()
        {
            self.pending_operations.remove(&id);
        }
    }

    fn page_size(window: &Window, page: Page) -> usize {
        let height: f32 = window.viewport_size().height.into();
        let reserved = if page == Page::Diagram {
            365.0
        } else if page.install_from_file() {
            256.0
        } else {
            210.0
        };
        (((height.min(700.0) - reserved) / 46.0) as usize).clamp(1, 9)
    }

    pub(super) fn active_chart(&mut self) -> Option<(&mut Chart, &mut usize)> {
        let sheet = self.sheet.as_mut()?;
        Some((sheet.graph.as_mut()?, &mut sheet.selected))
    }

    pub(super) fn sheet_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((chart, selected)) = self.active_chart()
            && chart.key(selected, key, window, cx)
        {
            cx.notify();
            return;
        }
        let Some(sheet) = &mut self.sheet else { return };
        let size = Self::page_size(window, sheet.page);
        let last = sheet.len().saturating_sub(1);
        let index = sheet.selected;
        let (page, filter) = (sheet.page, sheet.filter);
        match key {
            "1" | "2" | "3" if page.is_market() => {
                let filter = match key {
                    "1" => MarketFilter::All,
                    "2" => MarketFilter::Installed,
                    _ => MarketFilter::Available,
                };
                self.open_marketplace(page, filter, window, cx);
            }
            "f" if page.install_from_file() => self.install_from_picker(window, cx),
            "w" if page.is_market() => cx.open_url("https://kosh.cc.cd/marketplace/"),
            "p" if page == Page::Sources => {
                cx.open_url("https://github.com/koshdb/registry/blob/main/CONTRIBUTING.md")
            }
            "down" | "tab" => sheet.selected = if index == last { 0 } else { index + 1 },
            "up" | "backtab" => sheet.selected = if index == 0 { last } else { index - 1 },
            "backspace" | "left"
                if matches!(
                    sheet.page,
                    Page::Session(_) | Page::Disconnect(_) | Page::Reconnect(_)
                ) =>
            {
                self.open_sheet(Page::Sessions, window, cx);
            }
            "right" | "pagedown" => sheet.selected = (index + size).min(last),
            "left" | "pageup" => sheet.selected = index.saturating_sub(size),
            "home" => sheet.selected = 0,
            "end" => sheet.selected = last,
            "enter" | "space" if sheet.page == Page::Diagram => {
                self.show_relation_ddl(false, window, cx)
            }
            "r" if sheet.page == Page::Sessions => self.refresh_sessions(window, cx),
            "r" if sheet.page == Page::Diagram => self.show_relation_ddl(true, window, cx),
            "enter" | "space" => self.choose_sheet_row(index, window, cx),
            "escape" => self.close_all_modals(window, cx),
            "c" if sheet.page == Page::Diagram => self.copy_diagram(window, cx),
            "r" if matches!(sheet.page, Page::Drivers | Page::Themes | Page::Extensions) => {
                self.open_sheet(Page::Sources, window, cx)
            }
            "e" if matches!(sheet.page, Page::Drivers | Page::Themes | Page::Sources) => {
                self.open_marketplace(Page::Extensions, filter, window, cx)
            }
            "t" if matches!(sheet.page, Page::Drivers | Page::Extensions | Page::Sources) => {
                self.open_marketplace(Page::Themes, filter, window, cx)
            }
            "d" if matches!(sheet.page, Page::Themes | Page::Extensions | Page::Sources) => {
                self.open_marketplace(Page::Drivers, filter, window, cx)
            }
            _ => {}
        }
        cx.notify();
    }

    fn choose_sheet_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.as_ref() else {
            return;
        };
        let Some(row) = sheet.rows.get(index) else {
            return;
        };
        let page = sheet.page;
        let row_title = row.title.clone();
        let action = row.action.clone();
        if let Choice::Open(next) = action {
            self.open_sheet(next, window, cx);
            return;
        }
        if !matches!(action, Choice::Cancel) {
            self.sheet = None;
        }
        self.close_all_modals(window, cx);
        self.apply_choice(page, row_title, action, window, cx);
    }

    fn apply_choice(
        &mut self,
        page: Page,
        row_title: String,
        action: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Choice::Open(_) => unreachable!(),
            Choice::Edit(id) => self.open_edit_connection_modal(id, window, cx),
            Choice::Connect(id) => self.connect_profile(id, false, window, cx),
            Choice::End(id) => self.end_session(id, window, cx),
            Choice::Reconnect(id) => self.reconnect_session(id, window, cx),
            Choice::InstallPack(pack) => match pack.install(&self.extensions) {
                Ok(()) => {
                    self.sync_completion_context();
                    self.status_notice = format!("{} installed", row_title);
                    self.reveal_installed_pack(page, pack.id, window, cx);
                }
                Err(error) => self.status_notice = format!("{row_title} · {error:#}"),
            },
            Choice::TogglePack(id, enabled) => {
                if !self.may_toggle(&id, enabled, cx) {
                    return;
                }
                match self.extensions.set_extension_enabled(&id, enabled) {
                    Ok(()) => {
                        self.sync_completion_context();
                        self.refresh_extension_views(cx);
                        self.status_notice = format!(
                            "{} {}",
                            row_title,
                            if enabled { "enabled" } else { "disabled" }
                        );
                        if page == Page::Themes && enabled {
                            self.choose_installed_theme(&id, window, cx);
                        }
                    }
                    Err(error) => self.status_notice = format!("{row_title} · {error:#}"),
                }
            }
            Choice::Keys(name) => {
                self.keymap.apply_preset(name);
                self.sync_keymap(cx);
                self.status_notice = format!("{name} shortcuts · Edit in Settings");
            }
            Choice::Theme(id) => self.select_theme(&id, window, cx),
            Choice::Driver(engine) => {
                if !self.require_db_extension(window, cx) {
                    return;
                }
                if let Page::Install(id, run) = page {
                    self.connect_with_consent(id, run, true, window, cx);
                } else if let Some(pkg) = package(&engine) {
                    let client = match self.extensions.acquire_database_client() {
                        Ok(file) => file,
                        Err(error) => {
                            self.status_notice = format!("{error:#}");
                            cx.notify();
                            return;
                        }
                    };
                    let family = engine_family(&engine).to_owned();
                    if !self.catalog.busy.insert(family.clone()) {
                        return;
                    }
                    let root = self.extensions.config_dir().to_owned();
                    let manager = self.manager.clone();
                    let name = engine.display_name().to_owned();
                    let repair = matches!(page, Page::Repair(_));
                    let verify = !repair && pkg.path(&root).exists();
                    let action = if verify { "Verifying" } else { "Downloading" };
                    self.status_notice = format!("{action} {name}…");
                    self.spawn_workspace_task(window, cx, async move |this, cx| {
                        let selected = engine.clone();
                        let result = run_on_tokio(manager.runtime(), async move {
                            let _client = client;
                            if repair {
                                pkg.repair(&root).await?;
                            }
                            pkg.prepare(&root, &engine, !verify && !repair).await
                        })
                        .await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.catalog.busy.remove(&family);
                            let (level, msg) = match result {
                                Ok(_) if verify => {
                                    if !this.has_modal_open() {
                                        this.open_connection_modal_focused(window, cx);
                                        if let Some(m) = this.connection_modal.as_mut() {
                                            m.select_engine(selected, window, cx);
                                        }
                                    }
                                    (ToastLevel::Success, format!("{name} verified"))
                                }
                                Ok(_) => {
                                    this.driver_ready(&selected, window, cx);
                                    (ToastLevel::Success, format!("{name} installed"))
                                }
                                Err(e) => {
                                    if verify
                                        && !this.has_modal_open()
                                        && let Some(engine) = EngineKind::all_builtin()
                                            .iter()
                                            .find(|e| **e == selected)
                                    {
                                        this.open_sheet(Page::Repair(engine), window, cx);
                                    }
                                    (ToastLevel::Error, format!("{name} · {e:#}"))
                                }
                            };
                            this.status_notice = msg.clone();
                            push_simple_toast("driver-install", level, "Drivers", msg, window, cx);
                            cx.notify();
                        });
                    })
                    .detach();
                } else if is_builtin(&engine) {
                    self.open_connection_modal_focused(window, cx);
                    if let Some(m) = self.connection_modal.as_mut() {
                        m.select_engine(engine, window, cx);
                    }
                } else {
                    self.status_notice =
                        format!("{} is unavailable in this build", engine.display_name());
                }
            }
            Choice::Source(url) => cx.open_url(&url),
            Choice::Cancel => {}
        }
        cx.notify();
    }

    fn show_relation_ddl(&mut self, target: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &self.sheet else { return };
        let Some(graph) = sheet.graph.as_ref().map(|chart| &chart.model) else { return };
        let Some(link) = graph.get(sheet.selected) else {
            return;
        };
        let table = if target {
            let Some(t) = link.target() else { return };
            t
        } else {
            link.table
        };
        let Some(profile) = self.profiles.iter().find(|p| p.id == graph.connection) else {
            return;
        };
        let ddl = table
            .ddl
            .clone()
            .unwrap_or_else(|| database_domain::synthesize_table_ddl(&profile.engine, table));
        self.close_all_modals(window, cx);
        // The diagram overrides the DDL for the current tab until its context changes.
        self.last_synced_ddl_key = self
            .tabs
            .get(self.active_tab_idx)
            .and_then(|tab| tab.table_context.clone())
            .or_else(|| self.active_table_context.clone());
        self.ddl_editor
            .update(cx, |e, cx| e.set_value(ddl, window, cx));
        self.reveal_section(WorkspaceSection::Ddl, window, cx);
    }

    fn relationship_preview(
        &self,
        link: Relationship<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = &self.theme;
        let node =
            |label: String,
             table: Option<&database_domain::TableInfo>,
             key: Option<&str>,
             target: bool| {
                let mut card = v_flex()
                    .flex_1()
                    .min_w_0()
                    .rounded(r_md(cx))
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .bg(theme.bg_surface)
                    .child(
                        h_flex()
                            .bg(theme.bg_header)
                            .h(px(30.))
                            .px_2()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::new(IconName::Table2)
                                    .size(px(14.))
                                    .text_color(theme.accent),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(label),
                            ),
                    );
                if let Some(table) = table {
                    let focus = key.and_then(|name| table.columns.iter().find(|c| c.name == name));
                    let others = table
                        .columns
                        .iter()
                        .filter(|c| Some(c.name.as_str()) != key);
                    for col in focus.into_iter().chain(others).take(3) {
                        let selected = Some(col.name.as_str()) == key;
                        let kind = if col.is_primary_key {
                            "PK"
                        } else if selected && !target {
                            "FK"
                        } else {
                            ""
                        };
                        card = card.child(
                            h_flex()
                                .gap_2()
                                .h(px(21.))
                                .px_2()
                                .text_xs()
                                .items_center()
                                .when(selected, |r| r.bg(theme.accent.opacity(0.12)))
                                .child(div().w(px(19.)).text_color(theme.accent).child(kind))
                                .child(div().flex_1().truncate().child(col.name.clone()))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_color(theme.text_muted)
                                        .child(col.data_type.clone()),
                                ),
                        );
                    }
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(theme.text_secondary)
                            .px_2()
                            .py_1()
                            .child(format!(
                                "{} columns · {}",
                                table.columns.len(),
                                if target {
                                    "Referenced DDL · R"
                                } else {
                                    "Open DDL · Enter"
                                }
                            )),
                    );
                } else {
                    card = card.child(div().text_xs().p_2().child("Table outside loaded schema"));
                }
                card.id(("schema-node", usize::from(target)))
                    .when(table.is_some(), |el| {
                        el.cursor_pointer()
                            .hover(|s| s.border_color(theme.accent))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.show_relation_ddl(target, w, cx)
                            }))
                    })
            };
        let mut preview = h_flex().items_center().gap_2().child(node(
            link.source_label(),
            Some(link.table),
            link.key.map(|k| k.column.as_str()),
            false,
        ));
        if let Some(key) = link.key {
            preview = preview
                .child(
                    Icon::new(IconName::ArrowRight)
                        .size(px(22.))
                        .text_color(theme.accent),
                )
                .child(node(
                    link.target_label(key),
                    link.target(),
                    Some(&key.ref_column),
                    true,
                ));
        }
        preview
    }

    pub(super) fn render_sheet(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = &self.theme;
        let sheet = self.sheet.as_ref().unwrap();
        if let Some(chart) = &sheet.graph
            && !chart.list
            && chart.model.len() > 0
        {
            return chart.render(theme, sheet.selected, window, cx);
        }
        let (title, message) = match sheet.page {
            Page::Sessions => (
                "Connection sessions",
                "Tabs on the same profile share a session. Disconnect a profile to free its slot, even after an idle connection closes.",
            ),
            Page::Session(id) => (
                self.session_name(id),
                "Choose an action for this profile. Opening this view sends no queries.",
            ),
            Page::Disconnect(id) => (
                self.session_name(id),
                "Disconnect this session? Uncommitted changes can roll back and temporary tables will be lost. Your SQL tabs stay open.",
            ),
            Page::Reconnect(id) => (
                self.session_name(id),
                "Reconnect all tabs? Uncommitted transactions can roll back and temporary tables will be lost. Kosh will not rerun your SQL.",
            ),
            Page::Keys => (
                "Choose a keyboard layout",
                "Start with a familiar set of shortcuts. Your manual changes are preserved.",
            ),
            Page::Drivers => (
                "Marketplace  /  Drivers",
                "Native drivers run with your permissions. Files must match this Kosh version and platform.",
            ),
            Page::Extensions => (
                "Marketplace  /  Extensions",
                "Install SQL completions offline or choose a verified extension.toml file. No database access is required.",
            ),
            Page::Themes => (
                "Marketplace  /  Themes",
                "Choose a theme to apply. Installing a new theme leaves your current colors unchanged.",
            ),
            Page::Sources => (
                "Registry  /  Source code",
                "Select a listing to open its exact GitHub revision. Permissions are declared by the publisher. Opening source installs nothing.",
            ),
            Page::Diagram => (
                "Schema diagram",
                "Select a table or relationship below. Open a table card to inspect its DDL.",
            ),
            Page::Repair(_) => (
                "Driver verification failed",
                "Replace this driver with a verified download or select a matching file from the official release?",
            ),
            Page::Install(..) => (
                "Install driver and connect?",
                "This official GitHub release runs with your permissions and receives this connection’s credentials. Kosh verifies the download first.",
            ),
        };
        let size = Self::page_size(window, sheet.page);
        let start = sheet.selected / size * size;
        let count = sheet.len();
        let diagram = sheet.page == Page::Diagram;
        let mut content = v_flex()
            .gap_2()
            .min_h_0()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::BOLD)
                            .min_w_0()
                            .truncate()
                            .child(title.to_owned()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .when(sheet.page == Page::Sessions, |el| {
                                el.child(
                                    Button::new("session-refresh")
                                        .outline()
                                        .xsmall()
                                        .label("Refresh · R")
                                        .on_click(cx.listener(|this, _, w, cx| {
                                            this.refresh_sessions(w, cx)
                                        })),
                                )
                            })
                            .when(diagram && count > 0, |el| {
                                el.child(
                                    Button::new("diagram-map")
                                        .outline()
                                        .xsmall()
                                        .icon(IconName::Map)
                                        .label("Map · L")
                                        .on_click(cx.listener(|this, _, w, cx| this.sheet_key("l", w, cx))),
                                )
                            })
                            .when(diagram, |el| {
                                el.child(
                                    Button::new("copy-dot")
                                        .outline()
                                        .xsmall()
                                        .icon(IconName::Copy)
                                        .label("Copy DOT · C")
                                        .on_click(
                                            cx.listener(|this, _, w, cx| this.copy_diagram(w, cx)),
                                        ),
                                )
                            })
                            .child(
                                Button::new("sheet-close")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .tooltip("Close · Esc")
                                    .on_click(
                                        cx.listener(|this, _, w, cx| this.close_all_modals(w, cx)),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(message),
            );
        if sheet.page.install_from_file() {
            let mut tools = h_flex().items_center().gap_1().flex_wrap();
            if sheet.page.is_market() {
                for (filter, label) in [
                    (MarketFilter::All, "All · 1"),
                    (MarketFilter::Installed, "Installed · 2"),
                    (MarketFilter::Available, "Available · 3"),
                ] {
                    let page = sheet.page;
                    let button = Button::new(label).xsmall().label(label);
                    tools = tools.child(
                        (if sheet.filter == filter {
                            button.primary()
                        } else {
                            button.ghost()
                        })
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.open_marketplace(page, filter, w, cx)
                        })),
                    );
                }
                tools = tools.child(div().flex_1()).child(
                    Button::new("marketplace-web")
                        .ghost()
                        .xsmall()
                        .label("Downloads · W")
                        .on_click(|_, _, cx| cx.open_url("https://kosh.cc.cd/marketplace/")),
                );
            }
            content = content.child(
                tools.child(
                    Button::new("marketplace-file")
                        .outline()
                        .xsmall()
                        .label("From file · F")
                        .on_click(cx.listener(|this, _, w, cx| this.install_from_picker(w, cx))),
                ),
            );
        } else if sheet.page == Page::Sources {
            content = content.child(
                Button::new("marketplace-register")
                    .outline()
                    .xsmall()
                    .label("Register a package · P")
                    .on_click(|_, _, cx| {
                        cx.open_url("https://github.com/koshdb/registry/blob/main/CONTRIBUTING.md")
                    }),
            );
        }
        if count == 0 {
            content = content.child(div().py_4().text_sm().child(
                if sheet.page == Page::Sessions {
                    "No profiles yet. Save a connection to manage it here."
                } else if sheet.page.is_market() {
                    "No packages in this view. Select All to see the full catalog."
                } else {
                    "No tables loaded. Connect or refresh the schema."
                },
            ));
        }
        if let Some(graph) = &sheet.graph
            && let Some(link) = graph.model.get(sheet.selected)
        {
            content = content.child(self.relationship_preview(link, cx));
        }
        for i in start..(start + size).min(count) {
            let (title, detail, icon, linked) =
                if let Some(link) = sheet.graph.as_ref().and_then(|g| g.model.get(i)) {
                    if let Some(fk) = link.key {
                        (
                            format!("{} · {}", link.source_label(), fk.column),
                            format!("{} · {}", link.target_label(fk), fk.ref_column),
                            IconName::Link2,
                            true,
                        )
                    } else {
                        (
                            link.source_label(),
                            format!("{} columns", link.table.columns.len()),
                            IconName::Table2,
                            false,
                        )
                    }
                } else {
                    let row = &sheet.rows[i];
                    (
                        row.title.clone(),
                        row.detail.clone(),
                        row.icon.clone(),
                        false,
                    )
                };
            let selected = i == sheet.selected;
            let tone = if matches!(
                sheet.rows.get(i).map(|r| &r.action),
                Some(Choice::End(_) | Choice::Reconnect(_))
            ) {
                theme.danger
            } else {
                theme.accent
            };
            content = content.child(
                h_flex()
                    .id(("choice", i))
                    .h(px(36.))
                    .px_2()
                    .gap_2()
                    .rounded(r_md(cx))
                    .bg(if selected {
                        theme.accent.opacity(0.12)
                    } else {
                        theme.bg_surface
                    })
                    .border_1()
                    .border_color(if selected { theme.accent } else { theme.border })
                    .hover(|s| s.border_color(theme.accent))
                    .cursor_pointer()
                    .child(Icon::new(icon).size(px(15.)).text_color(tone))
                    .child(div().text_sm().flex_1().min_w_0().truncate().child(title))
                    .when(linked, |c| {
                        c.child(
                            Icon::new(IconName::ArrowRight)
                                .size(px(15.))
                                .text_color(theme.accent),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .min_w_0()
                            .truncate()
                            .when(diagram, |el| el.flex_1())
                            .text_color(theme.text_secondary)
                            .child(detail),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if diagram {
                            if let Some(sheet) = &mut this.sheet {
                                sheet.selected = i;
                                cx.notify();
                            }
                        } else {
                            this.choose_sheet_row(i, w, cx);
                        }
                    })),
            );
        }
        content = content.child(
            h_flex()
                .gap_1()
                .items_center()
                .text_xs()
                .text_color(theme.text_muted)
                .when(
                    matches!(
                        sheet.page,
                        Page::Drivers | Page::Themes | Page::Extensions | Page::Sources
                    ),
                    |el| {
                        el.children(
                            [
                                (Page::Drivers, "Drivers · D"),
                                (Page::Extensions, "Extensions · E"),
                                (Page::Themes, "Themes · T"),
                                (Page::Sources, "Registry · R"),
                            ]
                            .into_iter()
                            .filter(|(page, _)| *page != sheet.page)
                            .map(|(page, label)| {
                                Button::new(label).outline().xsmall().label(label).on_click(
                                    cx.listener({
                                        let filter = sheet.filter;
                                        move |this, _, w, cx| {
                                            this.open_marketplace(page, filter, w, cx)
                                        }
                                    }),
                                )
                            }),
                        )
                    },
                )
                .child(div().flex_1().truncate().child(
                    if sheet.graph.as_ref().is_some_and(|g| g.model.truncated) {
                        "Showing the first 8,192 entries"
                    } else {
                        "↑ ↓  Select     ↵  Open     Esc  Close"
                    },
                ))
                .when(count > size, |el| {
                    el.child(
                        Button::new("sheet-back")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ChevronLeft)
                            .on_click(cx.listener(|this, _, w, cx| this.sheet_key("left", w, cx))),
                    )
                    .child(format!("{} / {}", start / size + 1, count.div_ceil(size)))
                    .child(
                        Button::new("sheet-next")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ChevronRight)
                            .on_click(cx.listener(|this, _, w, cx| this.sheet_key("right", w, cx))),
                    )
                }),
        );
        modal_backdrop(
            cx.listener(|this, _, w, cx| this.close_all_modals(w, cx)),
            modal_card(
                theme.bg_modal,
                theme.border,
                if diagram || sheet.page == Page::Sources {
                    760.
                } else {
                    584.
                },
                content,
            ),
        ).into_any_element()
    }
}
