use gpui::{
    App, Context, Corner, Div, Entity,
    InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, anchored,
    deferred, div, prelude::FluentBuilder as _, px, rems,
};
use std::rc::Rc;
use database_domain::{
    EngineKind, EnvironmentTag,
    synthesize_table_ddl,
};
use ui_components::{
    ActiveTheme as _, Disableable as _, FocusableExt as _, Icon, IconName, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    command_palette::shortcut_badge,
    dock::FocusedPanelRegion,
    h_flex,
    input::Input,
    scroll::{ScrollableElement as _, Scrollbar},
    slider::{Slider, SliderState},
    switch::Switch,
    text::TextView,
    v_flex,
};

use crate::crash_diagnostics::{
    CrashReport, build_github_issue_url,
    format_crash_report_markdown,
};
use crate::dialog_states::{
    modal_backdrop, modal_card,
    render_engine_pills,
};
use crate::dock_panel_host::WorkspaceSection;
use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme, adaptive_control_size, engine_color, engine_icon, environment_color, r_lg,
    r_md, r_pill, r_sm, r_xs, shortcut_label,
};
use crate::release_auto_updater::{PostUpdateNotes, UpdateStatus};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

impl KoshWorkspace {
    pub(super) fn subtab_button(
        &self,
        id: &'static str,
        label: &str,
        active: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let btn = Button::new(id)
            .with_size(adaptive_control_size(&self.prefs))
            .label(label.to_string())
            .on_click(on_click);
        if active { btn } else { btn.ghost() }
    }

