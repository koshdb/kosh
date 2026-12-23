use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px, rems,
};
use ui_components::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    resizable::{resizable_panel, v_resizable},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui::Window;

use crate::structured_value_viewer::{
    build_json_tree_lines, build_syntax_folded_lines, render_fold_line_row_opts,
};
use crate::theme_and_preferences_bridge::{ResolvedKoshTheme, adaptive_control_size, r_xs};



use super::KoshWorkspace;

impl KoshWorkspace {
    pub(super) fn render_inspector_panel(
        &self,
        theme: &ResolvedKoshTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let fk_relations = if let Some((cid, sc, tbl_name)) = &self.active_table_context
            && let Some(cat) = self.catalogs.get(cid)
        {
            let outbound = cat
                .find_table(sc.as_deref(), tbl_name)
                .map(|t| t.foreign_keys.clone())
                .unwrap_or_default();
            let inbound = cat.inbound_foreign_keys(sc.as_deref(), tbl_name);
            Some((*cid, tbl_name.clone(), outbound, inbound))
        } else {
            None
        };

        let s3 = self.tabs.get(self.active_tab_idx).is_some_and(|tab| tab.engine == database_domain::EngineKind::S3);
        let insp_text = self.inspector_input.read(cx).value().to_string();
        let (insp_lines, insp_scopes) = if self.inspector_json_mode {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&insp_text) {
                build_json_tree_lines(&parsed, &self.inspector_collapsed_scopes)
            } else {
                build_syntax_folded_lines(&insp_text, None, &self.inspector_collapsed_scopes)
            }
        } else {
            (Vec::new(), Vec::new())
        };
        let mono = cx.theme().mono_font_family.clone();
        let r_b = r_xs(cx);
        let btn_sz = adaptive_control_size(&self.prefs);
        let insp_q = self.inspector_filter_input.read(cx).value().trim().to_ascii_lowercase();

        let editor_or_scopes = if !self.inspector_json_mode {
            div()
                .size_full()
                .min_h_0()
                .overflow_hidden()
                .child(
                    Input::new(&self.inspector_input)
                        .appearance(false)
                        .h_full()
                        .bordered(false),
                )
                .into_any_element()
        } else {
            let ws_ent = cx.entity().clone();
            let wrap = self.wrap_fold_lines;
            v_flex()
                .id("insp-scope-scroll")
                .size_full()
                .min_h_0()
                .py_1()
                .pb_2()
                .pr_1()
                .map(|el| {
                    if wrap {
                        el.overflow_y_scrollbar()
                    } else {
                        el.overflow_scrollbar()
                    }
                })
                .children(
                    insp_lines
                        .iter()
                        .enumerate()
                        .filter(|(_, line)| line.matches_filter(&insp_q))
                        .map(|(ix, line)| {
                            let we = ws_ent.clone();
                            render_fold_line_row_opts(
                                line,
                                ix,
                                theme,
                                mono.clone(),
                                cx.theme().mono_font_size,
                                r_b,
                                wrap,
                                move |sid, _, cx| {
                                    we.update(cx, |this, cx| {
                                        if !this.inspector_collapsed_scopes.insert(sid.clone()) {
                                            this.inspector_collapsed_scopes.remove(&sid);
                                        }
                                        cx.notify();
                                    });
                                },
                            )
                        }),
                )
                .into_any_element()
        };

