use gpui::{
    Context, InteractiveElement as _, IntoElement, ListHorizontalSizingBehavior, MouseButton,
    MouseDownEvent, ParentElement as _, ScrollDelta, ScrollWheelEvent,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
    rems, uniform_list,
};
use database_domain::format_sql_pretty;
use ui_components::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    scroll::{ScrollableElement as _, Scrollbar},
    text::TextView,
    v_flex,
};

use crate::dock_panel_host::WorkspaceSection;
use crate::saved_query_library::{
    AutoFormatMode, auto_format_text,
};
use crate::structured_value_viewer::{
    build_syntax_folded_lines, render_fold_line_row_opts,
};
use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme, adaptive_control_size, r_pill, r_xs, shortcut_label,
};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

fn filter_lines_locally(text: &str, raw_needle: &str) -> String {
    let needle = raw_needle.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return text.to_string();
    }
    let matched: Vec<&str> = text
        .lines()
        .filter(|line| ui_components::command_palette::fuzzy_matches(&needle, line))
        .collect();
    if matched.is_empty() {
        format!("-- No lines matching '{}'", raw_needle.trim())
    } else {
        matched.join("\n")
    }
}

impl KoshWorkspace {
    pub fn render_dock_section(
        &mut self,
        section: WorkspaceSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme.clone();
        match section {
            WorkspaceSection::Files => self.files_panel(window, cx),
            WorkspaceSection::Explorer => self.sidebar_body(window,cx),
            WorkspaceSection::QueryEditor if self.catalog_visible() => self.catalog_body(window, cx),
            WorkspaceSection::QueryEditor => self.render_editor_pane(&theme, window, cx).into_any_element(),
            WorkspaceSection::DataGrid if self.worksheet() => self.worksheet_panel(window,cx),
            WorkspaceSection::DataGrid if self.browsing() => self.table_panel(window, cx),
            WorkspaceSection::DataGrid => {
                if let Some(tab) = self.tabs.get(self.active_tab_idx)
                    && let Some(grid) = &tab.grid
                {
                    div().size_full().overflow_hidden().child(grid.clone()).into_any_element()
                } else {
                    div().into_any_element()
                }
            }
            WorkspaceSection::Plan => {
                let btn_sz = adaptive_control_size(&self.prefs);
                let show_btn_text = window.viewport_size().width > px(1000.) && self.prefs.toolbar_label_mode != "icons";
                let has_plan = self
                    .tabs
                    .get(self.active_tab_idx)
                    .is_some_and(|t| !t.explain_text.trim().is_empty());
                let raw_plan = self
                    .tabs
                    .get(self.active_tab_idx)
                    .map(|t| t.explain_text.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        "Click 'Explain' in the SQL Console toolbar or 'Run Explain' above to view the execution plan."
                            .to_string()
                    });
                let plan_filter_q = self.plan_filter_input.read(cx).value().to_string();
                let plan_txt = filter_lines_locally(&raw_plan, &plan_filter_q);
                let plan_copy = plan_txt.clone();
                let plan_md = format!("```text\n{}\n```", plan_txt);
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .px_2()
                            .pl(cx.theme().panel_grip_inset().max(px(8.)))
                            .py_1()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(gpui::transparent_black())
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_secondary)
                                            .child(if has_plan {
                                                "Execution Plan"
                                            } else {
                                                "Execution Plan (Not run)"
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .max_w(px(220.0))
                                            .min_w(px(110.0))
                                            .child(
                                                Input::new(&self.plan_filter_input)
                                                    .with_size(btn_sz)
                                                    .prefix(
                                                        Icon::new(IconName::Search)
                                                            .size(px(12.0))
                                                            .text_color(theme.text_muted),
                                                    )
                                                    .cleanable(true),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("plan-wrap-btn")
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::File)
                                            .when(show_btn_text, |b| b.label("Wrap"))
                                            .tooltip("Toggle soft line wrapping")
                                            .map(|b| if self.wrap_fold_lines { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.wrap_fold_lines = !this.wrap_fold_lines;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("plan-run-btn")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Play)
                                            .when(show_btn_text, |b| b.label("Explain"))
                                            .tooltip("Run EXPLAIN on active query")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.explain_active_query(window, cx);
                                            })),
                                    )
                                    .when(has_plan, |bar| {
                                        bar.child(
                                            Button::new("plan-copy-btn")
                                                .ghost()
                                                .compact()
                                                .with_size(btn_sz)
                                                .icon(IconName::Copy)
                                                .when(show_btn_text, |b| b.label("Copy"))
                                                .tooltip("Copy execution plan")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui::ClipboardItem::new_string(
                                                            plan_copy.clone(),
                                                        ),
                                                    );
                                                    this.status_notice =
                                                        "Copied execution plan.".to_string();
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            ),
                    )
                    .child({
                        let wrap = self.wrap_fold_lines;
                        v_flex()
                            .id("plan-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .p_2()
                            .map(|el| {
                                if wrap {
                                    el.overflow_y_scrollbar()
                                } else {
                                    el.overflow_scrollbar()
                                }
                            })
                            .child(
                                TextView::markdown("plan-text-md", plan_md, window, cx)
                                    .selectable(true),
                            )
                    })
                    .into_any_element()
            }
            WorkspaceSection::SqlDiff => {
                let btn_sz = adaptive_control_size(&self.prefs);
                let show_btn_text = window.viewport_size().width > px(1000.) && self.prefs.toolbar_label_mode != "icons";
                let (stmts, diff_err, staged_count, target_tbl) =
                    match self.tabs.get(self.active_tab_idx) {
                        Some(t) => match &t.grid {
                            Some(grid) => {
                                let g = grid.read(cx);
                                let count = g.staged_change_count();
                                let tbl = g.source_table_name();
                                match g.preview_staged_sql() {
                                    Ok(s) => (s, None, count, tbl),
                                    Err(e) => (Vec::new(), Some(e), count, tbl),
                                }
                            }
                            None => (Vec::new(), None, 0, None),
                        },
                        None => (Vec::new(), None, 0, None),
                    };
                let raw_txt = if !stmts.is_empty() {
                    stmts.join("\n")
                } else if let Some(err) = diff_err.filter(|_| staged_count > 0) {
                    format!(
                        "-- {staged_count} staged cell edit(s) pending, cannot generate single-table SQL:\n-- {err}"
                    )
                } else {
                    "-- No pending grid mutations.\n-- Double-click any cell (or press Enter / Edit) to modify cells and preview SQL here."
                        .to_string()
                };
                let diff_q = self.diff_filter_input.read(cx).value().to_string();
                let txt = filter_lines_locally(&raw_txt, &diff_q);
                let diff_md = format!("```sql\n{}\n```", txt);
                let active_grid = self
                    .tabs
                    .get(self.active_tab_idx)
                    .and_then(|t| t.grid.clone());
                let statement_count = stmts.len();
                let commit = self.tabs.get(self.active_tab_idx)
                    .filter(|_| !stmts.is_empty())
                    .map(|tab| GridCommit::new(tab, stmts));
                let txt_copy = txt.clone();
                let tbl_suffix = target_tbl
                    .as_ref()
                    .map(|n| format!(" · {n}"))
                    .unwrap_or_default();
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .px_2()
                            .pl(cx.theme().panel_grip_inset().max(px(8.)))
                            .py_1()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(gpui::transparent_black())
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(if staged_count > 0 {
                                                theme.warning
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(if statement_count != 0 {
                                                format!(
                                                    "{} pending statement(s){tbl_suffix}",
                                                    statement_count
                                                )
                                            } else if staged_count > 0 {
                                                format!("{staged_count} staged edit(s){tbl_suffix}")
                                            } else {
                                                "Staged SQL Diff".to_string()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .max_w(px(220.0))
                                            .min_w(px(110.0))
                                            .child(
                                                Input::new(&self.diff_filter_input)
                                                    .with_size(btn_sz)
                                                    .prefix(
                                                        Icon::new(IconName::Search)
                                                            .size(px(12.0))
                                                            .text_color(theme.text_muted),
                                                    )
                                                    .cleanable(true),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .when(commit.is_some(), |bar| {
                                        bar.child(
                                            Button::new("diff-copy-btn")
                                                .ghost()
                                                .compact()
                                                .with_size(btn_sz)
                                                .icon(IconName::Copy)
                                                .when(show_btn_text, |b| b.label("Copy"))
                                                .tooltip("Copy generated SQL diff")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui::ClipboardItem::new_string(
                                                            txt_copy.clone(),
                                                        ),
                                                    );
                                                    this.status_notice =
                                                        "Copied SQL Diff statements."
                                                            .to_string();
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .when(staged_count > 0, |bar| {
                                        bar.when_some(active_grid, |bar, g| {
                                            bar.child(
                                                Button::new("diff-discard-btn")
                                                    .ghost()
                                                    .compact()
                                                    .with_size(btn_sz)
                                                    .icon(IconName::Close)
                                                    .when(show_btn_text, |b| b.label("Discard"))
                                                    .tooltip("Discard staged edits")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        g.update(cx, |grid, cx| {
                                                            grid.discard_staged(cx);
                                                        });
                                                        this.status_notice =
                                                            "Discarded pending grid mutations."
                                                                .to_string();
                                                        cx.notify();
                                                    })),
                                            )
                                        })
                                        .when_some(commit, |bar, stmts_exec| {
                                            bar.child(
                                                Button::new("diff-commit-btn")
                                                    .primary()
                                                    .compact()
                                                    .with_size(btn_sz)
                                                    .icon(IconName::Check)
                                                    .label(if show_btn_text {
                                                        "Commit"
                                                    } else {
                                                        ""
                                                    })
                                                    .tooltip("Commit pending transaction")
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.execute_commit_statements(
                                                                stmts_exec.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                        })
                                    }),
                            ),
                    )
                    .child({
                        let wrap = self.wrap_fold_lines;
                        v_flex()
                            .id("diff-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .p_2()
                            .map(|el| {
                                if wrap {
                                    el.overflow_y_scrollbar()
                                } else {
                                    el.overflow_scrollbar()
                                }
                            })
                            .child(
                                TextView::markdown("diff-text-md", diff_md, window, cx)
                                    .selectable(true),
                            )
                    })
                    .into_any_element()
            }
            WorkspaceSection::History => {
                let btn_sz = adaptive_control_size(&self.prefs);
                let show_btn_text = window.viewport_size().width > px(1000.) && self.prefs.toolbar_label_mode != "icons";
                let limit = self.prefs.max_history_entries;
                let hist_q = self.history_filter_input.read(cx).value().trim().to_ascii_lowercase();
                let filtered_indices: std::sync::Arc<Vec<usize>> = std::sync::Arc::new(
                    self.history
                        .iter()
                        .enumerate()
                        .filter(|(_, h)| {
                            hist_q.is_empty()
                                || ui_components::command_palette::fuzzy_matches(&hist_q, &h.sql)
                                || ui_components::command_palette::fuzzy_matches(
                                    &hist_q,
                                    &h.sql_preview,
                                )
                                || ui_components::command_palette::fuzzy_matches(&hist_q, &h.engine)
                                || h.database_name.as_deref().is_some_and(|d| {
                                    ui_components::command_palette::fuzzy_matches(&hist_q, d)
                                })
                                || h.connection_name.as_deref().is_some_and(|c| {
                                    ui_components::command_palette::fuzzy_matches(&hist_q, c)
                                })
                                || h.error.as_deref().is_some_and(|e| {
                                    ui_components::command_palette::fuzzy_matches(&hist_q, e)
                                })
                        })
                        .map(|(ix, _)| ix)
                        .collect(),
                );
                let filtered_list = filtered_indices.clone();
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .px_2()
                            .pl(cx.theme().panel_grip_inset().max(px(8.)))
                            .py_1()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(gpui::transparent_black())
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_secondary)
                                            .child(if hist_q.is_empty() {
                                                format!("History ({}/{})", self.history.len(), limit)
                                            } else {
                                                format!(
                                                    "History ({}/{})",
                                                    filtered_indices.len(),
                                                    self.history.len()
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .max_w(px(230.0))
                                            .min_w(px(110.0))
                                            .child(
                                                Input::new(&self.history_filter_input)
                                                    .with_size(btn_sz)
                                                    .prefix(
                                                        Icon::new(IconName::Search)
                                                            .size(px(12.0))
                                                            .text_color(theme.text_muted),
                                                    )
                                                    .cleanable(true),
                                            ),
                                    ),
                            )
                            .when(!self.history.is_empty(), |bar| {
                                bar.child(
                                    Button::new("hist-clear-btn")
                                        .ghost()
                                        .compact()
                                        .with_size(btn_sz)
                                        .icon(IconName::Delete)
                                        .when(show_btn_text, |b| b.label("Clear"))
                                        .tooltip("Clear query history")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.history.clear();
                                            save_history(
                                                this.extensions.config_dir(),
                                                &this.history,
                                                this.prefs.max_history_entries,
                                            );
                                            this.status_notice =
                                                "Cleared persisted query history.".to_string();
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child({
                        let hist_len = filtered_indices.len();
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .when(hist_len == 0, |col| {
                                col.child(
                                    div()
                                        .p_3()
                                        .text_xs()
                                        .text_color(theme.text_muted)
                                        .child(if self.history.is_empty() {
                                            "No query history recorded yet."
                                        } else {
                                            "No history entries match filter."
                                        }),
                                )
                            })
                            .when(hist_len > 0, |col| {
                                col.child(
                                    uniform_list(
                                        "hist-vlist",
                                        hist_len,
                                        cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                                            let theme = this.theme.clone();
                                            let mono = cx.theme().mono_font_family.clone();
                                            let btn_sz = adaptive_control_size(&this.prefs);
                                            let r_b = r_xs(cx);
                                            let items: Vec<_> = range
                                                .filter_map(|v_ix| {
                                                    let real_ix = *filtered_list.get(v_ix)?;
                                                    this.history.get(real_ix).cloned().map(|h| (real_ix, h))
                                                })
                                                .collect();
                                            items
                                                .into_iter()
                                                .map(|(ix, h)| {
                                                    let sql_to_load = if h.sql.is_empty() {
                                                        h.sql_preview.clone()
                                                    } else {
                                                        h.sql.clone()
                                                    };
                                                    let sql_copy = sql_to_load.clone();
                                                    let sql_run = sql_to_load.clone();
                                                    let err_copy = h.error.clone();
                                                    let hist_cid = h.connection_id;
                                                    let hist_db = h.database_name.clone();
                                                    let hist_cid_run = h.connection_id;
                                                    let hist_db_run = h.database_name.clone();
                                                    let target_badge = match (
                                                        h.connection_name.as_deref(),
                                                        h.database_name.as_deref(),
                                                    ) {
                                                        (Some(c), Some(d)) if !c.is_empty() && !d.is_empty() => {
                                                            Some(format!("{c} · {d}"))
                                                        }
                                                        (_, Some(d)) if !d.is_empty() => Some(d.to_string()),
                                                        (Some(c), _) if !c.is_empty() => Some(c.to_string()),
                                                        _ => None,
                                                    };
                                                    h_flex()
                                                        .id(("hist-entry", ix))
                                                        .w_full()
                                                        .min_w_full()
                                                        .h(px(32.0))
                                                        .px_2p5()
                                                        .gap_2()
                                                        .justify_between()
                                                        .items_center()
                                                        .border_b_1()
                                                        .border_color(theme.border.opacity(0.65))
                                                        .bg(theme.bg_surface)
                                                        .rounded(r_b)
                                                        .cursor_pointer()
                                                        .hover(|s| s.bg(theme.bg_elevated))
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            this.ensure_tab_hydrated(this.active_tab_idx, window, cx);
                                                            if let Some(cid) = hist_cid
                                                                && let Some(prof) = this.profiles.iter().find(|p| p.id == cid).cloned()
                                                                && let Some(tab) = this.tabs.get_mut(this.active_tab_idx)
                                                            {
                                                                tab.connection_id = Some(cid);
                                                                tab.engine = prof.engine;
                                                                this.active_connection_id = Some(cid);
                                                                if let Some(ref dbn) = hist_db {
                                                                    tab.database_name = Some(dbn.clone());
                                                                }
                                                            } else if let Some(ref dbn) = hist_db
                                                                && let Some(tab) = this.tabs.get_mut(this.active_tab_idx)
                                                            {
                                                                tab.database_name = Some(dbn.clone());
                                                            }
                                                            if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                                && let Some(editor) = &tab.editor
                                                            {
                                                                let sql_val = sql_to_load.clone();
                                                                editor.update(cx, |ed, cx| {
                                                                    ed.set_value(sql_val, window, cx);
                                                                });
                                                                this.reveal_section(
                                                                    WorkspaceSection::QueryEditor,
                                                                    window,
                                                                    cx,
                                                                );
                                                                this.status_notice =
                                                                    "Loaded query & database target from history."
                                                                        .to_string();
                                                                cx.notify();
                                                            }
                                                        }))
                                                        .child(
                                                            h_flex()
                                                                .gap_2()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .items_center()
                                                                .text_xs()
                                                                .child(
                                                                    div()
                                                                        .flex_none()
                                                                        .text_color(theme.text_muted)
                                                                        .child(h.timestamp.clone()),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex_none()
                                                                        .text_color(theme.accent)
                                                                        .child(h.engine.clone()),
                                                                )
                                                                .when_some(target_badge, |row, lbl| {
                                                                    row.child(
                                                                        div()
                                                                            .flex_none()
                                                                            .max_w(px(190.0))
                                                                            .px_1p5()
                                                                            .py_0p5()
                                                                            .rounded(r_b)
                                                                            .bg(theme.bg_elevated)
                                                                            .border_1()
                                                                            .border_color(theme.border)
                                                                            .text_size(rems(0.72))
                                                                            .text_color(theme.text_secondary)
                                                                            .truncate()
                                                                            .child(lbl),
                                                                    )
                                                                })
                                                                .child(
                                                                    div()
                                                                        .flex_1()
                                                                        .min_w_0()
                                                                        .font_family(mono.clone())
                                                                        .text_color(if h.ok {
                                                                            theme.text_primary
                                                                        } else {
                                                                            theme.danger
                                                                        })
                                                                        .truncate()
                                                                        .child(h.sql_preview.clone()),
                                                                ),
                                                        )
                                                        .child(
                                                            h_flex()
                                                                .flex_none()
                                                                .items_center()
                                                                .gap_1()
                                                                .text_xs()
                                                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                                                .child(
                                                                    if h.ok {
                                                                        div()
                                                                            .text_color(theme.text_muted)
                                                                            .child(format!(
                                                                                "{} rows · {:.1} ms",
                                                                                h.rows, h.duration_ms
                                                                            ))
                                                                            .into_any_element()
                                                                    } else {
                                                                        let err_msg = h
                                                                            .error
                                                                            .clone()
                                                                            .unwrap_or_else(|| "ERR".to_string());
                                                                        div()
                                                                            .max_w(px(280.0))
                                                                            .text_color(theme.danger)
                                                                            .truncate()
                                                                            .child(err_msg)
                                                                            .into_any_element()
                                                                    },
                                                                )
                                                                .when_some(err_copy, |bar, err_s| {
                                                                    bar.child(
                                                                        Button::new(("hist-cp-err", ix))
                                                                            .ghost()
                                                                            .compact()
                                                                            .with_size(btn_sz)
                                                                            .label("Copy Err")
                                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(err_s.clone()));
                                                                                this.status_notice = "Copied query error from history.".to_string();
                                                                                cx.notify();
                                                                            })),
                                                                    )
                                                                })
                                                                .child(
                                                                    Button::new(("hist-run-sql", ix))
                                                                        .ghost()
                                                                        .compact()
                                                                        .with_size(btn_sz)
                                                                        .icon(IconName::Play)
                                                                        .tooltip("Load into SQL Console & Run against saved database")
                                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                                            this.ensure_tab_hydrated(this.active_tab_idx, window, cx);
                                                                            if let Some(cid) = hist_cid_run
                                                                                && let Some(prof) = this.profiles.iter().find(|p| p.id == cid).cloned()
                                                                                && let Some(tab) = this.tabs.get_mut(this.active_tab_idx)
                                                                            {
                                                                                tab.connection_id = Some(cid);
                                                                                tab.engine = prof.engine;
                                                                                this.active_connection_id = Some(cid);
                                                                                if let Some(ref dbn) = hist_db_run {
                                                                                    tab.database_name = Some(dbn.clone());
                                                                                }
                                                                            }
                                                                            if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                                                && let Some(editor) = &tab.editor
                                                                            {
                                                                                let val = sql_run.clone();
                                                                                editor.update(cx, |ed, cx| {
                                                                                    ed.set_value(val, window, cx);
                                                                                });
                                                                                this.run_active_query(window, cx);
                                                                            }
                                                                        })),
                                                                )
                                                                .child(
                                                                    Button::new(("hist-cp-sql", ix))
                                                                        .ghost()
                                                                        .compact()
                                                                        .with_size(btn_sz)
                                                                        .icon(IconName::Copy)
                                                                        .tooltip("Copy SQL from history")
                                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(sql_copy.clone()));
                                                                            this.status_notice = "Copied query from history.".to_string();
                                                                            cx.notify();
                                                                        })),
                                                                ),
                                                        )
                                                        .into_any_element()
                                                })
                                                .collect()
                                        }),
                                    )
                                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                                    .track_scroll(self.history_scroll.clone())
                                    .size_full(),
                                )
                            })
                            .child(Scrollbar::vertical(&self.history_scroll))
                            .child(Scrollbar::horizontal(&self.history_scroll))
                    })
                    .into_any_element()
            }
            WorkspaceSection::Inspector => self.render_inspector_panel(&theme, window, cx).into_any_element(),
            WorkspaceSection::Ddl => {
                let btn_sz = adaptive_control_size(&self.prefs);
                let show_btn_text = window.viewport_size().width > px(1000.) && self.prefs.toolbar_label_mode != "icons";
                let ddl_val = self.ddl_editor.read(cx).value().to_string();
                let ddl_q = self.ddl_filter_input.read(cx).value().trim().to_ascii_lowercase();
                let mono = cx.theme().mono_font_family.clone();
                let r_b = r_xs(cx);
                let ddl_hint = {
                    let trimmed = ddl_val.trim_start();
                    if trimmed.starts_with("// MongoDB") || trimmed.starts_with('{') {
                        Some("json")
                    } else if trimmed.starts_with('#') {
                        Some("yaml")
                    } else {
                        Some("sql")
                    }
                };
                let (fold_lines, all_scopes) =
                    build_syntax_folded_lines(&ddl_val, ddl_hint, &self.ddl_collapsed_scopes);
                v_flex()
                    .size_full()
                    .rounded_bl(cx.theme().panel_radius)
                    .rounded_br(cx.theme().panel_radius)
                    .bg(gpui::transparent_black())
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .px_2()
                            .pl(cx.theme().panel_grip_inset().max(px(8.)))
                            .py_1()
                            .gap_1p5()
                            .border_b_1()
                            .border_color(theme.border)
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w(px(140.0))
                                    .gap_1()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        Button::new("ddl-mode-edit")
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::File)
                                            .when(show_btn_text, |b| b.label("Editor"))
                                            .tooltip("DDL & Routine Editor")
                                            .map(|b| if !self.ddl_fold_mode { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ddl_fold_mode = false;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ddl-mode-fold")
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Layers)
                                            .when(show_btn_text, |b| b.label("Scope View"))
                                            .tooltip("Collapsible Syntax Scope View")
                                            .map(|b| if self.ddl_fold_mode { b.primary() } else { b.ghost() })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.ddl_fold_mode = true;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .max_w(px(210.0))
                                            .min_w(px(105.0))
                                            .child(
                                                Input::new(&self.ddl_filter_input)
                                                    .with_size(btn_sz)
                                                    .prefix(
                                                        Icon::new(IconName::Search)
                                                            .size(px(12.0))
                                                            .text_color(theme.text_muted),
                                                    )
                                                    .cleanable(true),
                                            ),
                                    )
                                    .when(self.ddl_fold_mode, |bar| {
                                        let all_s = all_scopes.clone();
                                        bar.child(
                                            Button::new("ddl-wrap-btn")
                                                .compact()
                                                .with_size(btn_sz)
                                                .label("Wrap")
                                                .map(|b| if self.wrap_fold_lines { b.primary() } else { b.ghost() })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.wrap_fold_lines = !this.wrap_fold_lines;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("ddl-exp-all")
                                                .ghost()
                                                .compact()
                                                .with_size(btn_sz)
                                                .icon(IconName::Plus)
                                                .tooltip("Expand all scopes")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.ddl_collapsed_scopes.clear();
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("ddl-col-all")
                                                .ghost()
                                                .compact()
                                                .with_size(btn_sz)
                                                .icon(IconName::Minus)
                                                .tooltip("Collapse all scopes")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.ddl_collapsed_scopes =
                                                        all_s.iter().cloned().collect();
                                                    cx.notify();
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("ddl-find-btn")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Search)
                                            .tooltip(format!(
                                                "Find inside DDL ({})",
                                                shortcut_label(cx, "find_in_tab")
                                            ))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if this.ddl_fold_mode {
                                                    this.ddl_filter_input
                                                        .update(cx, |inp, cx| inp.focus(window, cx));
                                                } else {
                                                    this.ddl_editor
                                                        .update(cx, |ed, cx| ed.open_search(window, cx));
                                                }
                                            })),
                                    )
                                    .child(
                                        Button::new("ddl-format-btn")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Palette)
                                            .when(show_btn_text, |b| b.label("Format"))
                                            .tooltip("Format DDL / Schema view")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let raw = this.ddl_editor.read(cx).value().to_string();
                                                let out = auto_format_text(&raw, AutoFormatMode::Auto);
                                                let formatted = if out.ok {
                                                    out.formatted
                                                } else {
                                                    format_sql_pretty(&raw)
                                                };
                                                this.ddl_editor.update(cx, |ed, cx| {
                                                    ed.set_value(formatted, window, cx);
                                                });
                                                this.status_notice = "Formatted DDL / Schema view.".to_string();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("ddl-to-console")
                                            .ghost()
                                            .compact()
                                            .with_size(btn_sz)
                                            .icon(IconName::Copy)
                                            .when(show_btn_text, |b| b.label("To Console"))
                                            .tooltip("Insert DDL into SQL Console")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let ddl = this.ddl_editor.read(cx).value().to_string();
                                                this.insert_snippet_into_active(&ddl, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .when(!self.ddl_fold_mode, |col| {
                        col.child(
                            div()
                                .flex_1()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    Input::new(&self.ddl_editor)
                                        .appearance(false)
                                        .h_full()
                                        .bordered(false),
                                ),
                        )
                    })
                    .when(self.ddl_fold_mode, |col| {
                        let ws_ent = cx.entity().clone();
                        let wrap = self.wrap_fold_lines;
                        col.child(
                            v_flex()
                                .id("ddl-fold-scroll")
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .py_1()
                                .map(|el| {
                                    if wrap {
                                        el.overflow_y_scrollbar()
                                    } else {
                                        el.overflow_scrollbar()
                                    }
                                })
                                .children(
                                    fold_lines
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, line)| line.matches_filter(&ddl_q))
                                        .map(|(ix, line)| {
                                            let we = ws_ent.clone();
                                            render_fold_line_row_opts(
                                                line,
                                                ix,
                                                &theme,
                                                mono.clone(),
                                                cx.theme().mono_font_size,
                                                r_b,
                                                wrap,
                                                move |sid, _, cx| {
                                                    we.update(cx, |this, cx| {
                                                        if !this.ddl_collapsed_scopes.insert(sid.clone()) {
                                                            this.ddl_collapsed_scopes.remove(&sid);
                                                        }
                                                        cx.notify();
                                                    });
                                                },
                                            )
                                        }),
                                ),
                        )
                    })
                    .into_any_element()
            }
            WorkspaceSection::Customize => {
                self.render_customize_panel(&theme, window, cx).into_any_element()
            }
            WorkspaceSection::Tools => self.render_tools_and_extensions_panel(&theme, window, cx).into_any_element(),
        }
    }

    pub(super) fn render_editor_pane(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active_tab = self.tabs.get(self.active_tab_idx);
        let s3 = active_tab.is_some_and(|t| t.engine == database_domain::EngineKind::S3);
        let btn_sz = adaptive_control_size(&self.prefs);
        let active_conn_id = active_tab
            .and_then(|t| t.connection_id)
            .or(self.active_connection_id);
        let active_db_label = active_conn_id.and_then(|cid| {
            self.manager
                .get_session(cid)
                .and_then(|s| s.active_database())
                .filter(|d| !d.is_empty())
                .or_else(|| {
                    self.profiles
                        .iter()
                        .find(|p| p.id == cid)
                        .map(|p| p.database.clone())
                        .filter(|d| !d.is_empty())
                })
        });
        let breadcrumb = self.active_table_context.as_ref()
            .filter(|(connection, _, _)| Some(*connection) == active_conn_id)
            .map(|(_, schema, table)| match schema {
                Some(schema) if !schema.is_empty() => format!("{schema}  ›  {table}"),
                _ => table.clone(),
            });

        let tabs_count = self.tabs.len();
        let active_tab_idx = self.active_tab_idx;
        let console_pill_r = r_xs(cx);
        let show_tabs = self.show_document_tabs(cx);
        let actions = |cx: &mut Context<Self>| {
            let show_btn_text = show_tabs && window.viewport_size().width > px(1000.) && self.prefs.toolbar_label_mode != "icons";
            let is_running = active_tab.is_some_and(|t| self.loading_tabs.contains(&t.id));
            let is_dirty = active_tab.is_some_and(|t| t.dirty);
            h_flex()
                .gap_1()
                .flex_shrink_0()
                .items_center()
                .when(active_tab.is_some_and(|t| t.table_context.is_some()), |row| {
                    row.child(
                        Button::new("open-table-view")
                            .ghost()
                            .compact()
                            .with_size(btn_sz)
                            .icon(IconName::Table2)
                            .when(show_btn_text, |b| b.label("Table"))
                            .tooltip("Switch this tab to table view")
                            .on_click(cx.listener(|this, _, w, cx| this.show_table(true, w, cx))),
                    )
                })
                .child(
                    Button::new("run-query-btn")
                        .primary()
                        .with_size(btn_sz)
                        .icon(if is_running {
                            IconName::LoaderCircle
                        } else {
                            IconName::Play
                        })
                        .when(show_btn_text || is_running, |b| {
                            b.label(if is_running { "Running..." } else { "Run" })
                        })
                        .tooltip(if s3 {
                            format!("Run LIST [prefix] or GET <full key> ({})", shortcut_label(cx, "run_query"))
                        } else {
                            format!("Execute statement at cursor ({}) or full script ({})", shortcut_label(cx, "run_query"), shortcut_label(cx, "run_all_query"))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run_editor_query(false, window, cx);
                        })),
                )
                .child(
                    Button::new("console-find-btn")
                        .ghost()
                        .with_size(btn_sz)
                        .icon(IconName::Search)
                        .tooltip(format!(
                            "Find / Replace in editor ({})",
                            shortcut_label(cx, "find_in_tab")
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.ensure_tab_hydrated(this.active_tab_idx, window, cx);
                            if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                && let Some(editor) = &tab.editor
                            {
                                editor.update(cx, |ed, cx| ed.open_search(window, cx));
                            }
                        })),
                )
                .child(
                    Button::new("save-query-btn")
                        .with_size(btn_sz)
                        .icon(IconName::Check)
                        .when(show_btn_text, |b| {
                            b.label(if is_dirty { "Save*" } else { "Save" })
                        })
                        .tooltip(format!(
                            "Save active query ({})",
                            shortcut_label(cx, "save_query")
                        ))
                        .map(|b| if is_dirty { b.outline() } else { b.ghost() })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_active_query(false, window, cx);
                        })),
                )
                .when(!s3, |row| row.child(
                    Button::new("format-sql-btn")
                        .ghost()
                        .with_size(btn_sz)
                        .icon(IconName::Palette)
                        .when(show_btn_text, |b| b.label("Format"))
                        .tooltip(format!(
                            "Format SQL / JSON ({})",
                            shortcut_label(cx, "format_sql")
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.format_active_sql(window, cx);
                        })),
                )
                .child(
                    Button::new("explain-btn")
                        .ghost()
                        .with_size(btn_sz)
                        .icon(IconName::Layers)
                        .when(show_btn_text, |b| b.label("Explain"))
                        .tooltip(format!(
                            "Explain query plan ({})",
                            shortcut_label(cx, "explain_query")
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.explain_active_query(window, cx);
                        })),
                ))
        };

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .when(show_tabs, |col| col.child(
                h_flex()
                    .w_full()
                    .min_h(rems(1.85))
                    .py_0p5()
                    .px_2()
                    .pl(cx.theme().panel_grip_inset().max(px(8.)))
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .bg(gpui::transparent_black())
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .id("console-tab-scroll")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .h_full()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.console_tab_scroll)
                            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                                let delta = match ev.delta {
                                    ScrollDelta::Pixels(p) => {
                                        if f32::from(p.x).abs() > f32::from(p.y).abs() {
                                            f32::from(p.x)
                                        } else {
                                            f32::from(p.y)
                                        }
                                    }
                                    ScrollDelta::Lines(l) => {
                                        (if l.x.abs() > l.y.abs() { l.x } else { l.y }) * 32.0
                                    }
                                };
                                if delta.abs() > 0.01 {
                                    let mut cur = this.console_tab_scroll.offset();
                                    let min_x =
                                        -f32::from(this.console_tab_scroll.max_offset().width)
                                            .max(0.0);
                                    cur.x = px((f32::from(cur.x) + delta).clamp(min_x, 0.0));
                                    this.console_tab_scroll.set_offset(cur);
                                    cx.notify();
                                    cx.stop_propagation();
                                }
                            }))
                            .children(self.tabs.iter().enumerate().filter(|(_, tab)| !tab.minimized).map(|(ix, tab)| {
                                let is_cur = ix == active_tab_idx;
                                let is_tab_loading = self.loading_tabs.contains(&tab.id);
                                let title = tab.title.clone();
                                let show_sep = !is_cur && ix + 1 < tabs_count && ix + 1 != active_tab_idx;
                                let pill_bg = if is_cur {
                                    theme.accent.opacity(0.16)
                                } else {
                                    gpui::transparent_black()
                                };
                                let pill_border = if is_cur {
                                    theme.accent.opacity(0.45)
                                } else {
                                    gpui::transparent_black()
                                };
                                let tab_chip = h_flex()
                                    .id(("tab-item", ix))
                                    .relative()
                                    .h(px(22.0))
                                    .flex_shrink_0()
                                    .items_center()
                                    .px_1p5()
                                    .gap_1()
                                    .rounded(console_pill_r)
                                    .border_1()
                                    .border_color(pill_border)
                                    .bg(pill_bg)
                                    .when(!is_cur, |d| {
                                        d.hover(|s| s.bg(theme.bg_surface))
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.restore_or_focus_console_tab(ix, window, cx);
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.context_menu = Some(WorkspaceContextMenu {
                                                position: ev.position,
                                                target: WorkspaceMenuTarget::QueryTab(ix),
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .when(is_tab_loading, |h| {
                                        h.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(r_pill(cx))
                                                .bg(theme.warning),
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .child(
                                                div()
                                                    .text_size(rems(0.88))
                                                    .font_weight(if is_cur {
                                                        gpui::FontWeight::SEMIBOLD
                                                    } else {
                                                        gpui::FontWeight::NORMAL
                                                    })
                                                    .text_color(if is_cur {
                                                        theme.selection_border
                                                    } else {
                                                        theme.text_muted
                                                    })
                                                    .child(title),
                                            )
                                            .when(tab.dirty, |h| {
                                                h.child(
                                                    div()
                                                        .w(px(6.0))
                                                        .h(px(6.0))
                                                        .rounded(r_pill(cx))
                                                        .bg(theme.accent),
                                                )
                                            }),
                                    )
                                    .when(tabs_count > 1, |h| {
                                        h.child(
                                            div()
                                                .id(("close-tab", ix))
                                                .text_size(rems(0.86))
                                                .text_color(theme.text_muted)
                                                .hover(|s| s.text_color(theme.danger))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    if this.tabs.len() > 1 {
                                                        this.tabs.remove(ix);
                                                        let next = this
                                                            .active_tab_idx
                                                            .min(this.tabs.len() - 1);
                                                        this.activate_console_tab(next, true, window, cx);
                                                        this.schedule_console_save(window, cx);
                                                    }
                                                }))
                                                .child("×"),
                                        )
                                    });
                                if show_sep {
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_1()
                                        .child(tab_chip)
                                        .child(
                                            div()
                                                .w(px(1.0))
                                                .h(px(12.0))
                                                .bg(theme.border),
                                        )
                                        .into_any_element()
                                } else {
                                    tab_chip.into_any_element()
                                }
                            })),
                    )
                    .child(actions(cx)),
            ))
            // With one document the connection row doubles as the editor toolbar.
            .child(
                h_flex()
                    .relative()
                    .w_full()
                    .px_2()
                    .when(!show_tabs, |row| row.pl(cx.theme().panel_grip_inset()))
                    .py_0p5()
                    .gap_1()
                    .bg(theme.bg_base)
                    .border_b_1()
                    .border_color(theme.border)
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .id("console-breadcrumb-scroll")
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .items_center()
                            .overflow_x_scroll()
                            .child({
                                let conn_label = active_conn_id
                                    .and_then(|cid| self.profiles.iter().find(|p| p.id == cid))
                                    .map(|p| format!("{}: {} ▾", p.engine.short_badge(), p.name))
                                    .unwrap_or_else(|| "Select Connection ▾".to_string());
                                let no_conn = active_conn_id.is_none();
                                Button::new("console-conn-switch")
                                    .with_size(btn_sz)
                                    .compact()
                                    .label(conn_label)
                                    .map(|b| if no_conn { b.outline() } else { b.ghost() })
                                    .tooltip("Choose a connection")
                                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                                        this.show_console_info_popover = false;
                                        this.context_menu = Some(WorkspaceContextMenu {
                                            position: ev.position(),
                                            target: WorkspaceMenuTarget::ConnectionSwitcher,
                                        });
                                        cx.notify();
                                    }))
                            })
                            .when(s3, |bar| bar.child(
                                div().text_xs().truncate().text_color(theme.text_muted)
                                    .child(format!("{} · LIST [prefix]   GET <full key>", active_db_label.as_deref().unwrap_or("S3"))),
                            ))
                            .when_some(active_conn_id.filter(|_| !s3), |bar, cid| {
                                let label = active_db_label
                                    .as_deref()
                                    .map(|d| format!("DB: {d} ▾"))
                                    .unwrap_or_else(|| "Select DB ▾".to_string());
                                let no_db = active_db_label.is_none();
                                bar.child(
                                    Button::new("console-db-switch")
                                        .with_size(btn_sz)
                                        .compact()
                                        .label(label)
                                        .map(|b| if no_db { b.outline() } else { b.ghost() })
                                        .tooltip("Switch active database / schema for this SQL Console")
                                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                            this.show_console_info_popover = false;
                                            this.context_menu = Some(WorkspaceContextMenu {
                                                position: ev.position(),
                                                target: WorkspaceMenuTarget::DatabaseSwitcher(cid),
                                            });
                                            cx.notify();
                                        })),
                                )
                            })
                            .when_some(breadcrumb, |bar, label| bar.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(label),
                            )),
                    )
                    .when(!show_tabs, |row| row.child(actions(cx)))
                    .child(
                        Button::new("console-shortcuts-info-btn")
                            .with_size(btn_sz)
                            .compact()
                            .icon(IconName::Info)
                            .map(|b| {
                                if self.show_console_info_popover {
                                    b.outline()
                                } else {
                                    b.ghost()
                                }
                            })
                            .tooltip("Query Console Shortcuts & Hints")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_console_info_popover = !this.show_console_info_popover;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.show_console_info_popover, |col| {
                let items = if s3 {
                    vec![
                        ("Run command or selection", shortcut_label(cx, "run_query")),
                        ("Save command", shortcut_label(cx, "save_query")),
                        ("Preview selected object", "Enter".to_string()),
                    ]
                } else { vec![
                    ("Execute at cursor / selection", shortcut_label(cx, "run_query")),
                    ("Execute entire script", shortcut_label(cx, "run_all_query")),
                    ("Toggle line comment", shortcut_label(cx, "toggle_comment")),
                    ("Duplicate line / selection", shortcut_label(cx, "duplicate_line")),
                    ("Format SQL / JSON", shortcut_label(cx, "format_sql")),
                    ("Explain query plan", shortcut_label(cx, "explain_query")),
                    ("Save active query", shortcut_label(cx, "save_query")),
                    ("Save query as...", shortcut_label(cx, "save_query_as")),
                ] };
                col.child(
                    v_flex()
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_1p5()
                        .bg(theme.bg_popover)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(theme.text_primary)
                                        .child(if s3 { "S3 · LIST uses a relative prefix, GET uses the full object key" } else { "SQL Console Keyboard Shortcuts & Tips" }),
                                )
                                .child(
                                    Button::new("console-info-close")
                                        .ghost()
                                        .with_size(btn_sz)
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_console_info_popover = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .children(items.into_iter().map(|(label, key)| {
                                    h_flex()
                                        .px_2()
                                        .py_0p5()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded(r_xs(cx))
                                        .bg(theme.bg_surface)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_xs()
                                        .child(div().text_color(theme.text_secondary).child(label))
                                        .child(
                                            div()
                                                .px_1()
                                                .rounded(r_xs(cx))
                                                .bg(theme.bg_elevated)
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_color(theme.text_primary)
                                                .child(key),
                                        )
                                })),
                        ),
                )
            })
            .when_some(active_tab, |col, tab| {
                col.when_some(tab.last_error.as_ref(), |col, err| {
                    let err_copy = err.clone();
                    let err_low = err.to_ascii_lowercase();
                    let missing_db = err.contains("1046")
                        || err_low.contains("no database selected");
                    let disconnected = err_low.contains("not connected")
                        || err_low.contains("closed")
                        || err_low.contains("lost connection")
                        || err_low.contains("broken pipe")
                        || err_low.contains("reset by peer")
                        || err_low.contains("timed out")
                        || err_low.contains("eof");
                    let err_conn_id = tab.connection_id.or(self.active_connection_id);
                    col.child(
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_1p5()
                            .gap_2()
                            .items_center()
                            .justify_between()
                            .bg(theme.deleted_row_bg)
                            .border_b_1()
                            .border_color(theme.danger)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.danger)
                                    .child(
                                        TextView::markdown(
                                            "query-err-selectable",
                                            err.clone(),
                                            window,
                                            cx,
                                        )
                                        .selectable(true),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1()
                                    .items_center()
                                    .when(missing_db, |h| {
                                        h.child(
                                            Button::new("err-pick-db-btn")
                                                .primary()
                                                .with_size(btn_sz)
                                                .label("Select DB")
                                                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                                    if let Some(cid) = err_conn_id {
                                                        this.context_menu = Some(WorkspaceContextMenu {
                                                            position: ev.position(),
                                                            target: WorkspaceMenuTarget::DatabaseSwitcher(cid),
                                                        });
                                                    } else {
                                                        this.reveal_section(WorkspaceSection::Explorer, window, cx);
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .when(disconnected && err_conn_id.is_some(), |h| {
                                        h.child(
                                            Button::new("err-reconnect-btn")
                                                .outline()
                                                .with_size(btn_sz)
                                                .icon(IconName::Redo)
                                                .label("Reconnect")
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    if let Some(cid) = err_conn_id {
                                                        this.connect_profile(cid, false, window, cx);
                                                    }
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("err-copy-btn")
                                            .ghost()
                                            .with_size(btn_sz)
                                            .icon(IconName::Copy)
                                            .label("Copy Error")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                    err_copy.clone(),
                                                ));
                                                this.status_notice = "Copied query error to clipboard.".to_string();
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                })
                .when_some(tab.editor.as_ref(), |col, editor| {
                    col.child(
                        div().flex_1().w_full().overflow_hidden().child(
                            Input::new(editor)
                                .appearance(false)
                                .h_full()
                                .bordered(false),
                        ),
                    )
                })
            })
    }

}