    pub(super) fn setting_card(
        &self,
        title: &str,
        description: &str,
        theme: &ResolvedKoshTheme,
        _cx: &App,
        build: impl FnOnce(Div) -> Div,
    ) -> Div {
        let base = v_flex()
            .w_full()
            .px_3()
            .py_2p5()
            .gap_2()
            .border_b_1()
            .border_color(theme.border.opacity(0.65))
            .child(
                v_flex()
                    .gap_0p5()
                    .pb_0p5()
                    .child(
                        div()
                            .text_size(rems(0.76))
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(theme.text_secondary)
                            .child(title.to_ascii_uppercase()),
                    )
                    .when(!description.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(rems(0.74))
                                .text_color(theme.text_muted)
                                .child(description.to_string()),
                        )
                    }),
            );
        build(base)
    }

    pub(super) fn toggle_setting_row(
        &self,
        id: impl Into<SharedString>,
        title: &str,
        subtitle: &str,
        checked: bool,
        theme: &ResolvedKoshTheme,
        on_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let on_click = std::rc::Rc::new(on_click);
        let on_click_lbl = on_click.clone();
        let id = id.into();
        h_flex()
            .w_full()
            .py_0p5()
            .gap_2()
            .justify_between()
            .items_center()
            .child(
                v_flex()
                    .id(SharedString::from(format!("{id}-lbl")))
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        on_click_lbl(&!checked, window, cx);
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(title.to_string()),
                    )
                    .child(
                        div()
                            .text_size(rems(0.75))
                            .text_color(theme.text_muted)
                            .child(subtitle.to_string()),
                    ),
            )
            .child(
                Switch::new(id)
                    .with_size(Size::Small)
                    .checked(checked)
                    .tooltip(subtitle.to_string())
                    .on_click(move |v, window, cx| on_click(v, window, cx)),
            )
    }

    pub(super) fn slider_row(
        &self,
        label: &str,
        hint: &str,
        value_label: String,
        slider_state: &Entity<SliderState>,
        theme: &ResolvedKoshTheme,
        cx: &App,
    ) -> impl IntoElement {
        v_flex()
            .w_full()
            .py_0p5()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .truncate()
                                    .child(label.to_string()),
                            )
                            .when(!hint.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(rems(0.74))
                                        .text_color(theme.text_muted)
                                        .child(hint.to_string()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(theme.accent_muted)
                            .text_size(rems(0.76))
                            .font_family(cx.theme().mono_font_family.clone())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.selection_border)
                            .child(value_label),
                    ),
            )
            .child(div().w_full().px_0p5().child(Slider::new(slider_state)))
    }

    pub(super) fn render_search_everywhere_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = &self.cached_search_results;
        let total_matches = items.len();
        let viewport = window.viewport_size();
        let rem = window.rem_size();
        let short = viewport.height < rem * 27.;
        let narrow = viewport.width < rem * 30.;
        // Keep the search input and at least one result in a small pop-out.
        let reserved = if short { rem * 8. + px(28.) } else { rem * 15. + px(28.) };
        let list_h = (viewport.height - reserved).max(rem * 3.5).min(px(360.));
        let (modal_heading, modal_subtitle) = match self.search_mode {
            SearchMode::Everything => (
                "Search everywhere",
                "Commands, tables, query tabs, dock panels, themes, and extensions",
            ),
            SearchMode::QuickOpen => (
                "Quick open",
                "Open tables, collections, views, stored routines, connections, or workspace files",
            ),
            SearchMode::ConsoleTabs => (
                "Switch query tabs",
                "Jump directly to any open SQL / query / table tab",
            ),
            SearchMode::PanelTabs => (
                "Switch panels",
                "Focus Dock Panels (Explorer, Console, Data Grid, Inspector, DDL, Themes, Tools)",
            ),
        };
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            660.0,
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .justify_between()
                        .items_start()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .when(!short, |col| col.child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(modal_heading),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.76))
                                                .text_color(theme.text_muted)
                                                .truncate()
                                                .child(modal_subtitle),
                                        ),
                                ))
                                .child(
                                    h_flex()
                                        .flex_wrap()
                                        .gap_1()
                                        .items_center()
                                        .children(
                                            [
                                                (SearchMode::Everything, "All", IconName::Search),
                                                (SearchMode::QuickOpen, "Quick Open", IconName::Table2),
                                                (SearchMode::ConsoleTabs, "Console Tabs", IconName::SquareTerminal),
                                                (SearchMode::PanelTabs, "Panel Tabs", IconName::LayoutDashboard),
                                            ]
                                            .into_iter()
                                            .map(|(m, lbl, ic)| {
                                                let active = self.search_mode == m;
                                                let b = Button::new(SharedString::from(format!("se-m-{lbl}")))
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .icon(ic)
                                                    .when(narrow, |b| b.tooltip(lbl))
                                                    .when(!narrow, |b| b.label(lbl));
                                                (if active { b.primary() } else { b.outline() }).on_click(
                                                    cx.listener(move |this, _, window, cx| {
                                                        this.open_search_with_mode(m, window, cx);
                                                    }),
                                                )
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-se")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .when(narrow, |b| b.tooltip("Close (Esc)"))
                                .when(!narrow, |b| b.label("Esc"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    Input::new(&self.search_input)
                        .with_size(Size::Small)
                        .prefix(
                            Icon::new(IconName::Search)
                                .size(px(13.0))
                                .text_color(theme.text_muted),
                        )
                        .cleanable(true),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(list_h)
                        .overflow_hidden()
                        .child(
                            v_flex()
                                .id("se-list-scroll")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.search_scroll)
                                .pb_2()
                                .gap_0p5()
                                .when(items.is_empty(), |col| {
                                    col.child(
                                        v_flex()
                                            .py(if short { rems(0.25) } else { rems(2.) })
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_secondary)
                                                    .child(if self.search_task.is_some() { "Searching…" } else { "No results" }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(rems(0.76))
                                                    .text_color(theme.text_muted)
                                                    .child("Press Tab to switch search mode or clear your filter text."),
                                            ),
                                    )
                                })
                                .children(items.iter().enumerate().map(|(ix, cand)| {
                                    let active = ix == self.search_selected_idx;
                                    let act = cand.action.clone();
                                    h_flex()
                                        .id(("se-item", ix))
                                        .w_full()
                                        .px_2p5()
                                        .py_1p5()
                                        .gap_3()
                                        .justify_between()
                                        .items_center()
                                        .rounded(r_sm(cx))
                                        .bg(if active { theme.selection_bg } else { theme.bg_modal })
                                        .border_1()
                                        .border_color(if active {
                                            theme.selection_border.opacity(0.6)
                                        } else {
                                            gpui::transparent_black()
                                        })
                                        .hover(|s| s.bg(theme.bg_header))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.execute_search_action(act.clone(), window, cx);
                                        }))
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_2()
                                                .items_center()
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded(r_xs(cx))
                                                        .bg(theme.accent_muted)
                                                        .text_color(theme.selection_border)
                                                        .text_size(rems(0.78))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .child(cand.entry.category.clone()),
                                                )
                                                .child(
                                                    v_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .child(
                                                            div()
                                                                .text_size(rems(0.86))
                                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                                .truncate()
                                                                .child(cand.entry.title.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_size(rems(0.78))
                                                                .text_color(theme.text_muted)
                                                                .truncate()
                                                                .child(cand.entry.subtitle.clone()),
                                                        ),
                                                ),
                                        )
                                        .when_some(cand.entry.shortcut.clone(), |h, keys| {
                                            h.child(shortcut_badge(keys.as_ref(), theme.bg_elevated, theme.border, theme.text_secondary))
                                        })
                                })),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .child(Scrollbar::vertical(&self.search_scroll)),
                        ),
                )
                .when(!short, |col| col.child(
                    h_flex()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .justify_between()
                        .items_center()
                        .text_size(rems(0.75))
                        .text_color(theme.text_muted)
                        .child(if total_matches == 1 { "1 match".into() } else { format!("{total_matches} matches") })
                        .child(if narrow { "↵ Open · ⇥ Mode" } else { "↑↓ Navigate · ↵ Open · ⇥ Switch Mode · Esc Close" }),
                )),
        ))
        .into_any_element()
    }

    pub(super) fn render_workspace_context_menu(
        &self,
        cm: WorkspaceContextMenu,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        type WorkspaceMenuAction =
            Box<dyn Fn(&mut KoshWorkspace, &mut Window, &mut Context<KoshWorkspace>) + 'static>;
        let menu_entry_el = |id: gpui::ElementId,
                             label: SharedString,
                             hint: String,
                             danger: bool,
                             action: WorkspaceMenuAction| {
            h_flex()
                .id(id)
                .w_full()
                .px_2p5()
                .py_1()
                .justify_between()
                .items_center()
                .gap_4()
                .rounded(r_xs(cx))
                .cursor_pointer()
                .hover(|s| s.bg(theme.selection_bg))
                .text_size(rems(0.88))
                .text_color(if danger { theme.danger } else { theme.text_primary })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.context_menu = None;
                        action(this, window, cx);
                    }),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when(!hint.is_empty(), |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .py_0p5()
                            .rounded(r_xs(cx))
                            .bg(theme.bg_modal)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(rems(0.84))
                            .line_height(rems(1.0))
                            .whitespace_nowrap()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(theme.text_muted)
                            .child(hint),
                    )
                })
        };
        let menu_entry = |id: &'static str,
                          label: SharedString,
                          hint: String,
                          danger: bool,
                          action: WorkspaceMenuAction| {
            menu_entry_el(id.into(), label, hint, danger, action)
        };
        let sep = || div().my_1().h(px(1.0)).w_full().bg(theme.border);

        let mut card = v_flex()
            .id("ws-context-menu-card")
            .occlude()
            .relative()
            .font_family(cx.theme().font_family.clone())
            .text_size(cx.theme().font_size)
            .w(px(264.0))
            .p_1p5()
            .gap_0p5()
            .rounded(r_lg(cx))
            .bg(theme.bg_popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .child(
                gpui::canvas(
                    |bounds, _, cx| {
                        let mut region = cx
                            .try_global::<FocusedPanelRegion>()
                            .copied()
                            .unwrap_or_default();
                        region.overlay_bounds = Some(bounds);
                        cx.set_global(region);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );

        match cm.target {
            WorkspaceMenuTarget::QueryTab(ix) => {
                let can_close = self.tabs.len() > 1;
                card = card
                    .child(menu_entry(
                        "wctx-tab-new",
                        "New Query Console".into(),
                        shortcut_label(cx, "new_query_tab"),
                        false,
                        Box::new(|this, window, cx| this.new_console_tab(window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-tab-dup",
                        "Duplicate Tab".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            if let Some(src) = this.tabs.get(ix) {
                                let title = format!("{} Copy", src.title);
                                let cid = src.connection_id;
                                let db_name = src.database_name.clone();
                                let tbl_ctx = src.table_context.clone();
                                let eng = src.engine.clone();
                                let sql = src.current_sql(cx);
                                let mut new_tab = Self::build_tab(
                                    title,
                                    cid,
                                    eng,
                                    &sql,
                                    &this.theme,
                                    &this.prefs,
                                    &this.completion_provider,
                                    window,
                                    cx,
                                );
                                new_tab.database_name = db_name;
                                new_tab.table_context = tbl_ctx;
                                this.tabs.push(new_tab);
                                let new_ix = this.tabs.len() - 1;
                                this.activate_console_tab(new_ix, true, window, cx);
                            }
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-tab-minimize",
                        "Minimize Tab to Shelf".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            this.minimize_console_tab(ix, window, cx);
                        }),
                    ))
                    .when(self.tabs.get(ix).is_none_or(|t| t.engine != EngineKind::S3 && !t.engine.is_service()), |c| c.child(menu_entry(
                        "wctx-tab-fmt",
                        "Format SQL".into(),
                        shortcut_label(cx, "format_sql"),
                        false,
                        Box::new(move |this, window, cx| {
                            this.active_tab_idx = ix.min(this.tabs.len().saturating_sub(1));
                            this.format_active_sql(window, cx);
                        }),
                    )))
                    .when(can_close, |c| {
                        c.child(sep())
                            .child(menu_entry(
                                "wctx-tab-close",
                                "Close Tab".into(),
                                shortcut_label(cx, "close_active_tab"),
                                true,
                                Box::new(move |this, window, cx| {
                                    this.request_close_documents(ix, false, window, cx);
                                }),
                            ))
                            .child(menu_entry(
                                "wctx-tab-close-others",
                                "Close Other Tabs".into(),
                                String::new(),
                                true,
                                Box::new(move |this, window, cx| {
                                    this.request_close_documents(ix, true, window, cx);
                                }),
                            ))
                    });
            }
            WorkspaceMenuTarget::ExplorerConnection(cid) => {
                let is_hidden_conn = self
                    .profiles
                    .iter()
                    .find(|p| p.id == cid)
                    .is_some_and(|p| p.hidden);
                card = card
                    .child(menu_entry(
                        "wctx-conn-refresh",
                        "Connect / Refresh Schema".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.connect_profile(cid, false, window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-conn-console",
                        "New Query Console Here".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            this.active_connection_id = Some(cid);
                            this.new_console_tab(window, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-edit",
                        "Edit Connection...".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            this.open_edit_connection_modal(cid, window, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-hide",
                        if is_hidden_conn {
                            "Unhide Connection".into()
                        } else {
                            "Hide Connection from Explorer".into()
                        },
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            this.toggle_connection_hidden(cid, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-dup",
                        "Duplicate Connection".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            this.duplicate_connection(cid, cx);
                        }),
                    ))
                    .child(sep())
                    .child(menu_entry(
                        "wctx-conn-disc",
                        "Disconnect Session".into(),
                        String::new(),
                        true,
                        Box::new(move |this, window, cx| {
                            this.open_sheet(super::Page::Disconnect(cid), window, cx);
                        }),
                    ))
                    .child(menu_entry(
                        "wctx-conn-remove",
                        "Remove Connection".into(),
                        String::new(),
                        true,
                        Box::new(move |this, _, cx| {
                            this.remove_connection(cid, cx);
                        }),
                    ));
            }
            WorkspaceMenuTarget::ExplorerTable(cid, tbl) => {
                let engine = self.profiles.iter().find(|p| p.id == cid).map(|p| &p.engine);
                let service = engine.is_some_and(EngineKind::is_service);
                let s3 = engine == Some(&EngineKind::S3);
                let tbl_open = tbl.clone();
                let tbl_sql = tbl.clone();
                let tbl_ddl = tbl.clone();
                let tbl_copy_name = tbl.clone();
                let tbl_copy_ddl = tbl;
                card = card
                    .child(menu_entry(
                        "wctx-tbl-open",
                        if s3 { "Browse Objects" } else if service { "Browse resources" } else { "Open Table Data" }.into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.open_table_data(cid, &tbl_open, window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-tbl-sel",
                        if s3 || service { "Insert LIST command" } else { "Insert table query" }.into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            if let Some(sess) = this.manager.get_session(cid) {
                                let q = super::query_execution::table_editor_query(
                                    sess.engine(),
                                    tbl_sql.schema.as_deref(),
                                    &tbl_sql.name,
                                    this.prefs.progressive_page_size.clamp(25, 2000),
                                );
                                this.insert_snippet_into_active(&q, window, cx);
                            }
                        }),
                    ))
                    .when(!s3 && !service, |c| c.child(menu_entry(
                        "wctx-tbl-ddl",
                        "Inspect DDL in Panel".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            if let Some(sess) = this.manager.get_session(cid) {
                                let ddl = synthesize_table_ddl(sess.engine(), &tbl_ddl);
                                this.ddl_editor.update(cx, |ed, cx| ed.set_value(ddl, window, cx));
                                this.reveal_section(WorkspaceSection::Ddl, window, cx);
                            }
                        }),
                    )))
                    .child(sep())
                    .child(menu_entry(
                        "wctx-tbl-cp-name",
                        "Copy Qualified Name".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            let name = match &tbl_copy_name.schema {
                                Some(sc) => format!("{sc}.{}", tbl_copy_name.name),
                                None => tbl_copy_name.name.clone(),
                            };
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.clone()));
                            this.status_notice = format!("Copied {name}");
                            cx.notify();
                        }),
                    ))
                    .when(!s3 && !service, |c| c.child(menu_entry(
                        "wctx-tbl-cp-ddl",
                        "Copy CREATE TABLE DDL".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            if let Some(sess) = this.manager.get_session(cid) {
                                let ddl = synthesize_table_ddl(sess.engine(), &tbl_copy_ddl);
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(ddl));
                                this.status_notice = format!("Copied DDL for {}", tbl_copy_ddl.name);
                                cx.notify();
                            }
                        }),
                    )));
            }
            WorkspaceMenuTarget::ExplorerView(cid, vw) => {
                let vw_open = vw.clone();
                let vw_name = vw.name.clone();
                card = card
                    .child(menu_entry(
                        "wctx-vw-open",
                        "Open View Data".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| this.open_table_data(cid, &vw_open, window, cx)),
                    ))
                    .child(menu_entry(
                        "wctx-vw-cp",
                        "Copy View Name".into(),
                        String::new(),
                        false,
                        Box::new(move |this, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(vw_name.clone()));
                            this.status_notice = format!("Copied {vw_name}");
                            cx.notify();
                        }),
                    ));
            }
            WorkspaceMenuTarget::ConnectionSwitcher => {
                let cur_cid = self
                    .tabs
                    .get(self.active_tab_idx)
                    .and_then(|t| t.connection_id)
                    .or(self.active_connection_id);
                let visible_profiles: Vec<_> = self
                    .profiles
                    .iter()
                    .filter(|p| !p.hidden || self.show_hidden_connections)
                    .cloned()
                    .collect();
                if visible_profiles.is_empty() {
                    card = card.child(menu_entry(
                        "wctx-conn-new",
                        "New Database Connection...".into(),
                        shortcut_label(cx, "open_connection_modal"),
                        false,
                        Box::new(|this, window, cx| {
                            this.open_connection_modal_focused(window, cx);
                        }),
                    ));
                } else {
                    for (ci, prof) in visible_profiles.into_iter().take(48).enumerate() {
                        let cid = prof.id;
                        let is_cur = cur_cid == Some(cid);
                        let connected = self.manager.is_connected(cid);
                        let label = if is_cur {
                            format!("✓ {}", prof.name)
                        } else {
                            format!("  {}", prof.name)
                        };
                        let hint = if connected {
                            format!("{} · session open", prof.engine.short_badge())
                        } else {
                            prof.engine.short_badge().to_string()
                        };
                        card = card.child(menu_entry_el(
                            ("wctx-conn-sw", ci).into(),
                            label.into(),
                            hint,
                            false,
                            Box::new(move |this, window, cx| {
                                let engine = prof.engine.clone();
                                let db_opt = (!prof.database.trim().is_empty())
                                    .then(|| prof.database.trim().to_string());
                                this.active_connection_id = Some(cid);
                                // Keep object keys and continuation tokens tied to the original bucket.
                                if this.tabs.get(this.active_tab_idx).is_some_and(|tab|
                                    tab.connection_id != Some(cid) && (tab.engine == EngineKind::S3 || engine == EngineKind::S3)
                                ) {
                                    this.new_console_tab(window, cx);
                                    return;
                                }
                                this.ensure_tab_hydrated(this.active_tab_idx, window, cx);
                                if let Some(tab) = this.tabs.get_mut(this.active_tab_idx) {
                                    tab.connection_id = Some(cid);
                                    tab.database_name = db_opt;
                                    tab.engine = engine.clone();
                                    let lang = match engine.query_language() {
                                        database_domain::QueryLanguage::Sql => "sql",
                                        database_domain::QueryLanguage::MongoJson => "json",
                                        database_domain::QueryLanguage::RedisCommand | database_domain::QueryLanguage::S3 | database_domain::QueryLanguage::Service => "plaintext",
                                    };
                                    if let Some(ed) = &tab.editor {
                                        ed.update(cx, |ed, cx| {
                                            ed.set_highlighter(lang, cx);
                                        });
                                    }
                                }
                                let name = prof.name.clone();
                                this.ensure_catalog_loaded(cid);
                                this.sync_completion_context();
                                this.status_notice = format!("Bound console to {name}");
                                this.schedule_console_save(window, cx);
                                cx.notify();
                            }),
                        ));
                    }
                    card = card.child(sep()).child(menu_entry(
                        "wctx-conn-add-more",
                        "New Connection...".into(),
                        String::new(),
                        false,
                        Box::new(|this, window, cx| {
                            this.open_connection_modal_focused(window, cx);
                        }),
                    ));
                }
            }
            WorkspaceMenuTarget::DatabaseSwitcher(cid) => {
                let active_db = self
                    .manager
                    .get_session(cid)
                    .and_then(|s| s.active_database())
                    .or_else(|| {
                        self.profiles
                            .iter()
                            .find(|p| p.id == cid)
                            .map(|p| p.database.clone())
                            .filter(|d| !d.is_empty())
                    });
                let engine = self
                    .profiles
                    .iter()
                    .find(|p| p.id == cid)
                    .map(|p| p.engine.clone())
                    .unwrap_or(EngineKind::MySql);
                let mut candidates: Vec<String> = Vec::new();
                if let Some(cat) = self.catalogs.get(&cid) {
                    if matches!(engine, EngineKind::PostgreSql | EngineKind::SqlServer) {
                        for db in &cat.databases {
                            for sc in &db.schemas {
                                if !candidates.contains(&sc.name) {
                                    candidates.push(sc.name.clone());
                                }
                            }
                        }
                    } else {
                        for db in &cat.databases {
                            if !candidates.contains(&db.name) {
                                candidates.push(db.name.clone());
                            }
                        }
                    }
                }
                if candidates.is_empty() {
                    card = card.child(menu_entry(
                        "wctx-db-refresh",
                        "Connect & Load Databases...".into(),
                        String::new(),
                        false,
                        Box::new(move |this, window, cx| {
                            this.connect_profile(cid, false, window, cx);
                        }),
                    ));
                } else {
                    for (db_ix, db_name) in candidates.into_iter().take(48).enumerate() {
                        let is_cur = active_db.as_deref() == Some(db_name.as_str());
                        let label = if is_cur {
                            format!("✓ {db_name}")
                        } else {
                            format!("  {db_name}")
                        };
                        let db_target = db_name.clone();
                        card = card.child(menu_entry_el(
                            ("wctx-db", db_ix).into(),
                            label.into(),
                            if is_cur { "active".to_string() } else { String::new() },
                            false,
                            Box::new(move |this, window, cx| {
                                this.switch_active_database(cid, db_target.clone(), window, cx);
                            }),
                        ));
                    }
                }
            }
        }

        let vp = window.viewport_size();
        deferred(
            anchored()
                .position(gpui::point(px(0.0), px(0.0)))
                .child(
                    div()
                        .id("ws-context-backdrop")
                        .w(vp.width)
                        .h(vp.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.context_menu = None;
                                cx.notify();
                            }),
                        )
                        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                        .child(
                            anchored()
                                .position(cm.position)
                                .anchor(Corner::TopLeft)
                                .snap_to_window_with_margin(px(8.0))
                                .child(card),
                        ),
                ),
        )
        .with_priority(4)
    }

    pub(super) fn render_shortcuts_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let modal_h = px(540.0).min((window.viewport_size().height - px(80.0)).max(px(240.0)));
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            600.0,
            v_flex()
                .h(modal_h)
                .min_h_0()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child("Kosh Keyboard Shortcuts (Customizable)"),
                        )
                        .child(
                            Button::new("close-kb-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(self.render_shortcut_editor(theme, "modal-kb", cx)),
        ))
        .into_any_element()
    }

    pub(super) fn render_connection_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(modal) = &self.connection_modal else {
            return div().into_any_element();
        };
        let ext_drivers = self.manager.list_external_drivers();
        let brand = engine_color(&modal.engine);
        let eng_icon = engine_icon(&modal.engine);
        let eng_focused = modal.engine_focus.is_focused(window);
        let env_focused = modal.env_focus.is_focused(window);
        let tls_focused = modal.tls_focus.is_focused(window);
        let ro_focused = modal.ro_focus.is_focused(window);
        let resource_focused = modal.resource_focus.is_focused(window);
        let save_focused = modal.save_focus.is_focused(window);

        let field_label = |txt: &'static str| {
            div()
                .text_size(rems(0.86))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(txt)
        };
        let s3 = modal.engine == EngineKind::S3;
        let service = modal.engine.is_service();
        let db_label = match modal.engine {
            EngineKind::S3 => "Bucket",
            EngineKind::RabbitMq => "Virtual host",
            EngineKind::Jenkins => "Context path (optional)",
            EngineKind::Kubernetes => "Namespace",
            EngineKind::MongoDb => "Default Database",
            EngineKind::Redis | EngineKind::Valkey => "Logical DB Index",
            _ => "Database / Schema",
        };
        let seg_r = r_sm(cx);

        let body_max_h = (f32::from(window.viewport_size().height) - 210.0).clamp(180.0, 460.0);
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            680.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .pb_1()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.65))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded(r_md(cx))
                                        .bg(brand.opacity(0.16))
                                        .border_1()
                                        .border_color(brand.opacity(0.45))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(brand)
                                        .child(Icon::new(eng_icon).size(px(16.0))),
                                )
                                .child(
                                    v_flex()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .text_size(rems(0.92))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(if modal.editing_profile_id.is_some() {
                                                    "Edit Connection"
                                                } else {
                                                    "New Connection"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.84))
                                                .text_color(theme.text_muted)
                                                .child(if s3 {
                                                    "Amazon S3 · Read only · LIST [prefix] or GET <full key>".to_owned()
                                                } else if service {
                                                    format!("{} · Read only · {}", modal.engine.display_name(), modal.engine.service_collections().join(", "))
                                                } else {
                                                    format!("{} · Configure host credentials or parse a connection URI", modal.engine.display_name())
                                                }),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-conn-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .id("conn-modal-body-scroll")
                        .pr_3()
                        .max_h(px(body_max_h))
                        .min_h_0()
                        .overflow_scrollbar()
                        .pb_2()
                        .gap_2p5()
                        .child(
                            v_flex()
                                .id("conn-engine-group")
                                .track_focus(&modal.engine_focus)
                                .gap_1p5()
                                .p_2()
                                .rounded(r_md(cx))
                                .bg(theme.bg_base.opacity(0.55))
                        .border_1()
                        .border_color(if eng_focused {
                            theme.accent
                        } else {
                            theme.border.opacity(0.6)
                        })
                        .focus_ring(eng_focused, px(0.), window, cx)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(field_label("Database Engine"))
                                .child(
                                    div()
                                        .text_size(rems(0.82))
                                        .text_color(if eng_focused {
                                            theme.accent
                                        } else {
                                            theme.text_muted
                                        })
                                        .child("← / → arrows or click"),
                                ),
                        )
                        .child(render_engine_pills(
                            &modal.engine,
                            &ext_drivers,
                            theme,
                            cx,
                            {
                                let ws = cx.entity().clone();
                                Rc::new(move |eng, window, cx| {
                                    ws.update(cx, |this, cx| {
                                        if let Some(m) = &mut this.connection_modal {
                                            m.select_engine(eng, window, cx);
                                            cx.notify();
                                        }
                                    });
                                })
                            },
                        )),
                )
                .when(!s3 && !service, |col| col.child(
                    v_flex()
                        .gap_1()
                        .child(field_label("Connection URI · overrides host and port"))
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(div().flex_1().child(Input::new(&modal.uri_input).with_size(Size::Small)))
                                .child(
                                    Button::new("parse-uri-btn")
                                        .outline()
                                        .with_size(Size::Small)
                                        .icon(IconName::Zap)
                                        .label("Parse URI")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(m) = &mut this.connection_modal {
                                                m.apply_uri(window, cx);
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                ))
                .child(
                    h_flex()
                        .gap_2p5()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(field_label("Connection Name"))
                                .child(Input::new(&modal.name_input).with_size(Size::Small)),
                        )
                        .child(
                            v_flex()
                                .w(px(195.0))
                                .gap_1()
                                .child(field_label(db_label))
                                .child(Input::new(&modal.db_input).with_size(Size::Small)),
                        ),
                )
                .when(s3, |col| col.child(
                    h_flex()
                        .gap_2p5()
                        .child(
                            v_flex().flex_1().gap_1()
                                .child(field_label("Region"))
                                .child(Input::new(&modal.region_input).with_size(Size::Small)),
                        )
                        .child(
                            v_flex().flex_1().gap_1()
                                .child(field_label("Object prefix"))
                                .child(Input::new(&modal.prefix_input).with_size(Size::Small)),
                        ),
                ))
                .when(!modal.engine.is_embedded(), |col| {
                    col.child(
                        h_flex()
                            .gap_2p5()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(field_label(if s3 { "Endpoint host · leave blank for AWS" } else { "Host" }))
                                    .child(Input::new(&modal.host_input).with_size(Size::Small)),
                            )
                            .child(
                                v_flex()
                                    .w(px(110.0))
                                    .gap_1()
                                    .child(field_label("Port"))
                                    .child(Input::new(&modal.port_input).with_size(Size::Small)),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2p5()
                            .when(modal.engine != EngineKind::Kubernetes, |row| row.child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(field_label(if s3 { "Access key ID" } else { "Username" }))
                                    .child(Input::new(&modal.user_input).with_size(Size::Small)),
                            ))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(field_label(match modal.engine {
                                        EngineKind::S3 => "Secret access key",
                                        EngineKind::Jenkins => "API token",
                                        EngineKind::RabbitMq => "Password",
                                        EngineKind::Kubernetes => "Bearer token",
                                        _ => "Password / Token",
                                    }))
                                    .child(Input::new(&modal.pass_input).with_size(Size::Small)),
                            ),
                    )
                })
                .when(modal.engine.is_embedded() || modal.engine == EngineKind::LibSql, |col| {
                    col.child(
                        v_flex()
                            .gap_1()
                            .child(field_label(if modal.engine == EngineKind::LibSql { "Database URL or local path" } else { "Database file or :memory:" }))
                            .child(Input::new(&modal.file_input).with_size(Size::Small)),
                    )
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_2p5()
                        .items_center()
                        .justify_between()
                        .child(
                            h_flex()
                                .id("conn-env-group")
                                .track_focus(&modal.env_focus)
                                .p(px(2.0))
                                .gap_0p5()
                                .rounded(seg_r)
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(if env_focused { theme.accent } else { theme.border })
                                .focus_ring(env_focused, px(0.), window, cx)
                                .children(
                                    [
                                        EnvironmentTag::Local,
                                        EnvironmentTag::Development,
                                        EnvironmentTag::Staging,
                                        EnvironmentTag::Production,
                                    ]
                                    .into_iter()
                                    .map(|tag| {
                                        let active = modal.environment == tag;
                                        let dot = environment_color(tag, theme);
                                        h_flex()
                                            .id(SharedString::from(format!("env-{}", tag.label())))
                                            .h(px(22.0))
                                            .px_1p5()
                                            .gap_1()
                                            .items_center()
                                            .rounded(r_xs(cx))
                                            .cursor_pointer()
                                            .bg(if active {
                                                dot.opacity(0.20)
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .border_1()
                                            .border_color(if active {
                                                dot.opacity(0.75)
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .hover(|s| {
                                                s.bg(if active { dot.opacity(0.24) } else { theme.bg_header })
                                            })
                                            .text_size(rems(0.84))
                                            .font_weight(if active {
                                                gpui::FontWeight::SEMIBOLD
                                            } else {
                                                gpui::FontWeight::MEDIUM
                                            })
                                            .text_color(if active {
                                                theme.text_primary
                                            } else {
                                                theme.text_secondary
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(m) = &mut this.connection_modal {
                                                    m.environment = tag;
                                                    cx.notify();
                                                }
                                            }))
                                            .child(div().size(px(6.0)).rounded(r_pill(cx)).bg(dot))
                                            .child(tag.label())
                                    }),
                                ),
                        )
                        .child(
                            h_flex()
                                .id("conn-tls-group")
                                .track_focus(&modal.tls_focus)
                                .p(px(2.0))
                                .gap_0p5()
                                .items_center()
                                .rounded(seg_r)
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(if tls_focused { theme.accent } else { theme.border })
                                .focus_ring(tls_focused, px(0.), window, cx)
                                .child(
                                    div()
                                        .px_1p5()
                                        .flex()
                                        .items_center()
                                        .text_color(theme.text_muted)
                                        .child(Icon::new(IconName::DbShield).size(px(13.0))),
                                )
                                .children(
                                    modal.tls_modes().iter().copied()
                                        .map(|tls| {
                                            let active = modal.tls_mode == tls;
                                            div()
                                                .id(SharedString::from(format!("tls-{}", tls.as_str())))
                                                .h(px(22.0))
                                                .px_1p5()
                                                .flex()
                                                .items_center()
                                                .rounded(r_xs(cx))
                                                .cursor_pointer()
                                                .bg(if active {
                                                    theme.selection_bg
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .border_1()
                                                .border_color(if active {
                                                    theme.selection_border
                                                } else {
                                                    gpui::transparent_black()
                                                })
                                                .hover(|s| s.bg(theme.bg_header))
                                                .text_size(rems(0.84))
                                                .font_weight(if active {
                                                    gpui::FontWeight::SEMIBOLD
                                                } else {
                                                    gpui::FontWeight::MEDIUM
                                                })
                                                .text_color(if active {
                                                    theme.text_primary
                                                } else {
                                                    theme.text_secondary
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(m) = &mut this.connection_modal {
                                                        m.tls_mode = tls;
                                                        cx.notify();
                                                    }
                                                }))
                                                .child(if s3 || service {
                                                    if tls == database_domain::TlsMode::Disable { "HTTP · local" } else { "HTTPS" }
                                                } else { tls.as_str() })
                                        }),
                                ),
                        )
                        .when(!s3 && !service, |row| row.child(
                            h_flex()
                                .id("conn-ro-group")
                                .track_focus(&modal.ro_focus)
                                .flex_none()
                                .min_w(rems(8.5))
                                .min_h(px(26.0))
                                .px_2()
                                .rounded(seg_r)
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(if ro_focused {
                                    theme.accent
                                } else if modal.read_only {
                                    theme.warning.opacity(0.65)
                                } else {
                                    theme.border
                                })
                                .focus_ring(ro_focused, px(0.), window, cx)
                                .items_center()
                                .child(
                                    Switch::new("conn-ro-sw")
                                        .w_full()
                                        .with_size(Size::Small)
                                        .checked(modal.read_only)
                                        .label("Read only")
                                        .on_click(cx.listener(|this, val, _, cx| {
                                            if let Some(m) = &mut this.connection_modal {
                                                m.read_only = *val;
                                                cx.notify();
                                            }
                                        })),
                                ),
                        )),
                )
                .when(modal.has_process_control(cx), |body| {
                    body.child(
                        h_flex()
                            .id("conn-process")
                            .min_h(px(26.0))
                            .track_focus(&modal.resource_focus)
                            .focus_ring(resource_focused, px(0.), window, cx)
                            .rounded(seg_r)
                            .gap_1()
                            .flex_wrap()
                            .items_center()
                            .child(field_label("SQLite process"))
                            .children([
                                (false, if modal.engine == EngineKind::Sqlite { "In app" } else { "Shared" }, "Use less memory. Each profile keeps a separate database handle."),
                                (true, "Dedicated", "Separate process for this connection. Allows ATTACH and global SQLite settings."),
                            ].into_iter().map(|(isolated, label, hint)| {
                                let button = Button::new(label)
                                    .compact().with_size(Size::XSmall).label(label).tooltip(hint);
                                (if isolated == modal.sqlite_isolated() { button.primary() } else { button.outline() })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(m) = &mut this.connection_modal {
                                            m.set_sqlite_isolated(isolated);
                                            m.resource_focus.focus(window);
                                            cx.notify();
                                        }
                                    }))
                            })),
                    )
                })
                .child(div().text_xs().text_color(theme.text_muted).child(
                    match modal.engine {
                        EngineKind::RabbitMq => "Use the management API port. The default virtual host is /.",
                        EngineKind::Jenkins => "Use a read-only API token. For Jenkins at /jenkins, enter /jenkins as the context path.",
                        EngineKind::Kubernetes => "Use a token with list access in this namespace. Secrets are never listed.",
                        EngineKind::S3 => "Leave both access keys blank for public access. The prefix limits which objects you can browse.",
                        EngineKind::MongoDb => "One shared session. MongoDB also opens a monitoring socket.",
                        EngineKind::Sqlite | EngineKind::DuckDb => "All tabs for this file share one session.",
                        _ => "All tabs share one session per address. Disconnect before switching profiles.",
                    },
                ))
                .when(modal.has_idle_control(cx), |body| {
                    let current = modal.idle_seconds();
                    let presets = crate::dialog_states::ConnectionModalState::IDLE_PRESETS;
                    let custom = !presets.iter().any(|(secs, _)| *secs == current);
                    body.child(
                        h_flex()
                            .id("conn-idle")
                            .min_h(px(26.0))
                            .track_focus(&modal.resource_focus)
                            .focus_ring(resource_focused, px(0.), window, cx)
                            .rounded(seg_r)
                            .gap_1()
                            .flex_wrap()
                            .items_center()
                            .child(field_label("Release idle browsing connections after"))
                            .when(custom, |row| row.child(
                                div().text_size(rems(0.86)).text_color(theme.accent)
                                    .child(format!("{current} sec"))
                            ))
                            .children(presets.into_iter().map(|(secs, label)| {
                                let button = Button::new(SharedString::from(format!("idle-{secs}")))
                                    .compact()
                                    .with_size(Size::XSmall)
                                    .label(label)
                                    .tooltip("Browsing reconnects on demand. SQL and console commands keep the session open.");
                                (if secs == current { button.primary() } else { button.outline() })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(m) = &mut this.connection_modal {
                                            m.set_idle_seconds(secs);
                                            m.resource_focus.focus(window);
                                            cx.notify();
                                        }
                                    }))
                            })),
                    )
                }),
                )
                .when(modal.editing_profile_id.is_some_and(|id| self.manager.is_connected(id) || self.connecting_ids.contains_key(&id)), |col| {
                    col.child(div().text_xs().text_color(theme.warning)
                        .child("Saving closes the current session. Finish any transactions first."))
                })
                .when_some(modal.status.as_ref(), |col, (is_err, msg)| {
                    let tone = if *is_err { theme.danger } else { theme.success };
                    let icon = if *is_err {
                        IconName::CircleX
                    } else {
                        IconName::CircleCheck
                    };
                    col.child(
                        h_flex()
                            .px_2p5()
                            .py_1p5()
                            .gap_1p5()
                            .items_center()
                            .rounded(r_sm(cx))
                            .bg(tone.opacity(0.14))
                            .border_1()
                            .border_color(tone.opacity(0.5))
                            .text_size(rems(0.86))
                            .text_color(tone)
                            .child(Icon::new(icon).size(px(14.0)))
                            .child(msg.clone()),
                    )
                })
                .child(
                    h_flex()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border.opacity(0.65))
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(rems(0.84))
                                .text_color(theme.text_muted)
                                .min_w_0().truncate().child("Shift + Enter saves offline"),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("cancel-conn-modal")
                                        .outline()
                                        .with_size(Size::Small)
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_all_modals(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .track_focus(&modal.offline_focus)
                                        .rounded(r_sm(cx))
                                        .focus_ring(modal.offline_focus.is_focused(window), px(0.), window, cx)
                                        .child(Button::new("save-offline")
                                            .outline().tab_stop(false).with_size(Size::Small)
                                            .label("Save offline")
                                            .tooltip("Save without opening a connection · Shift + Enter")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save_connection_modal(false, window, cx);
                                            }))),
                                )
                                .child(
                                    div()
                                        .track_focus(&modal.save_focus)
                                        .rounded(r_sm(cx))
                                        .focus_ring(save_focused, px(0.), window, cx)
                                        .child(
                                            Button::new("save-and-connect")
                                                .primary()
                                                .tab_stop(false)
                                                .with_size(Size::Small)
                                                .icon(IconName::Check)
                                                .label("Save & connect")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.save_connection_modal(true, window, cx);
                                                })),
                                        ),
                                ),
                        ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_table_designer_modal(
        &mut self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(modal) = &mut self.table_designer_modal else {
            return div().into_any_element();
        };
        let ddl_preview = modal.preview_ddl(cx);
        let cols = modal.draft.columns.clone();

        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            640.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .text_color(engine_color(&modal.engine))
                                        .child(Icon::new(engine_icon(&modal.engine)).size(px(15.0))),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child("Visual DDL Table Designer"),
                                ),
                        )
                        .child(
                            Button::new("close-td-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().text_xs().child("Table Name:"))
                        .child(div().flex_1().child(Input::new(&modal.table_name_input).with_size(Size::Small))),
                )
                .child(
                    v_flex()
                        .p_2()
                        .gap_1()
                        .rounded(r_md(cx))
                        .bg(theme.bg_surface)
                        .border_1()
                        .border_color(theme.border)
                        .children(cols.into_iter().enumerate().map(|(i, c)| {
                            h_flex()
                                .justify_between()
                                .text_xs()
                                .child(format!(
                                    "{} · {} {}{}",
                                    c.name,
                                    c.data_type,
                                    if c.is_primary_key { "[PK] " } else { "" },
                                    if !c.nullable { "NOT NULL" } else { "NULL" }
                                ))
                                .child(
                                    Button::new(SharedString::from(format!("rm-col-{i}")))
                                        .outline()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Minus)
                                        .label("Remove")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(m) = &mut this.table_designer_modal
                                                && i < m.draft.columns.len()
                                            {
                                                m.draft.columns.remove(i);
                                                cx.notify();
                                            }
                                        })),
                                )
                        })),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&modal.new_col_name_input).with_size(Size::Small)))
                        .child(div().w(px(140.0)).child(Input::new(&modal.new_col_type_input).with_size(Size::Small)))
                        .child(
                            Switch::new("td-pk-sw")
                                .with_size(Size::Small)
                                .checked(modal.new_col_pk)
                                .label("PK")
                                .on_click(cx.listener(|this, v, _, cx| {
                                    if let Some(m) = &mut this.table_designer_modal {
                                        m.new_col_pk = *v;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new("td-add-col")
                                .outline()
                                .with_size(Size::Small)
                                .icon(IconName::Plus)
                                .label("Column")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(m) = &mut this.table_designer_modal {
                                        m.add_column(window, cx);
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .id("td-ddl-scroll")
                        .p_2()
                        .max_h(px(220.0))
                        .overflow_scrollbar()
                        .rounded(r_sm(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(
                            TextView::markdown(
                                "td-ddl-preview-md",
                                format!("```sql\n{ddl_preview}\n```"),
                                window,
                                cx,
                            )
                            .selectable(true),
                        ),
                )
                .child(
                    h_flex().justify_end().gap_2().child(
                        Button::new("td-insert-sql")
                            .primary()
                            .with_size(Size::Small)
                            .icon(IconName::Check)
                            .label("Open DDL in Console")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_all_modals(window, cx);
                                this.insert_snippet_into_active(&ddl_preview, window, cx);
                            })),
                    ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_updates_modal(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let st = self.updater.status();
        let cur_ver = self.updater.current_version().to_string();
        let avail = self.available_release.clone();
        let staged_ready_path = match &st {
            UpdateStatus::ReadyToRestart {
                staged_path,
                auto_relaunched: false,
                ..
            } => Some(staged_path.clone()),
            _ => None,
        };
        let is_busy = matches!(
            &st,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Verifying { .. }
                | UpdateStatus::Installing { .. }
        );

        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            560.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(desktop_application_icon_badge(28.0))
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(format!("Kosh Auto-Update · Current v{cur_ver}")),
                                        )
                                        .child(
                                            div()
                                                .text_size(rems(0.74))
                                                .text_color(theme.text_muted)
                                                .child("SHA-256 verified installers · Automated swap & post-update release notes"),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-upd-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .p_2p5()
                        .gap_1p5()
                        .rounded(r_md(cx))
                        .bg(theme.bg_surface)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(match &st {
                                    UpdateStatus::Errored { .. } => theme.danger,
                                    UpdateStatus::ReadyToRestart { .. } | UpdateStatus::UpToDate { .. } => theme.success,
                                    _ => theme.text_primary,
                                })
                                .child(st.short_label()),
                        )
                        .when_some(
                            match &st {
                                UpdateStatus::Downloading { fraction, .. } => *fraction,
                                UpdateStatus::Verifying { .. } => Some(0.95),
                                UpdateStatus::Installing { .. } => Some(0.98),
                                UpdateStatus::ReadyToRestart { .. } => Some(1.0),
                                _ => None,
                            },
                            |col, frac| {
                                col.child(
                                    div()
                                        .w_full()
                                        .h(px(8.0))
                                        .rounded(r_pill(cx))
                                        .bg(theme.bg_base)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(frac.clamp(0.03, 1.0)))
                                                .bg(theme.accent),
                                        ),
                                )
                            },
                        )
                        .when_some(staged_ready_path.clone(), |col, staged| {
                            let reveal_dir = std::path::Path::new(&staged)
                                .parent()
                                .map(|p| p.to_path_buf())
                                .unwrap_or_else(|| std::path::PathBuf::from(&staged));
                            let open_target = std::path::PathBuf::from(&staged);
                            col.child(
                                v_flex()
                                    .p_2()
                                    .gap_1()
                                    .rounded(r_sm(cx))
                                    .bg(theme.accent_muted)
                                    .border_1()
                                    .border_color(theme.accent.opacity(0.45))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.text_primary)
                                            .child(format!("Verified update ready at: {staged}")),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .child(
                                                Button::new("upd-launch-staged")
                                                    .primary()
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .label("Launch / Open Update")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        open_path_in_os(&open_target);
                                                        this.diagnostics.clear_running_marker();
                                                        cx.quit();
                                                    })),
                                            )
                                            .child(
                                                Button::new("upd-reveal-staged")
                                                    .outline()
                                                    .compact()
                                                    .with_size(Size::XSmall)
                                                    .label("Reveal Folder")
                                                    .on_click(cx.listener(move |_, _, _, _| {
                                                        open_path_in_os(&reveal_dir);
                                                    })),
                                            ),
                                    ),
                            )
                        })
                        .when_some(avail.clone(), |col, rel| {
                            col.child(
                                div()
                                    .pt_1()
                                    .text_xs()
                                    .text_color(theme.text_secondary)
                                    .child(format!(
                                        "Release {} · Asset: {}",
                                        rel.tag_name, rel.asset_name
                                    )),
                            )
                            .child(
                                div()
                                    .id("updater-notes-scroll")
                                    .max_h(px(180.0))
                                    .overflow_scrollbar()
                                    .p_2()
                                    .rounded(r_sm(cx))
                                    .bg(theme.bg_base)
                                    .text_xs()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_color(theme.text_secondary)
                                    .child(
                                        TextView::markdown(
                                            "updater-notes-md",
                                            rel.release_notes,
                                            window,
                                            cx,
                                        )
                                        .selectable(true),
                                    ),
                            )
                        })
                        .when_else(
                            matches!(&st, UpdateStatus::Errored { .. }),
                            |col| {
                                if let UpdateStatus::Errored { message } = &st {
                                    col.child(div().text_xs().text_color(theme.danger).child(message.clone()))
                                } else {
                                    col
                                }
                            },
                            |col| col,
                        ),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            Switch::new("upd-beta-sw")
                                .with_size(Size::Small)
                                .checked(self.prefs.include_beta_updates)
                                .label("Include Beta Channel")
                                .on_click(cx.listener(|this, v, _, cx| {
                                    this.prefs.include_beta_updates = *v;
                                    this.apply_preferences(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Button::new("upd-check-now")
                                        .outline()
                                        .disabled(is_busy)
                                        .with_size(Size::Small)
                                        .label("Check Again")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.trigger_update_check(false, window, cx);
                                        })),
                                )
                                .when_some(
                                    avail.filter(|_| staged_ready_path.is_none()),
                                    |h, rel| {
                                        h.child(
                                            Button::new("upd-dl-install")
                                                .primary()
                                                .disabled(is_busy)
                                                .with_size(Size::Small)
                                                .label(format!("Download & Install v{}", rel.version))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.trigger_update_download_install(
                                                        rel.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                        )
                                    },
                                ),
                        ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_release_notes_modal(
        &self,
        theme: &ResolvedKoshTheme,
        notes: PostUpdateNotes,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let url_open = notes.html_url.clone();
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            560.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(desktop_application_icon_badge(32.0))
                                .child(
                                    v_flex()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child(format!("What's New in Kosh v{}", notes.version)),
                                        )
                                        .when_some(notes.previous_version, |col, prev| {
                                            col.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.success)
                                                    .child(format!("Updated cleanly from v{prev} -> v{}", notes.version)),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            Button::new("close-rn-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .id("whatsnew-notes-scroll")
                        .max_h(px(280.0))
                        .overflow_scrollbar()
                        .p_3()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(theme.text_primary)
                        .child(
                            TextView::markdown(
                                "whatsnew-notes-md",
                                notes.release_notes,
                                window,
                                cx,
                            )
                            .selectable(true),
                        ),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("rn-open-gh")
                                .outline()
                                .with_size(Size::Small)
                                .label("View on GitHub")
                                .on_click(cx.listener(move |_, _, _, _| {
                                    open_url_in_os(&url_open);
                                })),
                        )
                        .child(
                            Button::new("rn-done")
                                .primary()
                                .with_size(Size::Small)
                                .label("Continue")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_crash_report_modal(
        &self,
        theme: &ResolvedKoshTheme,
        report: CrashReport,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let crash_dir = self.diagnostics.crashes_dir().to_path_buf();

        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            620.0,
            v_flex()
                .gap_2p5()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(desktop_application_icon_badge(28.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.danger)
                                        .child("Session diagnostics"),
                                ),
                        )
                        .child(
                            Button::new("close-crash-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_secondary)
                        .child("The GitHub draft includes only the Kosh version and platform. Review copied details for private data before sharing."),
                )
                .child(
                    v_flex()
                        .id("crash-report-scroll")
                        .max_h(px(320.0))
                        .overflow_scrollbar()
                        .p_2p5()
                        .gap_2()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            v_flex()
                                .gap_1()
                                .text_xs()
                                .children([
                                    ("Incident ID", report.incident_id.clone()),
                                    ("App Version", format!("{} ({} / {})", report.app_version, report.os, report.arch)),
                                    ("Location", report.panic_location.clone()),
                                    ("Active Engine", report.active_engine.clone().unwrap_or_else(|| "None".to_string())),
                                    ("Timestamp (UTC)", report.timestamp_utc.clone()),
                                ].into_iter().map(|(k, v)| {
                                    h_flex()
                                        .gap_2()
                                        .items_baseline()
                                        .child(
                                            div()
                                                .w(px(110.0))
                                                .flex_none()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.text_muted)
                                                .child(k),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(theme.text_primary)
                                                .child(v),
                                        )
                                }))
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .p_2()
                                .rounded(r_sm(cx))
                                .bg(theme.deleted_row_bg)
                                .border_1()
                                .border_color(theme.danger.opacity(0.45))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.danger)
                                        .child("Error Message"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .text_color(theme.text_primary)
                                        .child(report.message.clone()),
                                ),
                        )
                        .when(!report.backtrace.is_empty(), |col| {
                            col.child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_secondary)
                                            .child("Stack Trace"),
                                    )
                                    .child(
                                        div()
                                            .p_2()
                                            .rounded(r_sm(cx))
                                            .bg(theme.bg_surface)
                                            .border_1()
                                            .border_color(theme.border)
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_size(rems(0.75))
                                            .text_color(theme.text_secondary)
                                            .child(report.backtrace.clone()),
                                    ),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            Button::new("crash-open-dir")
                                .ghost()
                                .with_size(Size::Small)
                                .label("Open Crash Folder")
                                .on_click(cx.listener(move |_, _, _, _| {
                                    open_path_in_os(&crash_dir);
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Button::new("crash-copy-md")
                                        .outline()
                                        .with_size(Size::Small)
                                        .label("Copy details")
                                        .tooltip("Copy this incident and stack trace without recent events")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let mut details = report.clone();
                                            details.recent_events.clear();
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                format_crash_report_markdown(&details),
                                            ));
                                            this.status_notice =
                                                "Copied incident details. Review before sharing."
                                                    .to_string();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("crash-submit-gh")
                                        .primary()
                                        .with_size(Size::Small)
                                        .label("Open GitHub draft")
                                        .on_click(cx.listener(|_, _, _, _| {
                                            open_url_in_os(&build_github_issue_url());
                                        })),
                                ),
                        ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_commit_diff_modal(
        &self,
        theme: &ResolvedKoshTheme,
        stmts_exec: GridCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preview = stmts_exec.statements.join("\n");
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            580.0,
            v_flex()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(format!("Review changes · {} statements", stmts_exec.statements.len())),
                )
                .child(
                    div()
                        .id("commit-diff-scroll")
                        .p_2p5()
                        .max_h(px(300.0))
                        .overflow_scrollbar()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            TextView::markdown(
                                "commit-diff-sql-md",
                                format!("```sql\n{preview}\n```"),
                                window,
                                cx,
                            )
                            .selectable(true),
                        ),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cancel-commit")
                                .outline()
                                .with_size(Size::Small)
                                .icon(IconName::Close)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        )
                        .child(
                            Button::new("confirm-commit")
                                .primary()
                                .with_size(Size::Small)
                                .icon(IconName::Check)
                                .label("Apply changes")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.execute_commit_statements(stmts_exec.clone(), window, cx);
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_destructive_sql_modal(
        &self,
        theme: &ResolvedKoshTheme,
        modal: DestructiveSqlModalState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preview = modal.sql.clone();
        let tab_id_opt = self.tabs.get(modal.tab_idx).map(|t| t.id);
        let conn_id = modal.connection_id;
        let run_full = modal.run_entire_script;
        let sql_exec = modal.sql.clone();
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.danger.opacity(0.65),
            560.0,
            v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(26.0))
                                        .h(px(26.0))
                                        .rounded(r_sm(cx))
                                        .bg(theme.danger.opacity(0.16))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::new(IconName::TriangleAlert)
                                                .size(px(15.0))
                                                .text_color(theme.danger),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(theme.text_primary)
                                                .child("Confirm Potentially Destructive Command"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.danger)
                                                .child(modal.reason),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("close-destructive-sql")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .id("destructive-sql-scroll")
                        .p_2p5()
                        .max_h(px(260.0))
                        .overflow_scrollbar()
                        .rounded(r_md(cx))
                        .bg(theme.bg_base)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            TextView::markdown(
                                "destructive-sql-md",
                                format!("```sql\n{preview}\n```"),
                                window,
                                cx,
                            )
                            .selectable(true),
                        ),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("cancel-destructive-sql")
                                .outline()
                                .with_size(Size::Small)
                                .label("Cancel (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        )
                        .child(
                            Button::new("confirm-destructive-sql")
                                .danger()
                                .with_size(Size::Small)
                                .icon(IconName::TriangleAlert)
                                .label("Execute Anyway")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(tid) = tab_id_opt
                                        .or_else(|| this.tabs.get(this.active_tab_idx).map(|t| t.id))
                                    {
                                        this.execute_sql_confirmed(
                                            tid,
                                            conn_id,
                                            sql_exec.clone(),
                                            run_full,
                                            window,
                                            cx,
                                        );
                                    } else {
                                        this.close_all_modals(window, cx);
                                    }
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }

    pub(super) fn render_save_query_modal(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(m) = &self.save_query_modal else {
            return div().into_any_element();
        };
        let is_rename = m.existing_id.is_some();
        modal_backdrop(
            cx.listener(|this, _, window, cx| {
                this.close_all_modals(window, cx);
            }),
            modal_card(
            theme.bg_modal,
            theme.border,
            460.0,
            v_flex()
                .gap_3()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(desktop_application_icon_badge(24.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .child(if is_rename {
                                            "Save Query As..."
                                        } else {
                                            "Save Query to Workspace"
                                        }),
                                ),
                        )
                        .child(
                            Button::new("close-sq-modal")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(IconName::Close)
                                .label("Esc")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(theme.text_muted).child("Query Name"))
                        .child(Input::new(&m.name_input).with_size(Size::Small)),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(theme.text_muted).child("Folder / Group"))
                        .child(Input::new(&m.folder_input).with_size(Size::Small)),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("sq-cancel")
                                .outline()
                                .with_size(Size::Small)
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_all_modals(window, cx);
                                })),
                        )
                        .child(
                            Button::new("sq-confirm")
                                .primary()
                                .with_size(Size::Small)
                                .icon(IconName::Check)
                                .label("Save Query")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_save_query_modal(window, cx);
                                })),
                        ),
                ),
        ))
        .into_any_element()
    }
}