        // Flush panel layout with hairline dividers and draggable vertical resizer for Relations.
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
                    .gap_1()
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
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(80.0))
                                    .text_size(rems(0.88))
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(match &self.inspector_cell {
                                        Some(cell) => format!(
                                            "{} [{}] · R{}:C{}",
                                            cell.column_name,
                                            cell.data_type,
                                            cell.coord.row + 1,
                                            cell.coord.col + 1
                                        ),
                                        None => "Cell Inspector".to_string(),
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .max_w(px(170.0))
                                    .min_w(px(95.0))
                                    .child(
                                        Input::new(&self.inspector_filter_input)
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
                            .gap_0p5()
                            .flex_shrink_0()
                            .items_center()
                            .child(
                                Button::new("insp-find-btn")
                                    .ghost()
                                    .compact()
                                    .with_size(btn_sz)
                                    .icon(IconName::Search)
                                    .tooltip("Find in cell value / inspector")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if this.inspector_json_mode {
                                            this.inspector_filter_input
                                                .update(cx, |inp, cx| inp.focus(window, cx));
                                        } else {
                                            this.inspector_input
                                                .update(cx, |ed, cx| ed.open_search(window, cx));
                                        }
                                    })),
                            )
                            .child(
                                Button::new("insp-mode-raw")
                                    .with_size(btn_sz)
                                    .label("Edit")
                                    .map(|b| if !self.inspector_json_mode { b.primary() } else { b.ghost() })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspector_json_mode = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("insp-mode-json")
                                    .with_size(btn_sz)
                                    .label("Scopes")
                                    .map(|b| if self.inspector_json_mode { b.primary() } else { b.ghost() })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inspector_json_mode = true;
                                        cx.notify();
                                    })),
                            )
                            .when(self.inspector_json_mode, |h| {
                                let all_s = insp_scopes.clone();
                                h.child(
                                    Button::new("insp-wrap-btn")
                                        .with_size(btn_sz)
                                        .label("Wrap")
                                        .map(|b| if self.wrap_fold_lines { b.primary() } else { b.ghost() })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.wrap_fold_lines = !this.wrap_fold_lines;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("insp-exp-all")
                                        .ghost()
                                        .with_size(btn_sz)
                                        .icon(IconName::Plus)
                                        .tooltip("Expand All Scopes")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.inspector_collapsed_scopes.clear();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("insp-col-all")
                                        .ghost()
                                        .with_size(btn_sz)
                                        .icon(IconName::Minus)
                                        .tooltip("Collapse All Scopes")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.inspector_collapsed_scopes =
                                                all_s.iter().cloned().collect();
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(!s3 && self.inspector_cell.is_some(), |h| {
                                h.child(
                                    Button::new("insp-set-null")
                                        .ghost()
                                        .with_size(btn_sz)
                                        .label("NULL")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(cell) = &mut this.inspector_cell {
                                                let coord = cell.coord;
                                                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                    && let Some(grid) = &tab.grid
                                                {
                                                    grid.update(cx, |g, cx| {
                                                        g.set_cell_value_from_inspector(coord, "", true, cx);
                                                        cell.raw_value = g.effective_cell_value(coord.row, coord.col);
                                                    });
                                                }
                                                this.syncing_inspector = true;
                                                this.inspector_input.update(cx, |ed, cx| {
                                                    ed.set_value("[NULL]".to_string(), window, cx);
                                                });
                                                this.syncing_inspector = false;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("apply-insp")
                                        .primary()
                                        .with_size(btn_sz)
                                        .icon(IconName::Check)
                                        .label("Stage")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(cell) = &mut this.inspector_cell {
                                                let txt =
                                                    this.inspector_input.read(cx).value().to_string();
                                                let is_null = txt.trim() == "[NULL]";
                                                let coord = cell.coord;
                                                if let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                    && let Some(grid) = &tab.grid
                                                {
                                                    grid.update(cx, |g, cx| {
                                                        g.set_cell_value_from_inspector(
                                                            coord, &txt, is_null, cx,
                                                        );
                                                        cell.raw_value = g.effective_cell_value(coord.row, coord.col);
                                                    });
                                                }
                                                cx.notify();
                                            }
                                        })),
                                )
                            }),
                    ),
            )
            .child(match fk_relations {
                Some((cid, tbl_name, outbound, inbound))
                    if !outbound.is_empty() || !inbound.is_empty() =>
                {
                    let relations_pane = v_flex()
                        .id("insp-rel-scroll")
                        .size_full()
                        .min_h_0()
                        .min_w_0()
                        .px_2()
                        .py_1p5()
                        .gap_1()
                        .bg(gpui::transparent_black())
                        .border_t_1()
                        .border_color(theme.border)
                        .overflow_scrollbar()
                        .child(
                            div()
                                .text_size(rems(0.84))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(theme.text_secondary)
                                .child(format!("RELATIONS FOR {tbl_name}")),
                        )
                            .children(outbound.into_iter().enumerate().map(|(i, fk)| {
                                let fk_jump = fk.clone();
                                let fk_open = fk.clone();
                                let cur_cell = self.inspector_cell.clone();
                                let fallback_row = cur_cell.as_ref().map(|c| c.coord.row);
                                let selected_vals = self
                                    .tabs
                                    .get(self.active_tab_idx)
                                    .and_then(|tab| tab.grid.as_ref().map(|g| g.read(cx).selected_column_values_for(&fk.column, fallback_row)))
                                    .unwrap_or_default();
                                let jump_count = selected_vals.len();
                                let is_active_fk_col = cur_cell
                                    .as_ref()
                                    .is_some_and(|c| c.column_name.eq_ignore_ascii_case(&fk.column));
                                let distinct_opts = if is_active_fk_col {
                                    if let Some((tab, cell)) = self.tabs.get(self.active_tab_idx).zip(cur_cell.as_ref())
                                        && let Some(grid) = &tab.grid
                                    {
                                        grid.read(cx).column_distinct_preview(cell.coord.col, 6)
                                    } else {
                                        Vec::new()
                                    }
                                } else {
                                    Vec::new()
                                };
                                v_flex()
                                    .id(("insp-out-fk", i))
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_2()
                                            .text_size(rems(0.88))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_color(theme.text_primary)
                                                    .child(format!("{} -> {}.{}", fk.column, fk.ref_table, fk.ref_column)),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .gap_1()
                                                    .items_center()
                                                    .when(!selected_vals.is_empty(), |h| {
                                                        let vals_jump = selected_vals.clone();
                                                        let label = if jump_count > 1 {
                                                            format!("Jump ({jump_count})")
                                                        } else {
                                                            "Jump".to_string()
                                                        };
                                                        h.child(
                                                            Button::new(("insp-fk-go", i))
                                                                .ghost()
                                                                .with_size(btn_sz)
                                                                .icon(IconName::ExternalLink)
                                                                .label(label)
                                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                                    this.navigate_to_table_with_values(
                                                                        Some(cid),
                                                                        fk_jump.ref_schema.clone(),
                                                                        fk_jump.ref_table.clone(),
                                                                        fk_jump.ref_column.clone(),
                                                                        vals_jump.clone(),
                                                                        None,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                })),
                                                        )
                                                    })
                                                    .child(
                                                        Button::new(("insp-fk-open", i))
                                                            .ghost()
                                                            .with_size(btn_sz)
                                                            .icon(IconName::FolderOpen)
                                                            .label("Open")
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                if let Some(cat) = this.catalogs.get(&cid)
                                                                    && let Some(t) = cat
                                                                        .find_table(
                                                                            fk_open.ref_schema.as_deref(),
                                                                            &fk_open.ref_table,
                                                                        )
                                                                        .cloned()
                                                                {
                                                                    this.open_table_data(cid, &t, window, cx);
                                                                }
                                                            })),
                                                    ),
                                            ),
                                    )
                                    .when(is_active_fk_col && !distinct_opts.is_empty(), |col| {
                                        let active_coord = cur_cell.as_ref().map(|c| c.coord);
                                        col.child(
                                            h_flex()
                                                .flex_wrap()
                                                .gap_1()
                                                .children(distinct_opts.into_iter().enumerate().map(|(oi, opt_val)| {
                                                    let ov = opt_val.clone();
                                                    Button::new(("insp-fk-pick", (i << 8) | oi))
                                                        .ghost()
                                                        .with_size(btn_sz)
                                                        .label(opt_val)
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            if let Some(coord) = active_coord
                                                                && let Some(tab) = this.tabs.get(this.active_tab_idx)
                                                                && let Some(grid) = &tab.grid
                                                            {
                                                                grid.update(cx, |g, cx| {
                                                                    g.set_cell_value_from_inspector(coord, &ov, false, cx);
                                                                    if let Some(c) = &mut this.inspector_cell {
                                                                        c.raw_value = g.effective_cell_value(coord.row, coord.col);
                                                                    }
                                                                });
                                                                this.syncing_inspector = true;
                                                                this.inspector_input.update(cx, |ed, cx| {
                                                                    ed.set_value(ov.clone(), window, cx);
                                                                });
                                                                this.syncing_inspector = false;
                                                                cx.notify();
                                                            }
                                                        }))
                                                })),
                                        )
                                    })
                            }))
                            .children(inbound.into_iter().enumerate().map(|(i, (src_tbl, fk))| {
                                let (src_schema, target_tbl_name) = match src_tbl.split_once('.') {
                                    Some((sc, tn)) => (Some(sc.to_string()), tn.to_string()),
                                    None => (None, src_tbl.clone()),
                                };
                                let fallback_row = self.inspector_cell.as_ref().map(|c| c.coord.row);
                                let match_vals = self
                                    .tabs
                                    .get(self.active_tab_idx)
                                    .and_then(|tab| tab.grid.as_ref().map(|g| g.read(cx).selected_column_values_for(&fk.ref_column, fallback_row)))
                                    .unwrap_or_default();
                                let match_count = match_vals.len();
                                let fk_col_name = fk.column.clone();
                                let open_label = if match_count > 1 {
                                    format!("Open ({match_count})")
                                } else {
                                    "Open".to_string()
                                };
                                h_flex()
                                    .id(("insp-in-fk", i))
                                    .justify_between()
                                    .items_center()
                                    .gap_2()
                                    .text_size(rems(0.88))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(theme.text_muted)
                                            .child(format!("{src_tbl}.{} -> {}", fk.column, fk.ref_column)),
                                    )
                                    .child(
                                        Button::new(("insp-in-go", i))
                                            .ghost()
                                            .with_size(btn_sz)
                                            .icon(IconName::FolderOpen)
                                            .label(open_label)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if let Some(cat) = this.catalogs.get(&cid)
                                                    && let Some(t) = cat.find_table(src_schema.as_deref(), &target_tbl_name).cloned()
                                                {
                                                    if !match_vals.is_empty() {
                                                        this.navigate_to_table_with_values(
                                                            Some(cid),
                                                            t.schema.clone(),
                                                            t.name.clone(),
                                                            fk_col_name.clone(),
                                                            match_vals.clone(),
                                                            None,
                                                            window,
                                                            cx,
                                                        );
                                                    } else {
                                                        this.open_table_data(cid, &t, window, cx);
                                                    }
                                                }
                                            })),
                                    )
                            }));

                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            v_resizable("inspector-fk-relations-split")
                                .child(
                                    resizable_panel()
                                        .size_range(px(80.0)..px(9999.0))
                                        .child(editor_or_scopes),
                                )
                                .child(
                                    resizable_panel()
                                        .size(px(200.0))
                                        .size_range(px(72.0)..px(560.0))
                                        .child(relations_pane),
                                ),
                        )
                        .into_any_element()
                }
                _ => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(editor_or_scopes)
                    .into_any_element(),
            })
    }

}
