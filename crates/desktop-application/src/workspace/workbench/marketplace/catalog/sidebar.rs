use super::*;
use ui_components::input::Input;

impl KoshWorkspace {
    pub(in crate::workspace) fn packages_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = &self.theme;
        let items = self.catalog_items(cx);
        let selected = self.catalog.index(&items);
        let header = self.sidebar_header(self.catalog_title(), cx);
        let categories =
            h_flex()
                .w_full()
                .justify_between()
                .children(CATEGORIES.into_iter().enumerate().map(
                    |(index, (page, icon, label))| {
                        Button::new(("market-category", index))
                            .xsmall()
                            .ghost()
                            .icon(icon)
                            .tooltip(label)
                            .when(page == self.catalog.category, |b| b.primary())
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.select_catalog_filter(page, this.catalog.filter, w, cx)
                            }))
                    },
                ));
        let filters =
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_0p5()
                .children(
                    FILTERS
                        .into_iter()
                        .enumerate()
                        .map(|(index, (filter, label))| {
                            Button::new(("market-filter", index))
                                .ghost()
                                .xsmall()
                                .compact()
                                .label(label)
                                .tooltip(format!("{label} · {}", index + 1))
                                .when(filter == self.catalog.filter, |b| b.primary())
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.select_catalog_filter(this.catalog.category, filter, w, cx)
                                }))
                        }),
                );
        let search = div()
            .w_full()
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let key = ev.keystroke.key.as_str();
                if key == "escape"
                    && this.catalog_visible()
                    && this.market_input.read(cx).value().is_empty()
                {
                    this.focus_handle.focus(window);
                    cx.stop_propagation();
                    return;
                }
                if matches!(
                    key,
                    "up" | "down" | "arrowup" | "arrowdown" | "pageup" | "pagedown"
                ) && ev.keystroke.modifiers == gpui::Modifiers::default()
                {
                    this.move_catalog_cursor(key, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                Input::new(&self.market_input)
                    .cleanable(true)
                    .small()
                    .prefix(
                        Icon::new(IconName::Search)
                            .size(px(13.))
                            .text_color(theme.text_muted),
                    ),
            );
        let rows = v_flex()
            .id("package-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.catalog.scroll)
            .when(items.is_empty(), |pane| {
                pane.child(
                    div()
                        .p_2()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .child("No matching packages"),
                )
            })
            .children(items.into_iter().enumerate().map(|(index, item)| {
                let active = index == selected;
                let key = item.key();
                h_flex()
                    .id(("catalog-item", index))
                    .w_full()
                    .flex_none()
                    .gap_2()
                    .py_1()
                    .px_2()
                    .border_l_2()
                    .border_color(if active {
                        theme.accent
                    } else {
                        gpui::transparent_black()
                    })
                    .when(active, |row| row.bg(theme.selection_bg))
                    .when(!active, |row| row.hover(|s| s.bg(theme.bg_elevated)))
                    .cursor_pointer()
                    .child(
                        Icon::new(item.row.icon)
                            .size(px(15.))
                            .text_color(if active {
                                theme.accent
                            } else {
                                theme.text_secondary
                            }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_sm().child(item.row.title))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(item.row.detail),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.catalog.selected = Some(key.clone());
                        this.show_catalog_item(false, w, cx);
                    }))
            }));
        v_flex()
            .size_full()
            .bg(theme.bg_sidebar)
            .text_color(theme.text_primary)
            .child(
                v_flex()
                    .p_1()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(header)
                    .child(search)
                    .child(categories)
                    .child(filters)
                    .when(
                        !self.catalog_visible()
                            && (self.catalog.tabs.count() > 0 || self.catalog.tabs.can_reopen()),
                        |pane| {
                            pane.child(
                                h_flex()
                                    .w_full()
                                    .gap_1()
                                    .when(self.catalog.tabs.count() > 0, |row| {
                                        row.child(
                                            Button::new("return-packages")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Layers)
                                                .label(format!(
                                                    "Open tabs ({})",
                                                    self.catalog.tabs.count()
                                                ))
                                                .tooltip("Return to package tabs · Ctrl+Tab")
                                                .on_click(cx.listener(|this, _, w, cx| {
                                                    this.resume_catalog(w, cx)
                                                })),
                                        )
                                    })
                                    .when(self.catalog.tabs.can_reopen(), |row| {
                                        row.child(
                                            Button::new("reopen-package")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Undo)
                                                .tooltip("Reopen last package tab")
                                                .on_click(cx.listener(|this, _, w, cx| {
                                                    this.reopen_catalog_tab(w, cx)
                                                })),
                                        )
                                    }),
                            )
                        },
                    ),
            )
            .child(rows)
    }
}
