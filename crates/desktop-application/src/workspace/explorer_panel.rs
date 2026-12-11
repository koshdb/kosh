use gpui::{
    Context,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px, rems,
};
use std::collections::HashMap;
use std::time::Duration;
use uuid::Uuid;
use database_domain::{
    CatalogSnapshot, ConnectionProfile, EngineKind, RoutineInfo, RoutineKind, TableInfo, TableKind,
};
use ui_components::{
    ActiveTheme as _, FocusableExt as _, Icon, IconName, Sizable as _, Size,
    button::{Button, ButtonVariants as _},
    command_palette::fuzzy_matches,
    h_flex,
    input::Input,
    scroll::{Scrollbar, ScrollbarShow},
    v_flex,
};

use crate::dock_panel_host::WorkspaceSection;
use crate::saved_query_library::SavedQuery;
use crate::theme_and_preferences_bridge::{
    ResolvedKoshTheme, column_type_visual, engine_color, engine_icon,
    hex_hsla, r_pill, r_xs, scaled_px,
};


use super::persistence_helpers::*;
use super::state::*;

use super::KoshWorkspace;

impl KoshWorkspace {
    pub(super) fn animate_scroll_handle_to_child(
        &mut self,
        is_console_tab: bool,
        target_child_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let gen_val = if is_console_tab {
            self.tab_anim_gen = self.tab_anim_gen.wrapping_add(1);
            self.tab_anim_gen
        } else {
            self.explorer_anim_gen = self.explorer_anim_gen.wrapping_add(1);
            self.explorer_anim_gen
        };
        let handle = if is_console_tab {
            self.console_tab_scroll.clone()
        } else {
            self.explorer_scroll.clone()
        };

        cx.spawn_in(window, async move |this, cx| {
            // Allow one paint pass so newly created tabs or expanded Explorer rows register bounds.
            if handle.bounds_for_item(target_child_ix).is_none() {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
            }
            let metrics = cx.update(|_, _| {
                let vp = handle.bounds();
                let item = handle.bounds_for_item(target_child_ix)?;
                let max_off = handle.max_offset();
                let cur = handle.offset();
                if is_console_tab {
                    let cur_x = f32::from(cur.x);
                    let min_x = -f32::from(max_off.width).max(0.0);
                    let vp_l = f32::from(vp.left());
                    let vp_r = f32::from(vp.right());
                    let item_l = f32::from(item.left()) + cur_x;
                    let item_r = f32::from(item.right()) + cur_x;
                    let pad = 16.0;
                    let target_x = if item_l < vp_l + pad {
                        (cur_x + (vp_l + pad - item_l)).clamp(min_x, 0.0)
                    } else if item_r > vp_r - pad {
                        (cur_x - (item_r - (vp_r - pad))).clamp(min_x, 0.0)
                    } else {
                        cur_x
                    };
                    Some((cur_x, target_x))
                } else {
                    let cur_y = f32::from(cur.y);
                    let min_y = -f32::from(max_off.height).max(0.0);
                    let vp_t = f32::from(vp.top());
                    let vp_b = f32::from(vp.bottom());
                    let item_t = f32::from(item.top()) + cur_y;
                    let item_b = f32::from(item.bottom()) + cur_y;
                    let pad = 12.0;
                    let target_y = if item_t < vp_t + pad || item_b > vp_b - pad {
                        let vp_mid = (vp_t + vp_b) * 0.5;
                        let item_mid = (f32::from(item.top()) + f32::from(item.bottom())) * 0.5;
                        (vp_mid - item_mid).clamp(min_y, 0.0)
                    } else {
                        cur_y
                    };
                    Some((cur_y, target_y))
                }
            });

            let Ok(Some((start, end))) = metrics else {
                return;
            };
            if (end - start).abs() < 1.0 {
                return;
            }

            const FRAMES: usize = 12;
            for step in 1..=FRAMES {
                cx.background_executor()
                    .timer(Duration::from_millis(14))
                    .await;
                let t = step as f32 / FRAMES as f32;
                let eased = 1.0 - (1.0 - t).powi(3);
                let val = start + (end - start) * eased;
                let keep_going = cx.update(|_, cx| {
                    let still_current = this
                        .read_with(cx, |ws, _| {
                            if is_console_tab {
                                ws.tab_anim_gen == gen_val
                            } else {
                                ws.explorer_anim_gen == gen_val
                            }
                        })
                        .unwrap_or(false);
                    if !still_current {
                        return false;
                    }
                    let mut off = handle.offset();
                    if is_console_tab {
                        off.x = px(val);
                    } else {
                        off.y = px(val);
                    }
                    handle.set_offset(off);
                    let _ = this.update(cx, |_, cx| cx.notify());
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn animate_explorer_to_context(
        &mut self,
        conn_id: Option<Uuid>,
        table_ctx: Option<&(Uuid, Option<String>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cid) = conn_id {
            self.expanded_nodes.insert(format!("conn:{cid}"));
            if self.prefs.explorer_detailed
                && let Some((_, sc_opt, tn)) = table_ctx
                && let Some(cat) = self.catalogs.get(&cid).cloned()
            {
                let engine = self
                    .profiles
                    .iter()
                    .find(|p| p.id == cid)
                    .map(|p| p.engine.clone())
                    .unwrap_or(EngineKind::PostgreSql);
                let uses_schemas = matches!(
                    engine,
                    EngineKind::PostgreSql | EngineKind::DuckDb | EngineKind::SqlServer | EngineKind::Sqlite | EngineKind::LibSql
                );
                self.expanded_nodes.insert(format!("det:{cid}:dbs"));
                for db in &cat.databases {
                    for sc in &db.schemas {
                        if let Some(target_sc) = sc_opt
                            && !target_sc.is_empty()
                            && sc.name != *target_sc
                        {
                            continue;
                        }
                        let in_tbl = sc.tables.iter().find(|t| t.name == *tn);
                        let in_vw = sc.views.iter().find(|v| v.name == *tn);
                        if in_tbl.is_none() && in_vw.is_none() {
                            continue;
                        }
                        self.expanded_nodes.insert(format!("det:{cid}:db:{}", db.name));
                        if uses_schemas {
                            self.expanded_nodes.insert(format!("det:{cid}:db:{}:schemas", db.name));
                        }
                        let sc_key = format!("det:{cid}:db:{}:sc:{}", db.name, sc.name);
                        self.expanded_nodes.insert(sc_key.clone());
                        if let Some(t) = in_tbl {
                            let cat_suffix = if t.kind == TableKind::ExternalTable {
                                "ftables"
                            } else {
                                "tables"
                            };
                            self.expanded_nodes.insert(format!("{sc_key}:{cat_suffix}"));
                        }
                        if let Some(v) = in_vw {
                            let cat_suffix = if v.kind == TableKind::MaterializedView {
                                "mviews"
                            } else {
                                "views"
                            };
                            self.expanded_nodes.insert(format!("{sc_key}:{cat_suffix}"));
                        }
                    }
                }
            }
        }
        let ex_name = WorkspaceSection::Explorer.panel_id_name();
        let ex_panel = self.dock_panels.get(ex_name).cloned();
        self.dock_area.update(cx, |area, cx| {
            if !area.reveal_panel_preserving_focus(ex_name, window, cx)
                && let Some(p) = ex_panel
            {
                area.add_panel_with_preferred_siblings(p, &[ex_name], window, cx);
                area.reveal_panel_preserving_focus(ex_name, window, cx);
            }
        });
        cx.notify();

        let keys: Vec<String> = if let Some((cid, sc, tn)) = table_ctx {
            vec![
                format!("tbl:{cid}:{}:{tn}", sc.as_deref().unwrap_or("")),
                format!("tbl:{cid}::{tn}"),
                format!("conn:{cid}"),
            ]
        } else if let Some(cid) = conn_id {
            vec![format!("conn:{cid}")]
        } else {
            return;
        };

        let positions = self.explorer_row_positions.clone();
        // Wait 1 paint frame if newly expanded, then find index & animate smoothly.
        let exact_ix = {
            let map = positions.borrow();
            keys.iter().find_map(|k| map.get(k).copied())
        };
        if let Some(ix) = exact_ix {
            self.animate_scroll_handle_to_child(false, ix, window, cx);
            return;
        }
        self.explorer_anim_gen = self.explorer_anim_gen.wrapping_add(1);
        let gen_val = self.explorer_anim_gen;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(28))
                .await;
            let found_ix = {
                let map = positions.borrow();
                keys.iter().find_map(|k| map.get(k).copied())
            };
            if let Some(ix) = found_ix {
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.explorer_anim_gen == gen_val {
                        this.animate_scroll_handle_to_child(false, ix, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn render_explorer_pane(
        &self,
        theme: &ResolvedKoshTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let filter_text = self
            .explorer_filter
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();

        let hidden_count = self.profiles.iter().filter(|p| p.hidden).count();
        let mut flat_items: Vec<gpui::AnyElement> = Vec::new();
        let mut row_pos: HashMap<String, usize> = HashMap::new();

        for prof in &self.profiles {
            if prof.hidden && !self.show_hidden_connections {
                continue;
            }
            let cid = prof.id;
            let is_hidden_prof = prof.hidden;
            let is_connected = self.manager.is_connected(cid);
            let is_connecting = self.connecting_ids.contains(&cid);
            let is_active = self.active_connection_id == Some(cid);
            let is_hovered_row = self.hovered_connection_id == Some(cid);
            let conn_key = format!("conn:{cid}");
            let is_expanded = self.expanded_nodes.contains(&conn_key);
            let catalog = if is_expanded || !filter_text.is_empty() {
                self.catalogs.get(&cid).cloned()
            } else {
                None
            };
            let env_col = hex_hsla(prof.environment.accent_hex());
            let badge_label = prof.engine.short_badge().to_string();
            let prof_name = prof.name.clone();
            let conn_fh = window
                .use_keyed_state(("exp-conn-fh", cid.as_u128() as u64), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            let conn_focused = conn_fh.is_focused(window);
            let conn_fh_click = conn_fh.clone();
            let conn_key_kb = conn_key.clone();

            row_pos.insert(conn_key.clone(), flat_items.len());
            flat_items.push(
                h_flex()
                    .id(("conn-row", cid.as_u128() as u64))
                    .track_focus(&conn_fh)
                    .w_full()
                    .pl(px(4.0))
                    .pr_1p5()
                    .py_1()
                    .gap_1()
                    .rounded(r_xs(cx))
                    .when(is_hidden_prof, |row| row.opacity(0.65))
                    .bg(if is_active { theme.accent_muted } else { gpui::transparent_black() })
                    .hover(|s| s.bg(theme.bg_elevated))
                    .focus_ring(conn_focused, px(0.), window, cx)
                    .cursor_pointer()
                    .items_center()
                    .justify_between()
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered {
                            if this.hovered_connection_id != Some(cid) {
                                this.hovered_connection_id = Some(cid);
                                cx.notify();
                            }
                        } else if this.hovered_connection_id == Some(cid) {
                            this.hovered_connection_id = None;
                            cx.notify();
                        }
                    }))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                            cx.stop_propagation();
                            this.ensure_catalog_loaded(cid);
                            if this.manager.is_connected(cid) || this.catalogs.contains_key(&cid) {
                                this.active_connection_id = Some(cid);
                                if !this.expanded_nodes.insert(conn_key_kb.clone()) {
                                    this.expanded_nodes.remove(&conn_key_kb);
                                } else if this.prefs.explorer_detailed {
                                    this.expand_default_detailed_nodes(cid);
                                }
                                this.sync_completion_context();
                                cx.notify();
                            } else {
                                this.connect_profile(cid, false, window, cx);
                            }
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&conn_fh_click);
                        this.ensure_catalog_loaded(cid);
                        if this.manager.is_connected(cid) {
                            this.active_connection_id = Some(cid);
                            if !this.expanded_nodes.insert(conn_key.clone()) {
                                this.expanded_nodes.remove(&conn_key);
                            } else if this.prefs.explorer_detailed {
                                this.expand_default_detailed_nodes(cid);
                            }
                            this.sync_completion_context();
                            cx.notify();
                        } else {
                            this.connect_profile(cid, false, window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.context_menu = Some(WorkspaceContextMenu {
                                position: ev.position,
                                target: WorkspaceMenuTarget::ExplorerConnection(cid),
                            });
                            cx.notify();
                        }),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(14.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(theme.text_secondary)
                                    .child(
                                        Icon::new(if is_expanded {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .size(px(13.5)),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(6.5))
                                    .h(px(6.5))
                                    .flex_shrink_0()
                                    .rounded(r_pill(cx))
                                    .bg(if is_connected {
                                        theme.success
                                    } else if is_connecting {
                                        theme.warning
                                    } else {
                                        theme.text_muted
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(engine_color(&prof.engine))
                                    .child(Icon::new(engine_icon(&prof.engine)).size(px(14.5))),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_1()
                                    .rounded(r_xs(cx))
                                    .bg(env_col.opacity(0.18))
                                    .border_1()
                                    .border_color(env_col.opacity(0.45))
                                    .text_color(env_col)
                                    .text_size(rems(0.82))
                                    .line_height(rems(1.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(badge_label),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(rems(0.88))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(prof_name),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_0p5()
                            .items_center()
                            .when(is_hidden_prof, |h| {
                                h.child(
                                    div()
                                        .px_1()
                                        .rounded(r_xs(cx))
                                        .bg(theme.text_muted.opacity(0.16))
                                        .text_color(theme.text_muted)
                                        .text_size(rems(0.76))
                                        .child("hidden"),
                                )
                            })
                            .when(is_connecting, |h| {
                                h.child(
                                    div()
                                        .px_1()
                                        .rounded(r_xs(cx))
                                        .bg(theme.warning.opacity(0.18))
                                        .text_color(theme.warning)
                                        .text_size(rems(0.84))
                                        .child("connecting..."),
                                )
                            })
                            .when(!is_hovered_row && !is_connected && !is_connecting && catalog.is_some(), |h| {
                                h.child(
                                    div()
                                        .text_size(rems(0.84))
                                        .text_color(theme.text_muted)
                                        .child("cached"),
                                )
                            })
                            .when(is_hovered_row, |row| {
                                row.child(
                                    h_flex()
                                        .id(("conn-actions", cid.as_u128() as u64))
                                        .gap_0p5()
                                        .items_center()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .child(
                                            Button::new(("conn-edit", cid.as_u128() as u64))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Settings2)
                                                .tooltip("Edit Connection")
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.open_edit_connection_modal(cid, window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(("conn-hide", cid.as_u128() as u64))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(if is_hidden_prof {
                                                    IconName::Eye
                                                } else {
                                                    IconName::EyeOff
                                                })
                                                .tooltip(if is_hidden_prof {
                                                    "Unhide Connection"
                                                } else {
                                                    "Hide Connection from Explorer"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_connection_hidden(cid, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(("conn-del", cid.as_u128() as u64))
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(IconName::Close)
                                                .tooltip("Remove Connection")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_connection(cid, cx);
                                                })),
                                        ),
                                )
                            }),
                    )
                    .into_any_element(),
            );

            if is_expanded && let Some(cat) = catalog {
                if self.prefs.explorer_detailed {
                    self.push_detailed_explorer_for_profile(
                        prof,
                        &cat,
                        &filter_text,
                        theme,
                        cx,
                        &mut flat_items,
                        &mut row_pos,
                    );
                } else if matches!(prof.engine, EngineKind::Redis | EngineKind::Valkey) {
                    self.push_redis_keyspaces(
                        cid,
                        &prof.engine,
                        &cat,
                        &filter_text,
                        theme,
                        cx,
                        &mut flat_items,
                        false,
                    );
                } else {
                    let eng_col = engine_color(&prof.engine);
                    let eng_ico = engine_icon(&prof.engine);
                    let multi_schema = prof.engine.explorer_uses_schemas();
                    for db in &cat.databases {
                        for sc in &db.schemas {
                            let heading = if prof.engine == EngineKind::MongoDb {
                                db.name.clone()
                            } else if multi_schema || sc.name != db.name {
                                format!("{} / {}", db.name, sc.name)
                            } else {
                                db.name.clone()
                            };
                            flat_items.push(
                                h_flex()
                                    .w_full()
                                    .h(px(22.0))
                                    .pl(px(4.0))
                                    .pr_2()
                                    .gap_1()
                                    .items_center()
                                    .child(Self::explorer_depth_guides(1, theme))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(eng_col)
                                            .child(Icon::new(eng_ico.clone()).size(px(13.0))),
                                    )
                                    .child(
                                        div()
                                            .text_size(rems(0.86))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_muted)
                                            .truncate()
                                            .child(heading),
                                    )
                                    .into_any_element(),
                            );

                            for tbl in &sc.tables {
                                if !filter_text.is_empty()
                                    && !fuzzy_matches(&filter_text, &tbl.name)
                                    && !fuzzy_matches(&filter_text, &format!("{}.{}", sc.name, tbl.name))
                                {
                                    continue;
                                }
                                let idx = flat_items.len();
                                flat_items.push(self.explorer_table_row(
                                    theme,
                                    cx,
                                    cid,
                                    &sc.name,
                                    tbl,
                                    2,
                                    false,
                                    None,
                                    &mut row_pos,
                                    idx,
                                ));
                            }

                            for vw in &sc.views {
                                if !filter_text.is_empty()
                                    && !fuzzy_matches(&filter_text, &vw.name)
                                    && !fuzzy_matches(&filter_text, &format!("{}.{}", sc.name, vw.name))
                                {
                                    continue;
                                }
                                let idx = flat_items.len();
                                flat_items.push(self.explorer_view_row(
                                    theme,
                                    cx,
                                    cid,
                                    &sc.name,
                                    vw,
                                    2,
                                    &mut row_pos,
                                    idx,
                                ));
                            }

                            for rtn in &sc.routines {
                                if !filter_text.is_empty()
                                    && !fuzzy_matches(&filter_text, &rtn.name)
                                    && !fuzzy_matches(&filter_text, &format!("{}.{}", sc.name, rtn.name))
                                {
                                    continue;
                                }
                                flat_items.push(self.explorer_routine_row(
                                    theme,
                                    cx,
                                    cid,
                                    &sc.name,
                                    rtn,
                                    2,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if flat_items.is_empty() && hidden_count > 0 {
            flat_items.push(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_3()
                    .gap_2()
                    .items_center()
                    .text_size(rems(0.84))
                    .text_color(theme.text_muted)
                    .child(format!("{hidden_count} hidden connections"))
                    .child(
                        Button::new("exp-reveal-hidden-inline")
                            .outline()
                            .with_size(Size::XSmall)
                            .icon(IconName::Eye)
                            .label("Show")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_hidden_connections = true;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }

        // Saved Queries library inside Explorer
        let sq_group_key = "exp:saved-queries".to_string();
        let sq_expanded = self.expanded_nodes.contains(&sq_group_key) || !filter_text.is_empty();
        let matching_queries: Vec<SavedQuery> = self
            .saved_queries
            .iter()
            .filter(|q| {
                filter_text.is_empty()
                    || fuzzy_matches(&filter_text, &q.name)
                    || fuzzy_matches(&filter_text, &q.folder)
                    || fuzzy_matches(&filter_text, &q.sql)
            })
            .cloned()
            .collect();
        if !self.saved_queries.is_empty() || filter_text.is_empty() {
            row_pos.insert(sq_group_key.clone(), flat_items.len());
            let sq_count = matching_queries.len();
            flat_items.push(
                h_flex()
                    .id("exp-saved-queries-hdr")
                    .w_full()
                    .pl(px(6.0))
                    .pr_2()
                    .py_1()
                    .mt_1()
                    .border_t_1()
                    .border_color(theme.border.opacity(0.65))
                    .gap_1p5()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_elevated))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let key = "exp:saved-queries".to_string();
                        if !this.expanded_nodes.insert(key.clone()) {
                            this.expanded_nodes.remove(&key);
                        }
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Icon::new(if sq_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(12.0))
                                .text_color(theme.text_muted),
                            )
                            .child(
                                Icon::new(IconName::BookOpen)
                                    .size(px(13.0))
                                    .text_color(theme.accent),
                            )
                            .child(
                                div()
                                    .text_size(rems(0.84))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_secondary)
                                    .truncate()
                                    .child(format!("Saved Queries ({sq_count})")),
                            ),
                    )
                    .child(
                        Button::new("exp-save-active-query")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(IconName::Plus)
                            .label("Save")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.save_active_query(true, window, cx);
                            })),
                    )
                    .into_any_element(),
            );

            if sq_expanded {
                if matching_queries.is_empty() {
                    flat_items.push(
                        div()
                            .w_full()
                            .pl(px(26.0))
                            .pr_2()
                            .py_1()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("No saved queries yet. Press Save or Cmd/Ctrl+S.")
                            .into_any_element(),
                    );
                } else {
                    for q in matching_queries {
                        let qid = q.id;
                        let eng_col = engine_color(&q.engine);
                        let badge = q.engine.short_badge().to_string();
                        let qname = q.name.clone();
                        let qfolder = q.folder.clone();
                        let is_open = self
                            .tabs
                            .get(self.active_tab_idx)
                            .and_then(|t| t.saved_query_id)
                            == Some(qid);
                        flat_items.push(
                            h_flex()
                                .id(("exp-sq", qid.as_u128() as u64))
                                .w_full()
                                .pl(px(22.0))
                                .pr_2()
                                .py_1()
                                .gap_1p5()
                                .rounded(r_xs(cx))
                                .items_center()
                                .justify_between()
                                .bg(if is_open {
                                    theme.accent_muted
                                } else {
                                    gpui::transparent_black()
                                })
                                .hover(|s| s.bg(theme.bg_elevated))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_saved_query_in_tab(qid, window, cx);
                                }))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .px_1()
                                                .rounded(r_xs(cx))
                                                .bg(eng_col.opacity(0.16))
                                                .text_size(rems(0.72))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(eng_col)
                                                .child(badge),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(rems(0.84))
                                                .text_color(theme.text_primary)
                                                .child(qname),
                                        )
                                        .when(!qfolder.is_empty() && qfolder != "General", |h| {
                                            h.child(
                                                div()
                                                    .text_size(rems(0.72))
                                                    .text_color(theme.text_muted)
                                                    .child(qfolder),
                                            )
                                        }),
                                )
                                .child(
                                    Button::new(("exp-sq-del", qid.as_u128() as u64))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(IconName::Delete)
                                        .tooltip("Delete saved query")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.delete_saved_query(qid, cx);
                                        })),
                                )
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        *self.explorer_row_positions.borrow_mut() = row_pos;

        v_flex()
            .size_full()
            .rounded_bl(cx.theme().panel_radius)
            .rounded_br(cx.theme().panel_radius)
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(
                h_flex()
                    .px_1p5()
                    .py_1()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(gpui::transparent_black())
                    .child(
                        div().flex_1().child(
                            Input::new(&self.explorer_filter)
                                .with_size(Size::XSmall)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .size(px(12.0))
                                        .text_color(theme.text_muted),
                                )
                                .cleanable(true),
                        ),
                    )
                    .when(hidden_count > 0, |row| {
                        row.child(
                            Button::new("exp-hidden-toggle")
                                .outline()
                                .with_size(Size::XSmall)
                                .icon(if self.show_hidden_connections {
                                    IconName::Eye
                                } else {
                                    IconName::EyeOff
                                })
                                .label(format!("{hidden_count}"))
                                .tooltip(if self.show_hidden_connections {
                                    "Hide hidden connections"
                                } else {
                                    "Show hidden connections"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_hidden_connections = !this.show_hidden_connections;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("exp-mode-toggle")
                            .outline()
                            .with_size(Size::XSmall)
                            .icon(if self.prefs.explorer_detailed {
                                IconName::Layers
                            } else {
                                IconName::Columns3
                            })
                            .label(if self.prefs.explorer_detailed { "Full" } else { "Simple" })
                            .tooltip("Toggle Explorer tree between Simple and Complete Details")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefs.explorer_detailed = !this.prefs.explorer_detailed;
                                if this.prefs.explorer_detailed {
                                    let ids: Vec<Uuid> = this.profiles.iter().map(|p| p.id).collect();
                                    for cid in ids {
                                        if this.expanded_nodes.contains(&format!("conn:{cid}")) {
                                            this.expand_default_detailed_nodes(cid);
                                        }
                                    }
                                }
                                this.apply_preferences(cx);
                            })),
                    )
                    .child(
                        Button::new("exp-add")
                            .outline()
                            .with_size(Size::XSmall)
                            .icon(IconName::Plus)
                            .tooltip("New Database Connection")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_connection_modal_focused(window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id("explorer-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.explorer_scroll)
                            .py_1()
                            .pb_4()
                            .pl_0()
                            .pr_3()
                            .gap_0()
                            .children(flat_items),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .w(px(14.0))
                            .child(
                                Scrollbar::vertical(&self.explorer_scroll)
                                    .scrollbar_show(ScrollbarShow::Always),
                            ),
                    ),
            )
    }

    pub(super) fn expand_default_detailed_nodes(&mut self, cid: Uuid) {
        self.expanded_nodes.insert(format!("det:{cid}:dbs"));
        let Some(cat) = self.catalogs.get(&cid) else {
            return;
        };
        let engine = self
            .profiles
            .iter()
            .find(|p| p.id == cid)
            .map(|p| p.engine.clone())
            .unwrap_or(EngineKind::PostgreSql);
        let uses_schemas = engine.explorer_uses_schemas();
        if let Some(db) = cat.databases.first() {
            self.expanded_nodes.insert(format!("det:{cid}:db:{}", db.name));
            if uses_schemas {
                self.expanded_nodes
                    .insert(format!("det:{cid}:db:{}:schemas", db.name));
            }
            let target_sc = db
                .schemas
                .iter()
                .find(|s| s.name == "public" || s.name == "main" || s.name == "dbo")
                .or_else(|| db.schemas.first());
            if let Some(sc) = target_sc {
                self.expanded_nodes
                    .insert(format!("det:{cid}:db:{}:sc:{}", db.name, sc.name));
            }
        }
    }

    pub(super) fn explorer_depth_guides(depth: u16, theme: &ResolvedKoshTheme) -> gpui::AnyElement {
        if depth == 0 {
            return div().w(px(2.0)).h_full().flex_shrink_0().into_any_element();
        }
        let guide_col = theme.border.opacity(0.65);
        h_flex()
            .h_full()
            .flex_shrink_0()
            .children((0..depth).map(|_| {
                div()
                    .w(px(12.0))
                    .h_full()
                    .flex()
                    .justify_center()
                    .child(div().w(px(1.0)).h_full().bg(guide_col))
            }))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn explorer_folder_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        node_key: String,
        id_str: String,
        depth: u16,
        icon: IconName,
        icon_color: gpui::Hsla,
        label: String,
        count: Option<usize>,
    ) -> gpui::AnyElement {
        let is_open = self.expanded_nodes.contains(&node_key);
        h_flex()
            .id(SharedString::from(id_str))
            .w_full()
            .h(scaled_px(24.0, &self.prefs))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                let expanded = if !this.expanded_nodes.insert(node_key.clone()) {
                    this.expanded_nodes.remove(&node_key);
                    false
                } else {
                    true
                };
                if expanded
                    && let Some(rest) = node_key.strip_prefix("det:")
                    && let Some((cid_s, db_part)) = rest.split_once(":db:")
                    && !db_part.contains(':')
                    && let Ok(cid) = Uuid::parse_str(cid_s)
                    && let Some(sess) = this.manager.get_session(cid)
                    && matches!(
                        sess.engine(),
                        EngineKind::MySql
                            | EngineKind::MariaDb
                            | EngineKind::MongoDb
                            | EngineKind::ClickHouse
                    )
                {
                    this.switch_active_database(cid, db_part.to_string(), window, cx);
                    return;
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(
                        div()
                            .w(px(14.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.text_secondary)
                            .child(
                                Icon::new(if is_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(13.5)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(18.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(icon_color)
                            .child(Icon::new(icon).size(px(14.5))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_primary)
                            .truncate()
                            .child(label),
                    ),
            )
            .when_some(count, |h, n| {
                h.child(
                    div()
                        .flex_shrink_0()
                        .ml_1p5()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(r_xs(cx))
                        .bg(icon_color.opacity(0.14))
                        .text_size(rems(0.84))
                        .line_height(rems(1.0))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(icon_color)
                        .child(format!("{n}")),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn explorer_action_leaf(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        id_str: String,
        depth: u16,
        icon: IconName,
        icon_color: gpui::Hsla,
        label: String,
        badge: Option<String>,
        conn_id: Uuid,
        tab_title: String,
        sql: Option<String>,
    ) -> gpui::AnyElement {
        h_flex()
            .id(SharedString::from(id_str))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .when(sql.is_some(), |el| el.cursor_pointer())
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(sql_q) = sql.clone() {
                    this.open_diagnostic_query_tab(tab_title.clone(), conn_id, sql_q, window, cx);
                }
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(div().w(px(2.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(icon_color)
                            .child(Icon::new(icon).size(px(13.5))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_secondary)
                            .truncate()
                            .child(label),
                    ),
            )
            .when_some(badge, |h, b| {
                h.child(
                    div()
                        .flex_shrink_0()
                        .ml_1p5()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(r_xs(cx))
                        .bg(icon_color.opacity(0.12))
                        .text_size(rems(0.84))
                        .line_height(rems(1.0))
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(icon_color)
                        .child(b),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn explorer_table_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        cid: Uuid,
        sc_name: &str,
        tbl: &TableInfo,
        depth: u16,
        expandable: bool,
        det_tbl_key: Option<String>,
        row_pos: &mut HashMap<String, usize>,
        idx: usize,
    ) -> gpui::AnyElement {
        let is_active_tbl = matches!(
            &self.active_table_context,
            Some((ac, asc, atn))
                if *ac == cid
                    && atn == &tbl.name
                    && (asc.is_none()
                        || asc.as_deref() == tbl.schema.as_deref()
                        || asc.as_deref() == Some(sc_name))
        );
        row_pos.insert(
            format!("tbl:{cid}:{}:{}", tbl.schema.as_deref().unwrap_or(sc_name), tbl.name),
            idx,
        );
        row_pos.insert(format!("tbl:{cid}::{}", tbl.name), idx);

        let tbl_clone = tbl.clone();
        let tbl_rclick = tbl.clone();
        let fk_count = tbl.foreign_keys.len();
        let row_label = match (tbl.kind, tbl.row_count_estimate) {
            (TableKind::Collection, Some(n)) => format!("{} ({n} docs)", tbl.name),
            (_, Some(n)) => format!("{} ({n})", tbl.name),
            (_, None) => tbl.name.clone(),
        };
        let (obj_icon, obj_color) = match tbl.kind {
            TableKind::Collection => (IconName::DbCollection, hex_hsla("#10B981")),
            TableKind::ExternalTable => (IconName::Link2, hex_hsla("#14B8A6")),
            _ => (IconName::Table2, theme.accent),
        };
        let is_open = det_tbl_key
            .as_ref()
            .is_some_and(|k| self.expanded_nodes.contains(k));
        let id_prefix = if det_tbl_key.is_some() { "det-tbl" } else { "tbl" };

        h_flex()
            .id(SharedString::from(format!(
                "{id_prefix}-{cid}-{sc_name}-{}",
                tbl.name
            )))
            .w_full()
            .h(scaled_px(24.0, &self.prefs))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .bg(if is_active_tbl {
                theme.selection_bg
            } else {
                gpui::transparent_black()
            })
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_data(cid, &tbl_clone, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = Some(WorkspaceContextMenu {
                        position: ev.position,
                        target: WorkspaceMenuTarget::ExplorerTable(cid, tbl_rclick.clone()),
                    });
                    cx.notify();
                }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(if expandable {
                        let key_opt = det_tbl_key.clone();
                        div()
                            .id(SharedString::from(format!(
                                "det-tbl-exp-{cid}-{sc_name}-{}",
                                tbl.name
                            )))
                            .w(px(14.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.text_secondary)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(key) = &key_opt
                                    && !this.expanded_nodes.insert(key.clone())
                                {
                                    this.expanded_nodes.remove(key);
                                }
                                cx.notify();
                            }))
                            .child(
                                Icon::new(if is_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(13.5)),
                            )
                            .into_any_element()
                    } else {
                        div().w(px(2.0)).h_full().flex_shrink_0().into_any_element()
                    })
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(obj_color)
                            .child(Icon::new(obj_icon).size(px(14.0))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_primary)
                            .font_weight(if is_active_tbl {
                                gpui::FontWeight::SEMIBOLD
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .truncate()
                            .child(row_label),
                    ),
            )
            .when(fk_count > 0, |h| {
                h.child(
                    h_flex()
                        .flex_shrink_0()
                        .ml_1p5()
                        .px_1p5()
                        .py(px(1.0))
                        .rounded(r_xs(cx))
                        .bg(theme.success.opacity(0.16))
                        .gap_0p5()
                        .items_center()
                        .text_size(rems(0.84))
                        .line_height(rems(1.0))
                        .text_color(theme.success)
                        .child(Icon::new(IconName::Link2).size(px(11.0)))
                        .child(format!("{fk_count}")),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn explorer_view_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        cid: Uuid,
        sc_name: &str,
        vw: &TableInfo,
        depth: u16,
        row_pos: &mut HashMap<String, usize>,
        idx: usize,
    ) -> gpui::AnyElement {
        row_pos.insert(
            format!("tbl:{cid}:{}:{}", vw.schema.as_deref().unwrap_or(sc_name), vw.name),
            idx,
        );
        row_pos.insert(format!("tbl:{cid}::{}", vw.name), idx);
        let vw_clone = vw.clone();
        let vw_rclick = vw.clone();
        let badge = if vw.kind == TableKind::MaterializedView { "MV" } else { "V" };
        let teal = hex_hsla("#14B8A6");
        h_flex()
            .id(SharedString::from(format!(
                "vw-{cid}-{sc_name}-{badge}-{}",
                vw.name
            )))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_table_data(cid, &vw_clone, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.context_menu = Some(WorkspaceContextMenu {
                        position: ev.position,
                        target: WorkspaceMenuTarget::ExplorerView(cid, vw_rclick.clone()),
                    });
                    cx.notify();
                }),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(div().w(px(2.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(teal)
                            .child(Icon::new(IconName::Eye).size(px(14.0))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_secondary)
                            .truncate()
                            .child(vw.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .ml_1p5()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(r_xs(cx))
                    .bg(teal.opacity(0.14))
                    .text_size(rems(0.84))
                    .line_height(rems(1.0))
                    .text_color(teal)
                    .child(badge),
            )
            .into_any_element()
    }

    pub(super) fn explorer_routine_row(
        &self,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        cid: Uuid,
        sc_name: &str,
        rtn: &RoutineInfo,
        depth: u16,
    ) -> gpui::AnyElement {
        let rtn_clone = rtn.clone();
        let icon = if rtn.kind == RoutineKind::Aggregate {
            IconName::Sigma
        } else {
            IconName::Play
        };
        let violet = hex_hsla("#8B5CF6");
        h_flex()
            .id(SharedString::from(format!(
                "rtn-{cid}-{sc_name}-{}-{}",
                rtn.kind.label(),
                rtn.name
            )))
            .w_full()
            .h(px(24.0))
            .pl(px(4.0))
            .pr_2()
            .items_center()
            .justify_between()
            .rounded(r_xs(cx))
            .hover(|s| s.bg(theme.bg_elevated))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_routine_ddl(cid, &rtn_clone, window, cx);
            }))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .gap_1()
                    .items_center()
                    .overflow_hidden()
                    .child(Self::explorer_depth_guides(depth, theme))
                    .child(div().w(px(2.0)).h_full().flex_shrink_0())
                    .child(
                        div()
                            .w(px(16.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(violet)
                            .child(Icon::new(icon).size(px(13.5))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(0.88))
                            .text_color(theme.text_secondary)
                            .truncate()
                            .child(rtn.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .ml_1p5()
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(r_xs(cx))
                    .bg(violet.opacity(0.14))
                    .text_size(rems(0.84))
                    .line_height(rems(1.0))
                    .text_color(violet)
                    .child(rtn.kind.label().to_string()),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_redis_keyspaces(
        &self,
        cid: Uuid,
        engine: &EngineKind,
        cat: &CatalogSnapshot,
        filter_text: &str,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        flat_items: &mut Vec<gpui::AnyElement>,
        detailed: bool,
    ) {
        let eng_col = engine_color(engine);
        let root_depth = if detailed {
            let ks_root_key = format!("det:{cid}:dbs");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                ks_root_key.clone(),
                format!("det-ks-{cid}"),
                1,
                IconName::DbKeyspace,
                eng_col,
                "Keyspaces".to_string(),
                Some(cat.databases.len()),
            ));
            if !self.expanded_nodes.contains(&ks_root_key) {
                return;
            }
            2
        } else {
            1
        };

        for db in &cat.databases {
            let db_key = format!("det:{cid}:db:{}", db.name);
            let total_keys: usize = db
                .schemas
                .iter()
                .flat_map(|s| s.key_namespaces.iter())
                .map(|ns| ns.estimated_count)
                .sum();
            let show_db = if detailed {
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    db_key.clone(),
                    format!("det-rdb-{cid}-{}", db.name),
                    root_depth,
                    IconName::DbKeyspace,
                    eng_col,
                    db.name.clone(),
                    Some(total_keys),
                ));
                self.expanded_nodes.contains(&db_key)
            } else {
                flat_items.push(
                    h_flex()
                        .w_full()
                        .h(px(22.0))
                        .pl(px(4.0))
                        .pr_2()
                        .gap_1()
                        .items_center()
                        .child(Self::explorer_depth_guides(root_depth, theme))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(eng_col)
                                .child(Icon::new(IconName::DbKeyspace).size(px(13.0))),
                        )
                        .child(
                            div()
                                .text_size(rems(0.86))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .truncate()
                                .child(format!("{} · {total_keys} keys", db.name)),
                        )
                        .into_any_element(),
                );
                true
            };
            if !show_db {
                continue;
            }

            let prefix_depth = root_depth + 1;
            for sc in &db.schemas {
                for (ns_ix, ns) in sc.key_namespaces.iter().enumerate() {
                    let matching: Vec<(usize, &String, &str)> = ns
                        .sample_keys
                        .iter()
                        .enumerate()
                        .filter_map(|(k_ix, key)| {
                            if !filter_text.is_empty() && !fuzzy_matches(filter_text, key) {
                                return None;
                            }
                            let ktype = ns
                                .key_types
                                .get(k_ix)
                                .map(|s| s.as_str())
                                .unwrap_or("KEY");
                            Some((k_ix, key, ktype))
                        })
                        .collect();

                    if !filter_text.is_empty() && matching.is_empty() {
                        continue;
                    }

                    let ns_key = format!("det:{cid}:db:{}:ns:{}", db.name, ns.prefix);
                    let ns_open = if filter_text.is_empty() {
                        flat_items.push(self.explorer_folder_row(
                            theme,
                            cx,
                            ns_key.clone(),
                            format!("det-rns-{cid}-{}-{ns_ix}", db.name),
                            prefix_depth,
                            IconName::DbKeyspace,
                            hex_hsla("#F59E0B"),
                            ns.prefix.clone(),
                            Some(ns.estimated_count),
                        ));
                        self.expanded_nodes.contains(&ns_key)
                    } else {
                        true
                    };

                    if ns_open {
                        let key_depth = if filter_text.is_empty() {
                            prefix_depth + 1
                        } else {
                            prefix_depth
                        };
                        for (k_ix, key_name, ktype) in matching {
                            let col = redis_key_type_color(ktype, theme);
                            let q = redis_inspect_query(key_name, ktype);
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-rkey-{cid}-{}-{ns_ix}-{k_ix}", db.name),
                                key_depth,
                                IconName::KeyRound,
                                col,
                                key_name.clone(),
                                Some(ktype.to_string()),
                                cid,
                                format!("Key: {key_name}"),
                                Some(q),
                            ));
                        }
                    }
                }
            }

            if detailed {
                let diag_key = format!("det:{cid}:db:{}:tools", db.name);
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    diag_key.clone(),
                    format!("det-rdiag-{cid}-{}", db.name),
                    prefix_depth,
                    IconName::Play,
                    hex_hsla("#06B6D4"),
                    "Keyspace Diagnostics".to_string(),
                    None,
                ));
                if self.expanded_nodes.contains(&diag_key) {
                    for (topic, label, col) in [
                        ("keyspace_stats", "Keyspace Summary (INFO keyspace)", hex_hsla("#06B6D4")),
                        ("memory_stats", "Memory Stats (MEMORY STATS)", hex_hsla("#8B5CF6")),
                        ("slowlog", "Slowlog Entries (SLOWLOG GET)", hex_hsla("#F59E0B")),
                    ] {
                        if let Some(q) = diagnostic_sql_for(engine, topic, Some(&db.name), None) {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-rtool-{cid}-{}-{topic}", db.name),
                                prefix_depth + 1,
                                IconName::Play,
                                col,
                                label.to_string(),
                                Some("CMD".to_string()),
                                cid,
                                label.to_string(),
                                Some(q),
                            ));
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_detailed_explorer_for_profile(
        &self,
        prof: &ConnectionProfile,
        cat: &CatalogSnapshot,
        filter_text: &str,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        flat_items: &mut Vec<gpui::AnyElement>,
        row_pos: &mut HashMap<String, usize>,
    ) {
        let cid = prof.id;
        let engine = &prof.engine;
        let eng_col = engine_color(engine);
        let eng_ico = engine_icon(engine);

        if matches!(engine, EngineKind::Redis | EngineKind::Valkey) {
            self.push_redis_keyspaces(cid, engine, cat, filter_text, theme, cx, flat_items, true);
            if !filter_text.is_empty() {
                return;
            }
            let admin_key = format!("det:{cid}:admin");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                admin_key.clone(),
                format!("det-admin-{cid}"),
                1,
                IconName::Settings2,
                hex_hsla("#EC4899"),
                "Cluster & Server".to_string(),
                None,
            ));
            if self.expanded_nodes.contains(&admin_key) {
                for (topic, label) in [
                    ("sessions", "Connected Clients (CLIENT LIST)"),
                    ("variables", "Live Config (CONFIG GET *)"),
                    ("memory_stats", "Memory Usage"),
                    ("slowlog", "Slowlog History"),
                ] {
                    if let Some(sql) = diagnostic_sql_for(engine, topic, None, None) {
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-adm-{cid}-{topic}"),
                            2,
                            IconName::Play,
                            theme.accent,
                            label.to_string(),
                            Some("CMD".to_string()),
                            cid,
                            format!("{}: {label}", prof.name),
                            Some(sql),
                        ));
                    }
                }
            }
            flat_items.push(self.explorer_action_leaf(
                theme,
                cx,
                format!("det-root-sysinfo-{cid}"),
                1,
                IconName::Info,
                theme.selection_border,
                "Server Info (INFO server)".to_string(),
                None,
                cid,
                format!("{}: Server Info", prof.name),
                diagnostic_sql_for(engine, "system_info", None, None),
            ));
            return;
        }

        if !filter_text.is_empty() {
            for db in &cat.databases {
                for sc in &db.schemas {
                    for tbl in &sc.tables {
                        if fuzzy_matches(filter_text, &tbl.name)
                            || fuzzy_matches(filter_text, &format!("{}.{}", sc.name, tbl.name))
                        {
                            let idx = flat_items.len();
                            flat_items.push(self.explorer_table_row(
                                theme, cx, cid, &sc.name, tbl, 1, false, None, row_pos, idx,
                            ));
                        }
                    }
                    for vw in &sc.views {
                        if fuzzy_matches(filter_text, &vw.name)
                            || fuzzy_matches(filter_text, &format!("{}.{}", sc.name, vw.name))
                        {
                            let idx = flat_items.len();
                            flat_items.push(self.explorer_view_row(
                                theme, cx, cid, &sc.name, vw, 1, row_pos, idx,
                            ));
                        }
                    }
                    for rtn in &sc.routines {
                        if fuzzy_matches(filter_text, &rtn.name) {
                            flat_items.push(self.explorer_routine_row(
                                theme, cx, cid, &sc.name, rtn, 1,
                            ));
                        }
                    }
                }
            }
            return;
        }

        let dbs_label = if matches!(engine, EngineKind::Sqlite | EngineKind::LibSql) {
            "Catalogs"
        } else {
            "Databases"
        };
        let dbs_key = format!("det:{cid}:dbs");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            dbs_key.clone(),
            format!("det-dbs-{cid}"),
            1,
            IconName::Database,
            eng_col,
            dbs_label.to_string(),
            Some(cat.databases.len()),
        ));

        if self.expanded_nodes.contains(&dbs_key) {
            let uses_schemas = engine.explorer_uses_schemas();
            for db in &cat.databases {
                let db_key = format!("det:{cid}:db:{}", db.name);
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    db_key.clone(),
                    format!("det-db-{cid}-{}", db.name),
                    2,
                    eng_ico.clone(),
                    eng_col,
                    db.name.clone(),
                    None,
                ));
                if !self.expanded_nodes.contains(&db_key) {
                    continue;
                }

                if uses_schemas {
                    let schemas_key = format!("det:{cid}:db:{}:schemas", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        schemas_key.clone(),
                        format!("det-schemas-{cid}-{}", db.name),
                        3,
                        IconName::Layers,
                        hex_hsla("#6366F1"),
                        "Schemas".to_string(),
                        Some(db.schemas.len()),
                    ));
                    if self.expanded_nodes.contains(&schemas_key) {
                        for sc in &db.schemas {
                            let sc_key = format!("det:{cid}:db:{}:sc:{}", db.name, sc.name);
                            flat_items.push(self.explorer_folder_row(
                                theme,
                                cx,
                                sc_key.clone(),
                                format!("det-sc-{cid}-{}-{}", db.name, sc.name),
                                4,
                                IconName::Layers,
                                hex_hsla("#818CF8"),
                                sc.name.clone(),
                                None,
                            ));
                            if self.expanded_nodes.contains(&sc_key) {
                                self.push_detailed_schema_contents(
                                    cid,
                                    engine,
                                    &db.name,
                                    sc,
                                    &sc_key,
                                    5,
                                    matches!(engine, EngineKind::PostgreSql),
                                    theme,
                                    cx,
                                    flat_items,
                                    row_pos,
                                );
                            }
                        }
                    }
                } else {
                    for sc in &db.schemas {
                        let sc_key = format!("det:{cid}:db:{}:sc:{}", db.name, sc.name);
                        self.push_detailed_schema_contents(
                            cid,
                            engine,
                            &db.name,
                            sc,
                            &sc_key,
                            3,
                            false,
                            theme,
                            cx,
                            flat_items,
                            row_pos,
                        );
                    }
                    if *engine == EngineKind::MongoDb {
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-mongo-dbstats-{cid}-{}", db.name),
                            3,
                            IconName::ChartPie,
                            hex_hsla("#0EA5E9"),
                            "Database Stats (dbStats)".to_string(),
                            Some("JSON".to_string()),
                            cid,
                            format!("dbStats ({})", db.name),
                            diagnostic_sql_for(engine, "db_stats", Some(&db.name), None),
                        ));
                    }
                    if matches!(engine, EngineKind::MySql | EngineKind::MariaDb) || !db.events.is_empty() {
                        let ev_key = format!("det:{cid}:db:{}:events", db.name);
                        flat_items.push(self.explorer_folder_row(
                            theme,
                            cx,
                            ev_key.clone(),
                            format!("det-evts-{cid}-{}", db.name),
                            3,
                            IconName::DbEvent,
                            theme.warning,
                            "Scheduled Events".to_string(),
                            Some(db.events.len()),
                        ));
                        if self.expanded_nodes.contains(&ev_key) {
                            let sql = diagnostic_sql_for(engine, "events", Some(&db.name), None);
                            for ev in &db.events {
                                flat_items.push(self.explorer_action_leaf(
                                    theme,
                                    cx,
                                    format!("det-evt-{cid}-{}-{}", db.name, ev.name),
                                    4,
                                    IconName::DbEvent,
                                    theme.warning,
                                    ev.name.clone(),
                                    ev.status.clone(),
                                    cid,
                                    format!("Events ({})", db.name),
                                    sql.clone(),
                                ));
                            }
                            if let Some(q) = sql {
                                flat_items.push(self.explorer_action_leaf(
                                    theme,
                                    cx,
                                    format!("det-evt-all-{cid}-{}", db.name),
                                    4,
                                    IconName::Play,
                                    theme.accent,
                                    "Query Scheduled Events".to_string(),
                                    Some("SQL".to_string()),
                                    cid,
                                    "Events".to_string(),
                                    Some(q),
                                ));
                            }
                        }
                    }
                }

                if matches!(engine, EngineKind::PostgreSql) {
                    let evtrg_key = format!("det:{cid}:db:{}:evtrg", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        evtrg_key.clone(),
                        format!("det-evtrg-{cid}-{}", db.name),
                        3,
                        IconName::DbEvent,
                        hex_hsla("#F97316"),
                        "Event Triggers".to_string(),
                        Some(db.event_triggers.len()),
                    ));
                    if self.expanded_nodes.contains(&evtrg_key) {
                        let sql = diagnostic_sql_for(engine, "event_triggers", None, None);
                        for et in &db.event_triggers {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-evtrg-item-{cid}-{}", et.name),
                                4,
                                IconName::DbEvent,
                                theme.warning,
                                et.name.clone(),
                                Some(et.event.clone()),
                                cid,
                                "Event Triggers".to_string(),
                                sql.clone(),
                            ));
                        }
                        if let Some(q) = sql {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-evtrg-q-{cid}"),
                                4,
                                IconName::Play,
                                theme.accent,
                                "Inspect Event Triggers".to_string(),
                                Some("SQL".to_string()),
                                cid,
                                "Event Triggers".to_string(),
                                Some(q),
                            ));
                        }
                    }

                    let ext_key = format!("det:{cid}:db:{}:ext", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        ext_key.clone(),
                        format!("det-ext-{cid}-{}", db.name),
                        3,
                        IconName::Puzzle,
                        theme.success,
                        "Extensions".to_string(),
                        Some(db.extensions.len()),
                    ));
                    if self.expanded_nodes.contains(&ext_key) {
                        let sql = diagnostic_sql_for(engine, "extensions", None, None);
                        for ext in &db.extensions {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-ext-item-{cid}-{}", ext.name),
                                4,
                                IconName::Puzzle,
                                theme.success,
                                ext.name.clone(),
                                ext.version.clone(),
                                cid,
                                "Extensions".to_string(),
                                sql.clone(),
                            ));
                        }
                        if let Some(q) = sql {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-ext-q-{cid}"),
                                4,
                                IconName::Play,
                                theme.accent,
                                "Inspect Available Extensions".to_string(),
                                Some("SQL".to_string()),
                                cid,
                                "Extensions".to_string(),
                                Some(q),
                            ));
                        }
                    }

                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-storage-{cid}-{}", db.name),
                        3,
                        IconName::HardDrive,
                        hex_hsla("#0EA5E9"),
                        "Storage & Tablespaces".to_string(),
                        None,
                        cid,
                        "Storage & Sizes".to_string(),
                        diagnostic_sql_for(engine, "storage", Some(&db.name), None),
                    ));
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-db-sysinfo-{cid}-{}", db.name),
                        3,
                        IconName::Info,
                        theme.selection_border,
                        "System Info".to_string(),
                        None,
                        cid,
                        "System Info".to_string(),
                        diagnostic_sql_for(engine, "system_info", Some(&db.name), None),
                    ));

                    let roles_key = format!("det:{cid}:db:{}:roles", db.name);
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        roles_key.clone(),
                        format!("det-roles-{cid}-{}", db.name),
                        3,
                        IconName::DbShield,
                        theme.success,
                        "Roles".to_string(),
                        Some(cat.roles.len()),
                    ));
                    if self.expanded_nodes.contains(&roles_key) {
                        let sql = diagnostic_sql_for(engine, "roles", None, None);
                        for r in &cat.roles {
                            let badge = if r.is_superuser {
                                "superuser"
                            } else if r.can_login {
                                "login"
                            } else {
                                "nologin"
                            };
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-role-item-{cid}-{}", r.name),
                                4,
                                IconName::DbShield,
                                theme.success,
                                r.name.clone(),
                                Some(badge.to_string()),
                                cid,
                                "Roles".to_string(),
                                sql.clone(),
                            ));
                        }
                        if let Some(q) = sql {
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-roles-q-{cid}"),
                                4,
                                IconName::Play,
                                theme.accent,
                                "Inspect All Roles".to_string(),
                                Some("SQL".to_string()),
                                cid,
                                "Roles".to_string(),
                                Some(q),
                            ));
                        }
                    }
                }
            }
        }

        if !matches!(engine, EngineKind::PostgreSql)
            && (matches!(engine, EngineKind::MySql | EngineKind::MariaDb | EngineKind::MongoDb | EngineKind::SqlServer)
                || !cat.roles.is_empty())
        {
            let users_label = match engine {
                EngineKind::MySql | EngineKind::MariaDb => "Users & Grants",
                EngineKind::SqlServer => "Logins & Users",
                _ => "Users",
            };
            let users_key = format!("det:{cid}:users");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                users_key.clone(),
                format!("det-users-{cid}"),
                1,
                IconName::DbShield,
                theme.success,
                users_label.to_string(),
                if cat.roles.is_empty() { None } else { Some(cat.roles.len()) },
            ));
            if self.expanded_nodes.contains(&users_key) {
                let sql = diagnostic_sql_for(engine, "roles", None, None);
                for u in &cat.roles {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-user-item-{cid}-{}", u.name),
                        2,
                        IconName::DbShield,
                        theme.text_secondary,
                        u.name.clone(),
                        if u.is_superuser { Some("admin".to_string()) } else { None },
                        cid,
                        users_label.to_string(),
                        sql.clone(),
                    ));
                }
                if let Some(q) = sql {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-users-q-{cid}"),
                        2,
                        IconName::Play,
                        theme.accent,
                        format!("Inspect {users_label}"),
                        Some(if *engine == EngineKind::MongoDb { "JSON" } else { "SQL" }.to_string()),
                        cid,
                        users_label.to_string(),
                        Some(q),
                    ));
                }
            }
        }

        let admin_label = match engine {
            EngineKind::MongoDb => "Operations & Status",
            EngineKind::Sqlite | EngineKind::LibSql => "Pragmas & Storage",
            _ => "Administer",
        };
        let admin_topics: &[(&str, &str)] = if *engine == EngineKind::MongoDb {
            &[
                ("sessions", "Active Operations (currentOp)"),
                ("server_status", "Server Status (serverStatus)"),
                ("host_info", "Host Info (hostInfo)"),
            ]
        } else {
            &[
                ("sessions", "Session Manager"),
                ("locks", "Locks"),
                ("variables", "Server Variables"),
                ("storage", "Storage & Sizes"),
            ]
        };
        let admin_key = format!("det:{cid}:admin");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            admin_key.clone(),
            format!("det-admin-{cid}"),
            1,
            IconName::Settings2,
            hex_hsla("#EC4899"),
            admin_label.to_string(),
            None,
        ));
        if self.expanded_nodes.contains(&admin_key) {
            for (topic, label) in admin_topics {
                if let Some(sql) = diagnostic_sql_for(engine, topic, None, None) {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-adm-{cid}-{topic}"),
                        2,
                        IconName::Play,
                        theme.accent,
                        (*label).to_string(),
                        None,
                        cid,
                        format!("{}: {label}", prof.name),
                        Some(sql),
                    ));
                }
            }
        }

        flat_items.push(self.explorer_action_leaf(
            theme,
            cx,
            format!("det-root-sysinfo-{cid}"),
            1,
            IconName::Info,
            theme.selection_border,
            if *engine == EngineKind::MongoDb {
                "Build Info".to_string()
            } else {
                "System Info".to_string()
            },
            None,
            cid,
            format!("{}: System Info", prof.name),
            diagnostic_sql_for(engine, "system_info", None, None),
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_detailed_schema_contents(
        &self,
        cid: Uuid,
        engine: &EngineKind,
        db_name: &str,
        sc: &database_domain::SchemaInfo,
        sc_key: &str,
        depth: u16,
        schema_rich: bool,
        theme: &ResolvedKoshTheme,
        cx: &mut Context<Self>,
        flat_items: &mut Vec<gpui::AnyElement>,
        row_pos: &mut HashMap<String, usize>,
    ) {
        let base_tables: Vec<&TableInfo> = sc
            .tables
            .iter()
            .filter(|t| t.kind != TableKind::ExternalTable)
            .collect();
        let foreign_tables: Vec<&TableInfo> = sc
            .tables
            .iter()
            .filter(|t| t.kind == TableKind::ExternalTable)
            .collect();
        let plain_views: Vec<&TableInfo> = sc
            .views
            .iter()
            .filter(|v| v.kind != TableKind::MaterializedView)
            .collect();
        let mat_views: Vec<&TableInfo> = sc
            .views
            .iter()
            .filter(|v| v.kind == TableKind::MaterializedView)
            .collect();

        let all_indexes: Vec<(&TableInfo, &database_domain::IndexInfo)> = sc
            .tables
            .iter()
            .flat_map(|t| t.indexes.iter().map(move |ix| (t, ix)))
            .collect();
        let all_triggers: Vec<(&TableInfo, &database_domain::TriggerInfo)> = sc
            .tables
            .iter()
            .flat_map(|t| t.triggers.iter().map(move |tr| (t, tr)))
            .collect();

        let funcs: Vec<&RoutineInfo> = sc
            .routines
            .iter()
            .filter(|r| r.kind != RoutineKind::Aggregate)
            .collect();
        let aggs: Vec<&RoutineInfo> = sc
            .routines
            .iter()
            .filter(|r| r.kind == RoutineKind::Aggregate)
            .collect();

        let is_mongo = *engine == EngineKind::MongoDb;
        let is_clickhouse = *engine == EngineKind::ClickHouse;
        let is_duckdb = *engine == EngineKind::DuckDb;
        let container_label = if is_mongo { "Collections" } else { "Tables" };
        let container_icon = if is_mongo { IconName::DbCollection } else { IconName::Table2 };
        let container_color = if is_mongo { hex_hsla("#10B981") } else { theme.accent };

        let tbls_key = format!("{sc_key}:tables");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            tbls_key.clone(),
            format!("det-f-tbls-{cid}-{db_name}-{}", sc.name),
            depth,
            container_icon,
            container_color,
            container_label.to_string(),
            Some(base_tables.len()),
        ));
        if self.expanded_nodes.contains(&tbls_key) {
            for tbl in base_tables {
                let det_tbl_key = format!("{sc_key}:tbl:{}", tbl.name);
                let idx = flat_items.len();
                flat_items.push(self.explorer_table_row(
                    theme,
                    cx,
                    cid,
                    &sc.name,
                    tbl,
                    depth + 1,
                    true,
                    Some(det_tbl_key.clone()),
                    row_pos,
                    idx,
                ));
                if self.expanded_nodes.contains(&det_tbl_key) {
                    let cols_key = format!("{det_tbl_key}:cols");
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        cols_key.clone(),
                        format!("det-tcols-{cid}-{}-{}", sc.name, tbl.name),
                        depth + 2,
                        if is_mongo { IconName::Braces } else { IconName::Columns3 },
                        if is_mongo { hex_hsla("#38BDF8") } else { theme.accent },
                        if is_mongo { "Document Fields".to_string() } else { "Columns".to_string() },
                        Some(tbl.columns.len()),
                    ));
                    if self.expanded_nodes.contains(&cols_key) {
                        for col in &tbl.columns {
                            let badge = if col.is_primary_key {
                                format!("{} · PK", col.data_type)
                            } else if !col.nullable {
                                format!("{} · NN", col.data_type)
                            } else {
                                col.data_type.clone()
                            };
                            let (col_icon, col_color) = column_type_visual(
                                &col.data_type,
                                col.is_primary_key,
                                theme,
                                &self.prefs.grid_type_styles,
                            );
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-col-{cid}-{}-{}-{}", sc.name, tbl.name, col.name),
                                depth + 3,
                                col_icon,
                                col_color,
                                col.name.clone(),
                                Some(badge),
                                cid,
                                tbl.name.clone(),
                                None,
                            ));
                        }
                    }

                    let idx_key = format!("{det_tbl_key}:idx");
                    flat_items.push(self.explorer_folder_row(
                        theme,
                        cx,
                        idx_key.clone(),
                        format!("det-tidx-{cid}-{}-{}", sc.name, tbl.name),
                        depth + 2,
                        IconName::Zap,
                        theme.warning,
                        "Indexes".to_string(),
                        Some(tbl.indexes.len()),
                    ));
                    if self.expanded_nodes.contains(&idx_key) {
                        for ix in &tbl.indexes {
                            let cols = if ix.columns.is_empty() {
                                if ix.unique { "UNIQUE" } else { "INDEX" }.to_string()
                            } else {
                                ix.columns.join(", ")
                            };
                            flat_items.push(self.explorer_action_leaf(
                                theme,
                                cx,
                                format!("det-ix-{cid}-{}-{}-{}", sc.name, tbl.name, ix.name),
                                depth + 3,
                                IconName::Zap,
                                theme.warning,
                                ix.name.clone(),
                                Some(cols),
                                cid,
                                ix.name.clone(),
                                None,
                            ));
                        }
                    }

                    if !is_mongo && !is_clickhouse {
                        let fk_key = format!("{det_tbl_key}:fk");
                        flat_items.push(self.explorer_folder_row(
                            theme,
                            cx,
                            fk_key.clone(),
                            format!("det-tfk-{cid}-{}-{}", sc.name, tbl.name),
                            depth + 2,
                            IconName::Link2,
                            theme.success,
                            "Foreign Keys".to_string(),
                            Some(tbl.foreign_keys.len()),
                        ));
                        if self.expanded_nodes.contains(&fk_key) {
                            for fk in &tbl.foreign_keys {
                                flat_items.push(self.explorer_action_leaf(
                                    theme,
                                    cx,
                                    format!("det-fk-{cid}-{}-{}-{}", sc.name, tbl.name, fk.name),
                                    depth + 3,
                                    IconName::Link2,
                                    theme.success,
                                    fk.name.clone(),
                                    Some(format!("{} -> {}.{}", fk.column, fk.ref_table, fk.ref_column)),
                                    cid,
                                    fk.name.clone(),
                                    None,
                                ));
                            }
                        }

                        if !is_duckdb {
                            let trg_key = format!("{det_tbl_key}:trg");
                            flat_items.push(self.explorer_folder_row(
                                theme,
                                cx,
                                trg_key.clone(),
                                format!("det-ttrg-{cid}-{}-{}", sc.name, tbl.name),
                                depth + 2,
                                IconName::Zap,
                                hex_hsla("#F97316"),
                                "Triggers".to_string(),
                                Some(tbl.triggers.len()),
                            ));
                            if self.expanded_nodes.contains(&trg_key) {
                                for tr in &tbl.triggers {
                                    flat_items.push(self.explorer_action_leaf(
                                        theme,
                                        cx,
                                        format!("det-tr-{cid}-{}-{}-{}", sc.name, tbl.name, tr.name),
                                        depth + 3,
                                        IconName::Zap,
                                        hex_hsla("#F97316"),
                                        tr.name.clone(),
                                        Some(format!("{} {}", tr.timing, tr.event)),
                                        cid,
                                        tr.name.clone(),
                                        None,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        if schema_rich {
            let ftbls_key = format!("{sc_key}:ftables");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                ftbls_key.clone(),
                format!("det-f-ftbls-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Link2,
                hex_hsla("#14B8A6"),
                "Foreign Tables".to_string(),
                Some(foreign_tables.len()),
            ));
            if self.expanded_nodes.contains(&ftbls_key) {
                for ft in foreign_tables {
                    let idx = flat_items.len();
                    flat_items.push(self.explorer_table_row(
                        theme, cx, cid, &sc.name, ft, depth + 1, false, None, row_pos, idx,
                    ));
                }
            }
        }

        let views_key = format!("{sc_key}:views");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            views_key.clone(),
            format!("det-f-views-{cid}-{db_name}-{}", sc.name),
            depth,
            IconName::Eye,
            hex_hsla("#14B8A6"),
            "Views".to_string(),
            Some(plain_views.len()),
        ));
        if self.expanded_nodes.contains(&views_key) {
            for vw in plain_views {
                let idx = flat_items.len();
                flat_items.push(self.explorer_view_row(
                    theme, cx, cid, &sc.name, vw, depth + 1, row_pos, idx,
                ));
            }
        }

        if schema_rich || is_clickhouse {
            let mviews_key = format!("{sc_key}:mviews");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                mviews_key.clone(),
                format!("det-f-mviews-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Eye,
                hex_hsla("#14B8A6"),
                "Materialized Views".to_string(),
                Some(mat_views.len()),
            ));
            if self.expanded_nodes.contains(&mviews_key) {
                for mv in mat_views {
                    let idx = flat_items.len();
                    flat_items.push(self.explorer_view_row(
                        theme, cx, cid, &sc.name, mv, depth + 1, row_pos, idx,
                    ));
                }
            }
        }

        let idxs_key = format!("{sc_key}:indexes");
        flat_items.push(self.explorer_folder_row(
            theme,
            cx,
            idxs_key.clone(),
            format!("det-f-idxs-{cid}-{db_name}-{}", sc.name),
            depth,
            IconName::Zap,
            theme.warning,
            if is_mongo { "All Indexes".to_string() } else { "Indexes".to_string() },
            Some(all_indexes.len()),
        ));
        if self.expanded_nodes.contains(&idxs_key) {
            for (tbl, ix) in all_indexes {
                let badge = if ix.columns.is_empty() {
                    tbl.name.clone()
                } else {
                    format!("{} · {}", tbl.name, ix.columns.join(", "))
                };
                flat_items.push(self.explorer_action_leaf(
                    theme,
                    cx,
                    format!("det-sidx-{cid}-{}-{}-{}", sc.name, tbl.name, ix.name),
                    depth + 1,
                    IconName::Zap,
                    theme.warning,
                    ix.name.clone(),
                    Some(badge),
                    cid,
                    ix.name.clone(),
                    None,
                ));
            }
        }

        if !is_mongo {
            let funcs_label = if matches!(engine, EngineKind::MySql | EngineKind::MariaDb | EngineKind::SqlServer) {
                "Procedures & Functions"
            } else if is_duckdb {
                "Macros & Functions"
            } else {
                "Functions"
            };
            let funcs_key = format!("{sc_key}:funcs");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                funcs_key.clone(),
                format!("det-f-funcs-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Play,
                hex_hsla("#8B5CF6"),
                funcs_label.to_string(),
                Some(funcs.len()),
            ));
            if self.expanded_nodes.contains(&funcs_key) {
                for rtn in funcs {
                    flat_items.push(self.explorer_routine_row(
                        theme, cx, cid, &sc.name, rtn, depth + 1,
                    ));
                }
            }

            if !schema_rich && !is_clickhouse && !is_duckdb {
                let trgs_key = format!("{sc_key}:triggers");
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    trgs_key.clone(),
                    format!("det-f-trgs-{cid}-{db_name}-{}", sc.name),
                    depth,
                    IconName::Zap,
                    hex_hsla("#F97316"),
                    "Triggers".to_string(),
                    Some(all_triggers.len()),
                ));
                if self.expanded_nodes.contains(&trgs_key) {
                    for (tbl, tr) in all_triggers {
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-strg-{cid}-{}-{}-{}", sc.name, tbl.name, tr.name),
                            depth + 1,
                            IconName::Zap,
                            hex_hsla("#F97316"),
                            tr.name.clone(),
                            Some(tbl.name.clone()),
                            cid,
                            tr.name.clone(),
                            tr.definition.clone(),
                        ));
                    }
                }
            }

            if !is_clickhouse && (schema_rich || is_duckdb || !sc.sequences.is_empty()) {
                let seqs_key = format!("{sc_key}:sequences");
                flat_items.push(self.explorer_folder_row(
                    theme,
                    cx,
                    seqs_key.clone(),
                    format!("det-f-seqs-{cid}-{db_name}-{}", sc.name),
                    depth,
                    IconName::DbSequence,
                    hex_hsla("#EC4899"),
                    "Sequences".to_string(),
                    Some(sc.sequences.len()),
                ));
                if self.expanded_nodes.contains(&seqs_key) {
                    for seq in &sc.sequences {
                        let sql = diagnostic_sql_for(engine, "sequence", Some(&sc.name), Some(&seq.name));
                        flat_items.push(self.explorer_action_leaf(
                            theme,
                            cx,
                            format!("det-seq-{cid}-{}-{}", sc.name, seq.name),
                            depth + 1,
                            IconName::DbSequence,
                            hex_hsla("#EC4899"),
                            seq.name.clone(),
                            seq.data_type.clone(),
                            cid,
                            format!("Seq: {}", seq.name),
                            sql,
                        ));
                    }
                }
            }
        }

        if schema_rich {
            let types_key = format!("{sc_key}:types");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                types_key.clone(),
                format!("det-f-types-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::DbType,
                hex_hsla("#A855F7"),
                "Data types".to_string(),
                Some(sc.data_types.len()),
            ));
            if self.expanded_nodes.contains(&types_key) {
                for dt in &sc.data_types {
                    flat_items.push(self.explorer_action_leaf(
                        theme,
                        cx,
                        format!("det-dt-{cid}-{}-{}", sc.name, dt.name),
                        depth + 1,
                        IconName::DbType,
                        hex_hsla("#A855F7"),
                        dt.name.clone(),
                        Some(dt.kind.clone()),
                        cid,
                        dt.name.clone(),
                        diagnostic_sql_for(engine, "data_types", Some(&sc.name), Some(&dt.name)),
                    ));
                }
            }

            let aggs_key = format!("{sc_key}:aggs");
            flat_items.push(self.explorer_folder_row(
                theme,
                cx,
                aggs_key.clone(),
                format!("det-f-aggs-{cid}-{db_name}-{}", sc.name),
                depth,
                IconName::Sigma,
                hex_hsla("#8B5CF6"),
                "Aggregate functions".to_string(),
                Some(aggs.len()),
            ));
            if self.expanded_nodes.contains(&aggs_key) {
                for rtn in aggs {
                    flat_items.push(self.explorer_routine_row(
                        theme, cx, cid, &sc.name, rtn, depth + 1,
                    ));
                }
            }
        }
    }

}
