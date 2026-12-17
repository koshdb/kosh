use super::*;
use crate::dialog_states::{modal_backdrop, modal_card};
use crate::driver_store::package;
use crate::toast_notifications::{ToastLevel, push_simple_toast};
use database_drivers::session_manager::is_builtin;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Keys,
    Drivers,
    Themes,
    Extensions,
    Diagram,
    Install(Uuid, bool),
}

#[derive(Clone)]
enum Choice {
    Keys(&'static str),
    Driver(EngineKind),
    Theme(String),
    Snippets(Option<bool>),
    Table(Uuid, String, String),
    Cancel,
}

struct Row {
    title: String,
    detail: String,
    icon: IconName,
    action: Choice,
}

pub(super) struct Sheet {
    page: Page,
    selected: usize,
    rows: Vec<Row>,
}

fn relationships(catalog: &CatalogSnapshot, id: Uuid) -> Vec<Row> {
    let mut rows = Vec::new();
    for database in &catalog.databases {
        for schema in &database.schemas {
            for table in &schema.tables {
                for fk in &table.foreign_keys {
                    let target = fk.ref_schema.as_deref().unwrap_or(&schema.name);
                    let qualify = |s: &str, t: &str| {
                        if s.is_empty() {
                            t.into()
                        } else {
                            format!("{s}.{t}")
                        }
                    };
                    rows.push(Row {
                        title: format!("{} · {}", qualify(&schema.name, &table.name), fk.column),
                        detail: format!("{} · {}", qualify(target, &fk.ref_table), fk.ref_column),
                        icon: IconName::Link2,
                        action: Choice::Table(id, schema.name.clone(), table.name.clone()),
                    });
                }
            }
        }
    }
    rows
}

impl KoshWorkspace {
    pub(super) fn open_sheet(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.capture_previous_focus(window, cx);
        self.context_menu = None;
        let root = self.extensions.config_dir();
        let rows = match page {
            Page::Keys => [
                ("VS Code", "Command palette · Shift + Mod + P"),
                ("DataGrip", "Find action · Shift + Mod + A"),
                ("DBeaver", "Execute script · Alt + X"),
                ("Kosh", "Search everywhere · Mod + K"),
            ]
            .into_iter()
            .map(|(name, detail)| Row {
                title: name.into(),
                detail: detail.into(),
                icon: IconName::KeyRound,
                action: Choice::Keys(name),
            })
            .collect(),
            Page::Drivers => EngineKind::all_builtin()
                .iter()
                .map(|engine| {
                    let detail = if is_builtin(engine) {
                        "Included · New connection".into()
                    } else if let Some(pkg) = package(engine) {
                        if pkg.path(root).exists() {
                            "Installed · New connection".into()
                        } else {
                            format!("Install · {}", pkg.size_label())
                        }
                    } else {
                        "Unavailable in this build".into()
                    };
                    Row {
                        title: engine.display_name().into(),
                        detail,
                        icon: engine_icon(engine),
                        action: Choice::Driver(engine.clone()),
                    }
                })
                .collect(),
            Page::Extensions => {
                let enabled = self
                    .extensions
                    .loaded_extensions()
                    .iter()
                    .find(|e| {
                        e.manifest.id == "sql-essentials"
                            && e.manifest.driver.is_none()
                            && e.manifest.entry_script.is_none()
                    })
                    .map(|e| e.manifest.enabled);
                vec![Row {
                    title: "SQL Essentials".into(),
                    detail: match enabled {
                        None => "Install · 3 snippets",
                        Some(true) => "Disable",
                        Some(false) => "Enable",
                    }
                    .into(),
                    icon: IconName::Braces,
                    action: Choice::Snippets(enabled),
                }]
            }
            Page::Themes => self
                .extensions
                .themes()
                .into_iter()
                .map(|t| Row {
                    title: t.name,
                    detail: if self.prefs.active_theme_id == t.id {
                        "Current"
                    } else if t.is_dark {
                        "Apply dark theme"
                    } else {
                        "Apply light theme"
                    }
                    .into(),
                    icon: if t.is_dark {
                        IconName::Moon
                    } else {
                        IconName::Sun
                    },
                    action: Choice::Theme(t.id),
                })
                .collect(),
            Page::Diagram => self
                .active_connection_id
                .and_then(|id| self.catalogs.get(&id).map(|c| relationships(c, id)))
                .unwrap_or_default(),
            Page::Install(id, _) => {
                let Some(profile) = self.profiles.iter().find(|p| p.id == id) else {
                    return;
                };
                let engine = &profile.engine;
                let Some(pkg) = package(engine) else {
                    return;
                };
                vec![
                    Row {
                        title: format!("Install {}", engine.display_name()),
                        detail: format!("{} · Connect", pkg.size_label()),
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
        self.sheet = Some(Sheet {
            page,
            selected: 0,
            rows,
        });
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn copy_diagram(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let graph = self
            .active_connection_id
            .and_then(|id| self.catalogs.get(&id))
            .ok_or_else(|| anyhow::anyhow!("Connect to load a schema"))
            .and_then(|c| database_domain::schema_dot(c));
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
        if let Some(Sheet {
            page: Page::Install(id, _),
            ..
        }) = self.sheet.take()
        {
            self.pending_operations.remove(&id);
        }
    }

    fn page_size(window: &Window) -> usize {
        let height: f32 = window.viewport_size().height.into();
        (((height - 210.0) / 46.0) as usize).clamp(1, 9)
    }

    pub(super) fn sheet_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = &mut self.sheet else { return };
        let size = Self::page_size(window);
        let last = sheet.rows.len().saturating_sub(1);
        let index = sheet.selected;
        match key {
            "down" | "tab" => sheet.selected = if index == last { 0 } else { index + 1 },
            "up" | "backtab" => sheet.selected = if index == 0 { last } else { index - 1 },
            "right" | "pagedown" => sheet.selected = (index + size).min(last),
            "left" | "pageup" => sheet.selected = index.saturating_sub(size),
            "home" => sheet.selected = 0,
            "end" => sheet.selected = last,
            "enter" | "space" => self.choose_sheet_row(index, window, cx),
            "escape" => self.close_all_modals(window, cx),
            "c" if sheet.page == Page::Diagram => self.copy_diagram(window, cx),
            "e" if matches!(sheet.page, Page::Drivers | Page::Themes) => {
                self.open_sheet(Page::Extensions, window, cx)
            }
            "t" if matches!(sheet.page, Page::Drivers | Page::Extensions) => {
                self.open_sheet(Page::Themes, window, cx)
            }
            "d" if matches!(sheet.page, Page::Themes | Page::Extensions) => {
                self.open_sheet(Page::Drivers, window, cx)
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
        let action = row.action.clone();
        if !matches!(action, Choice::Cancel) {
            self.sheet = None;
        }
        self.close_all_modals(window, cx);
        match action {
            Choice::Snippets(enabled) => {
                let result = if let Some(on) = enabled {
                    self.extensions.set_extension_enabled("sql-essentials", !on)
                } else {
                    self.extensions.install_sql_essentials()
                };
                match result {
                    Ok(()) => {
                        self.sync_completion_context();
                        self.status_notice = if enabled == Some(true) {
                            "SQL Essentials disabled"
                        } else {
                            "SQL Essentials ready"
                        }
                        .into();
                    }
                    Err(err) => self.status_notice = format!("SQL Essentials · {err:#}"),
                }
            }
            Choice::Keys(name) => {
                self.keymap.apply_preset(name);
                self.sync_keymap(cx);
                self.status_notice = format!("{name} shortcuts · Edit in Settings");
            }
            Choice::Theme(id) => self.select_theme(&id, window, cx),
            Choice::Driver(engine) => {
                if let Page::Install(id, run) = page {
                    self.connect_with_consent(id, run, true, window, cx);
                } else if let Some(pkg) =
                    package(&engine).filter(|p| !p.path(self.extensions.config_dir()).exists())
                {
                    let root = self.extensions.config_dir().to_owned();
                    let manager = self.manager.clone();
                    let name = engine.display_name().to_owned();
                    self.status_notice = format!("Downloading {name}…");
                    cx.spawn_in(window, async move |this, cx| {
                        let result = run_on_tokio(manager.runtime(), async move {
                            pkg.prepare(&root, &engine, true).await
                        })
                        .await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            let (level, msg) = match result {
                                Ok(_) => (ToastLevel::Success, format!("{name} installed")),
                                Err(e) => (
                                    ToastLevel::Error,
                                    format!("{name} installation failed · {e:#}"),
                                ),
                            };
                            this.status_notice = msg.clone();
                            push_simple_toast("driver-install", level, "Drivers", msg, window, cx);
                            cx.notify();
                        });
                    })
                    .detach();
                } else if is_builtin(&engine) || package(&engine).is_some() {
                    self.open_connection_modal_focused(window, cx);
                    if let Some(m) = self.connection_modal.as_mut() {
                        m.select_engine(engine, window, cx);
                    }
                } else {
                    self.status_notice =
                        format!("{} is unavailable in this build", engine.display_name());
                }
            }
            Choice::Table(id, schema, table) => {
                if let Some(catalog) = self.catalogs.get(&id).cloned()
                    && let Some(t) = catalog.find_table(Some(&schema), &table)
                    && let Some(profile) = self.profiles.iter().find(|p| p.id == id)
                {
                    let ddl = t.ddl.clone().unwrap_or_else(|| {
                        database_domain::synthesize_table_ddl(&profile.engine, t)
                    });
                    self.ddl_editor
                        .update(cx, |e, cx| e.set_value(ddl, window, cx));
                    self.reveal_section(WorkspaceSection::Ddl, window, cx);
                }
            }
            Choice::Cancel => {}
        }
        cx.notify();
    }

    pub(super) fn render_sheet(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let sheet = self.sheet.as_ref().unwrap();
        let (title, message) = match sheet.page {
            Page::Keys => (
                "Choose a keyboard layout",
                "Start with a familiar set of shortcuts. Your manual changes are preserved.",
            ),
            Page::Drivers => (
                "Marketplace  /  Drivers",
                "Official native drivers run with your permissions. Kosh checks each download before use.",
            ),
            Page::Extensions => (
                "Marketplace  /  Extensions",
                "Add completions for previewing rows, counting groups and finding duplicates. No database access is required.",
            ),
            Page::Themes => (
                "Marketplace  /  Themes",
                "Choose a theme to apply it to this workspace.",
            ),
            Page::Diagram => (
                "Schema diagram",
                "Foreign keys → referenced columns. Select a relationship for the source table’s DDL.",
            ),
            Page::Install(..) => (
                "Install driver and connect?",
                "This official GitHub release runs with your permissions and receives this connection’s credentials. Kosh verifies the download first.",
            ),
        };
        let size = Self::page_size(window);
        let start = sheet.selected / size * size;
        let count = sheet.rows.len();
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
                            .child(title),
                    )
                    .child(
                        h_flex()
                            .gap_2()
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
        if count == 0 {
            content = content.child(div().py_4().text_sm().child("No foreign keys in this catalog. Connect or refresh the schema to load relationships."));
        }
        for (i, row) in sheet.rows.iter().enumerate().skip(start).take(size) {
            let selected = i == sheet.selected;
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
                    .child(
                        Icon::new(row.icon.clone())
                            .size(px(15.))
                            .text_color(theme.accent),
                    )
                    .child(
                        div()
                            .text_sm()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(row.title.clone()),
                    )
                    .when(diagram, |c| {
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
                            .child(row.detail.clone()),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| this.choose_sheet_row(i, w, cx))),
            );
        }
        content = content.child(
            h_flex()
                .gap_1()
                .items_center()
                .text_xs()
                .text_color(theme.text_muted)
                .when(
                    matches!(sheet.page, Page::Drivers | Page::Themes | Page::Extensions),
                    |el| {
                        el.children(
                            [
                                (Page::Drivers, "Drivers · D"),
                                (Page::Extensions, "Extensions · E"),
                                (Page::Themes, "Themes · T"),
                            ]
                            .into_iter()
                            .filter(|(page, _)| *page != sheet.page)
                            .map(|(page, label)| {
                                Button::new(label).outline().xsmall().label(label).on_click(
                                    cx.listener(move |this, _, w, cx| this.open_sheet(page, w, cx)),
                                )
                            }),
                        )
                    },
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .child("↑ ↓  Select     ↵  Open     Esc  Close"),
                )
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
                if diagram { 760. } else { 520. },
                content,
            ),
        )
    }
}
