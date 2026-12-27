use super::*;
use gpui::AnyElement;

impl KoshWorkspace {
    fn catalog_sample(&self, item: &Entry) -> Option<AnyElement> {
        let spec = match &item.row.action {
            Choice::Theme(id) => self.extensions.theme_by_id(id),
            Choice::InstallPack(pack) => serde_json::from_slice(pack.theme?).ok()?,
            Choice::TogglePack(id, _) if item.page == Page::Extensions => {
                let manifest = self
                    .extensions
                    .loaded_extensions()
                    .into_iter()
                    .find(|e| &e.manifest.id == id)?
                    .manifest;
                return Some(
                    v_flex()
                        .w_full()
                        .gap_1()
                        .children(manifest.contributes.activities.into_iter().map(|a| {
                            div().text_sm().child(format!(
                                "{} · {}",
                                a.name,
                                a.items
                                    .iter()
                                    .map(|i| i.label.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ))
                        }))
                        .children(manifest.snippets.into_iter().map(|s| {
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .child(div().text_color(self.theme.accent).child(s.trigger))
                                .child(div().text_color(self.theme.text_secondary).child(s.label))
                        }))
                        .into_any_element(),
                );
            }
            _ => return None,
        };
        Some(
            v_flex()
                .w_full()
                .overflow_hidden()
                .rounded_md()
                .border_1()
                .border_color(hex_hsla(&spec.border))
                .bg(hex_hsla(&spec.bg_base))
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .bg(hex_hsla(&spec.bg_header))
                        .text_color(hex_hsla(&spec.text_secondary))
                        .child("Preview"),
                )
                .child(
                    h_flex()
                        .p_3()
                        .flex_wrap()
                        .gap_2()
                        .text_color(hex_hsla(&spec.text_primary))
                        .child(div().text_color(hex_hsla(&spec.accent)).child("SELECT"))
                        .child("id, name")
                        .child(div().text_color(hex_hsla(&spec.accent)).child("FROM"))
                        .child("orders")
                        .child(div().text_color(hex_hsla(&spec.accent)).child("LIMIT"))
                        .child(div().text_color(hex_hsla(&spec.success)).child("10")),
                )
                .into_any_element(),
        )
    }

    fn welcome_example(&self, id: &str) -> Option<extension_runtime::ExtensionSnippet> {
        self.extensions
            .loaded_extensions()
            .into_iter()
            .find(|ext| ext.manifest.id == id && ext.status == "Active" && !ext.is_builtin)?
            .manifest
            .snippets
            .into_iter()
            .next()
    }

    pub(super) fn welcome_action(&self, item: &Entry) -> Option<(&'static str, &'static str)> {
        if !self.catalog.tabs.welcome() {
            return None;
        }
        Some(match &item.row.action {
            Choice::Driver(engine)
                if is_builtin(engine)
                    || package(engine)
                        .is_some_and(|p| p.path(self.extensions.config_dir()).exists()) =>
            {
                (
                    "Choose a server and review your connection settings before connecting.",
                    "New connection",
                )
            }
            Choice::Theme(id) if id != &self.prefs.active_theme_id => (
                "Review the colors below. Your current theme is still active.",
                "Apply theme",
            ),
            Choice::TogglePack(id, false)
                if item.page == Page::Extensions && self.welcome_example(id).is_some() =>
            {
                (
                    "Open a sample in a new SQL tab and edit it before running.",
                    "Try example",
                )
            }
            _ => return None,
        })
    }

