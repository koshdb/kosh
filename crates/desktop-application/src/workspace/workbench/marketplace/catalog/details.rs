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

    fn catalog_details(&self, item: Entry, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let source = item.source();
        let label = self.entry_action(&item);
        let busy = matches!(&item.row.action,Choice::Driver(e) if self.catalog.busy.contains(engine_family(e)));
        let mut content = v_flex()
            .w_full()
            .gap_3()
            .text_sm()
            .text_color(theme.text_primary)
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
                        let entries = this.catalog_items(cx);
                        let index = this.catalog.index(&entries);
                        if let Some(entry) = entries.into_iter().nth(index)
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
        content.child(actions)
            .child(div().text_color(theme.text_secondary).child(match item.page {
                Page::Drivers => "Native drivers run with your permissions. Kosh checks the driver against this build before connecting.",
                Page::Themes => "Preview colors here. Your current theme stays active until you apply another one.",
                _ => "SQL snippets appear in editor completions. They do not run queries automatically.",
            }))
            .children(self.catalog_sample(&item))
    }

    pub(in crate::workspace) fn catalog_body(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &self.theme;
        let items = self.catalog_items(cx);
        let index = self.catalog.index(&items);
        let title = format!("{} · {}", self.catalog_title(), items.len());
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
                .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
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
            .p_3()
            .gap_3()
            .text_xs()
            .text_color(theme.text_muted);
        let install_from_file = self.catalog.category.is_some() || !items.is_empty();
        if let Some(item) = items.into_iter().nth(index) {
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
            .child("↑ ↓ Select   ·   Enter Confirm   ·   / Search   ·   Esc Minimize");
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