    fn welcome_details(&self, item: &Entry, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (message, action) = self.welcome_action(item)?;
        let theme = &self.theme;
        let expected_key = item.key();
        Some(
            v_flex()
                .w_full()
                .gap_2()
                .p_3()
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg_surface)
                .rounded_md()
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Icon::new(IconName::CircleCheck)
                                .text_color(theme.success)
                                .size(px(16.)),
                        )
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("{} is ready", item.row.title)),
                        ),
                )
                .child(div().text_color(theme.text_secondary).child(message))
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("package-start")
                                .primary()
                                .small()
                                .label(action)
                                .tooltip(format!("{action} · Enter"))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    if this.catalog.tabs.active_key() == Some(&expected_key)
                                        && this.catalog.tabs.welcome()
                                    {
                                        this.start_catalog_action(w, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new("package-skip")
                                .ghost()
                                .small()
                                .label("Dismiss")
                                .tooltip("Dismiss · Backspace")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.catalog.tabs.dismiss_welcome();
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn start_catalog_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.active_catalog_entry() else {
            return;
        };
        match &item.row.action {
            Choice::TogglePack(id, false) if item.page == Page::Extensions => {
                let Some(sample) = self.welcome_example(id) else {
                    return;
                };
                if !self.require_db_extension(window, cx) {
                    return;
                }
                let profile = self.active_connection_id.and_then(|id| {
                    self.profiles.iter().find(|p| {
                        p.id == id
                            && p.engine.query_language() == database_domain::QueryLanguage::Sql
                    })
                });
                let tab = Self::build_tab(
                    sample.label,
                    profile.map(|profile| profile.id),
                    profile.map_or(EngineKind::Sqlite, |p| p.engine.clone()),
                    &sample.body,
                    &self.theme,
                    &self.prefs,
                    &self.completion_provider,
                    window,
                    cx,
                );
                self.catalog.tabs.dismiss_welcome();
                self.tabs.push(tab);
                self.reveal_section(WorkspaceSection::QueryEditor, window, cx);
                self.activate_console_tab(self.tabs.len() - 1, false, window, cx);
            }
            Choice::Theme(_) => self.activate_catalog_entry(item, window, cx),
            Choice::Driver(engine)
                if is_builtin(engine)
                    || package(engine)
                        .is_some_and(|p| p.path(self.extensions.config_dir()).exists()) =>
            {
                self.activate_catalog_entry(item, window, cx);
            }
            _ => {}
        }
    }

    fn catalog_details(&self, item: Entry, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let source = item.source();
        let welcome = self.welcome_details(&item, cx);
        let installed = if item.page == Page::Extensions {
            self.extensions
                .loaded_extensions()
                .into_iter()
                .find(|ext| ext.manifest.id == item.id())
        } else {
            None
        };
        let label = if welcome.is_some() {
            None
        } else {
            self.entry_action(&item)
        };
        let busy = matches!(&item.row.action,Choice::Driver(e) if self.catalog.busy.contains(engine_family(e)));
        let mut content = v_flex()
            .w_full()
            .gap_3()
            .text_sm()
            .text_color(theme.text_primary)
            .children(welcome)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(item.row.icon.clone())
                            .size(px(24.))
                            .text_color(theme.accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(item.row.title.clone()),
                    ),
            )
            .child(div().text_color(theme.text_secondary).child(if busy {
                format!("Installing {}…", item.row.title)
            } else {
                item.row.detail.clone()
            }));
        let mut actions = h_flex().gap_2().flex_wrap();
        if let Some(label) = label {
            let expected_key = item.key();
            actions = actions.child(
                Button::new("package-action")
                    .primary()
                    .small()
                    .label(label)
                    .tooltip(format!("{label} · Enter"))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(entry) = this.active_catalog_entry()
                            && entry.key() == expected_key
                            && this.entry_action(&entry) == Some(label)
                        {
                            this.activate_catalog_entry(entry, w, cx);
                        }
                    })),
            );
        }
        if let Some(listing) = source {
            let url = listing.source();
            actions = actions.child(
                Button::new("package-source")
                    .ghost()
                    .small()
                    .icon(IconName::GitHub)
                    .label("Source")
                    .tooltip("Open the registry source · S")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
            let access = if listing.permissions.is_empty() {
                "Data only".to_owned()
            } else {
                listing.permissions.join(", ")
            };
            content = content.child(
                div()
                    .text_xs()
                    .text_color(theme.text_secondary)
                    .child(format!("{} · {} · {}", listing.id, listing.version, access)),
            );
        }
        let description = if let Some(ext) = installed {
            ext.manifest.description
        } else {
            match item.page {
                Page::Drivers if !self.extensions.active(extension_runtime::DB_CLIENT) => "Enable Database Client in Extensions before using this driver.",
                Page::Drivers => "Requires Database Client. Native drivers run with your permissions. Kosh checks the driver against this build before connecting.",
                Page::Themes => "Preview colors here. Your current theme stays active until you apply another one.",
                _ => "SQL snippets appear in editor completions. They do not run queries automatically.",
            }.to_owned()
        };
        content
            .child(actions)
            .child(div().text_color(theme.text_secondary).child(description))
            .children(self.catalog_sample(&item))
    }

    pub(in crate::workspace) fn catalog_body(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let active = self.active_catalog_entry();
        let header =
            h_flex()
                .w_full()
                .flex_none()
                .h(px(30.))
                .gap_1()
                .pr_1()
                .pl(cx.theme().panel_grip_inset() + px(6.))
                .border_b_1()
                .border_color(theme.border)
                .child(self.catalog_tab_strip(cx))
                .when(self.catalog.tabs.can_reopen(), |row| {
                    row.child(
                        Button::new("catalog-reopen")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Undo)
                            .tooltip("Reopen closed package tab · U")
                            .on_click(cx.listener(|this, _, w, cx| this.reopen_catalog_tab(w, cx))),
                    )
                })
                .child(
                    Button::new("catalog-search")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Search)
                        .tooltip("Search packages · /")
                        .on_click(cx.listener(|this, _, w, cx| {
                            this.show_sidebar(Sidebar::Marketplace, w, cx)
                        })),
                )
                .child(
                    Button::new("catalog-list")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Layers)
                        .tooltip("Compact package list · L")
                        .on_click(cx.listener(|this, _, w, cx| this.open_catalog_list(w, cx))),
                )
                .child(
                    Button::new("catalog-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Minus)
                        .tooltip("Minimize and return to workspace · Esc")
                        .on_click(cx.listener(|this, _, w, cx| this.minimize_catalog(w, cx))),
                );
        let mut body = v_flex()
            .id("catalog-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .when_some(self.catalog.tabs.scroll(), |body, scroll| {
                body.track_scroll(scroll)
            })
            .p_3()
            .gap_3()
            .text_xs()
            .text_color(theme.text_muted);
        let install_from_file = self.catalog.category.is_some() || active.is_some();
        if let Some(item) = active {
            body = body.child(self.catalog_details(item, cx));
        } else {
            body = body.child("No matching packages. Change the search or select All.");
        }
        body = body
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .pt_2()
                    .flex_wrap()
                    .border_t_1()
                    .border_color(theme.border)
                    .when(install_from_file, |row| {
                        row.child(
                            Button::new("catalog-file")
                                .ghost()
                                .xsmall()
                                .icon(IconName::File)
                                .label("From file")
                                .tooltip("Install a verified file · F")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.install_from_picker(w, cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("catalog-download")
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .label("Downloads")
                            .tooltip("Marketplace website · W")
                            .on_click(|_, _, cx| cx.open_url("https://kosh.cc.cd/marketplace/")),
                    )
                    .child(
                        Button::new("catalog-registry")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Link2)
                            .label("Registry")
                            .tooltip("Browse the package registry · R")
                            .on_click(
                                cx.listener(|this, _, w, cx| this.open_sheet(Page::Sources, w, cx)),
                            ),
                    ),
            )
            .child("↑ ↓ Browse   ·   ← → Switch tabs   ·   X Close   ·   U Reopen   ·   / Search   ·   Esc Minimize");
        v_flex()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.focus_handle.focus(window);
                }),
            )
            .bg(theme.bg_base)
            .text_color(theme.text_primary)
            .child(header)
            .child(body)
            .into_any_element()
    }
}
