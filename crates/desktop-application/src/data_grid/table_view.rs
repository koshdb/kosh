//! Persist the view definition only. Restoring a tab never runs its filter.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableView {
    pub browser: bool,
    pub worksheet: bool,
    pub pages: bool,
    pub size: Option<usize>,
    pub offset: usize,
    pub sort: Option<(String, bool)>,
    pub recent: Vec<String>,
    // Object and service APIs can return short pages. These offsets are tied to live continuation
    // tokens and cannot be used again after restoring a workspace.
    #[serde(skip)]
    previous_offsets: Vec<usize>,
}

pub(super) fn row_offset(text: &str) -> Option<usize> {
    let row = text.trim().parse::<u32>().ok()?;
    (1..=i32::MAX as u32)
        .contains(&row)
        .then(|| row as usize - 1)
}

impl TableView {
    pub fn page_size(&self, fallback: usize) -> usize {
        self.size.unwrap_or(fallback).clamp(25, 2000)
    }

    pub fn page_size_for(&self, engine: &EngineKind, fallback: usize) -> usize {
        let size = self.page_size(fallback);
        match engine {
            EngineKind::S3 => size.min(1000),
            engine if engine.is_service() => size.min(500),
            _ => size,
        }
    }

    pub fn navigate(&mut self, engine: &EngineKind, delta: i32, result: &QueryResult, fallback: usize) -> bool {
        self.offset = match delta {
            0 => 0,
            -1 if result.page_offset > 0 => {
                if *engine == EngineKind::S3 || engine.is_service() {
                    self.previous_offsets.pop().unwrap_or(0)
                } else {
                    result.page_offset.saturating_sub(self.page_size_for(engine, fallback))
                }
            }
            1 if result.has_more => {
                if *engine == EngineKind::S3 || engine.is_service() {
                    if self.previous_offsets.len() >= 64 {
                        self.previous_offsets.remove(0);
                    }
                    self.previous_offsets.push(result.page_offset);
                }
                result.page_offset.saturating_add(result.grid.row_count)
            }
            _ => return false,
        };
        self.pages = true;
        true
    }

    pub fn reset_paging(&mut self) {
        self.offset = 0;
        self.previous_offsets.clear();
    }

    pub fn remember(&mut self, clause: &str) {
        self.recent.retain(|s| s != clause && s.len() <= 4096);
        if !clause.is_empty() && clause.len() <= 4096 {
            self.recent.insert(0, clause.to_owned());
        }
        self.recent.truncate(15);
    }

    pub fn clause(&self, engine: &EngineKind, filter: &str) -> Option<String> {
        if engine.is_service() {
            return None;
        }
        if *engine == EngineKind::S3 {
            return (!filter.is_empty()).then(|| filter.to_owned());
        }
        let mut body = filter.trim().trim_end_matches(';').trim().to_owned();
        if let Some((name, asc)) = &self.sort
            && engine.query_language() == database_domain::QueryLanguage::Sql
        {
            if !body.is_empty() {
                body.push(' ');
            }
            body.push_str("ORDER BY ");
            body.push_str(&engine.quote_identifier(name));
            body.push_str(if *asc { " ASC" } else { " DESC" });
        }
        (!body.is_empty()).then_some(body)
    }
}

impl DataGridView {
    pub fn set_browser_layout(&mut self, browser: bool, cx: &mut Context<Self>) {
        if let Some(view) = &mut self.table_view {
            view.browser = browser;
            cx.notify();
        }
    }

    pub fn set_table_view(&mut self, view: Option<TableView>, cx: &mut Context<Self>) {
        self.sort_col = view
            .as_ref()
            .filter(|_| self.engine != EngineKind::S3)
            .and_then(|v| v.sort.as_ref())
            .and_then(|(col, asc)| {
                self.result
                    .columns
                    .iter()
                    .position(|c| &c.name == col)
                    .map(|i| (i, *asc))
            });
        self.where_history = view.as_ref().map(|v| v.recent.clone()).unwrap_or_default();
        self.table_view = view;
        self.scroll_handle
            .0
            .borrow_mut()
            .base_handle
            .set_offset(Point::default());
        self.rebuild_display_rows(cx);
        cx.notify();
    }

    pub(super) fn sort_grid(&mut self, sort: Option<(usize, bool)>, cx: &mut Context<Self>) {
        if self.engine == EngineKind::S3 {
            return;
        }
        if let Some(mut view) = self.table_view.clone()
            && self.engine.query_language() == database_domain::QueryLanguage::Sql
        {
            if self.applied_where.to_ascii_lowercase().contains("order by") {
                cx.emit(DataGridEvent::StatusNotice(
                    "Remove ORDER BY from the filter before sorting by a header.".into(),
                ));
                return;
            }
            view.sort = sort.and_then(|(index, asc)| {
                self.result
                    .columns
                    .get(index)
                    .map(|col| (col.name.clone(), asc))
            });
            view.offset = 0;
            cx.emit(DataGridEvent::TableRequested(view));
        } else {
            self.sort_col = sort;
            self.rebuild_display_rows(cx);
            cx.notify();
        }
    }

    pub(super) fn cycle_sort(&mut self, column: usize, cx: &mut Context<Self>) {
        let next = match self.sort_col {
            Some((i, true)) if i == column => Some((i, false)),
            Some((i, false)) if i == column => None,
            _ => Some((column, true)),
        };
        self.sort_grid(next, cx);
    }

    pub(super) fn page_controls(
        &self,
        view: &TableView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let offset = self.result.page_offset;
        let len = self.result.grid.row_count;
        let label = if len == 0 {
            "0 rows".into()
        } else {
            format!("{}–{}", offset + 1, offset + len)
        };
        let locked = self.loading_more || self.loading_status.is_some() || self.applying_changes;
        let options = view.clone();
        let s3 = self.engine == EngineKind::S3;
        let service = self.engine.is_service();
        let sequential = s3 || service;
        let size = options.page_size_for(&self.engine, self.progressive_page_size);
        let grid = cx.entity();
        let extended = self.extra_tools;
        let btn = self.control_size;
        h_flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .child(
                Button::new("page-prev")
                    .ghost()
                    .compact()
                    .with_size(btn)
                    .icon(IconName::ChevronLeft)
                    .tooltip("Previous page")
                    .disabled(offset == 0 || locked)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DataGridEvent::PageRequested(-1)))),
            )
            .when_else(
                self.jump_open && !sequential,
                |strip| {
                    strip
                        .child(
                            div()
                                .w(px(105.))
                                .child(Input::new(&self.jump_input).with_size(btn)),
                        )
                        .when(self.jump_invalid, |s| {
                            s.child(div().text_xs().child("Enter 1–2147483647"))
                        })
                },
                |strip| {
                    strip.child(
                        Button::new("page-jump")
                            .ghost()
                            .compact()
                            .with_size(btn)
                            .label(label)
                            .tooltip(if sequential { "Use Next and Previous to browse consecutive pages" } else { "Go to row in filtered results" })
                            .disabled(locked || sequential)
                            .on_click(cx.listener(|g, _, window, cx| {
                                g.jump_invalid = false;
                                g.jump_open = true;
                                g.jump_input.update(cx, |i, cx| {
                                    i.set_value("", window, cx);
                                    i.focus(window, cx);
                                });
                                cx.notify();
                            })),
                    )
                },
            )
            .child(
                Button::new("page-next")
                    .ghost()
                    .compact()
                    .with_size(btn)
                    .icon(IconName::ChevronRight)
                    .tooltip("Next page")
                    .disabled(!self.result.has_more || locked)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(DataGridEvent::PageRequested(1)))),
            )
            .child(
                Button::new("page-settings")
                    .ghost()
                    .compact()
                    .with_size(btn)
                    .icon(IconName::Ellipsis)
                    .tooltip("Page size, loading, history and grid tools")
                    .dropdown_menu_with_anchor(Corner::TopRight, move |menu, window, _| {
                        let first = grid.clone();
                        let refresh = grid.clone();
                        let editor = grid.clone();
                        let mode = grid.clone();
                        let tools = grid.clone();
                        let mut menu = menu
                            .scrollable(true)
                            .max_h((window.viewport_size().height - px(20.)).min(px(420.)))
                            .when(options.browser, |menu| {
                                menu.item(PopupMenuItem::new(if service { "Open resource commands" } else if s3 { "Open S3 commands" } else { "Open SQL editor" }).on_click(
                                    move |_, _, cx| {
                                        editor.update(cx, |_, cx| {
                                            cx.emit(DataGridEvent::OpenTableSql)
                                        });
                                    },
                                ))
                                .item(
                                    PopupMenuItem::new("Refresh current page")
                                        .disabled(locked)
                                        .on_click(move |_, _, cx| {
                                            refresh.update(cx, |_, cx| {
                                                cx.emit(DataGridEvent::RefreshRequested)
                                            });
                                        }),
                                )
                            })
                            .item(PopupMenuItem::new("Grid tools").checked(extended).on_click(
                                move |_, _, cx| {
                                    tools.update(cx, |g, cx| {
                                        g.extra_tools = !g.extra_tools;
                                        cx.notify();
                                    });
                                },
                            ))
                            .item(
                                PopupMenuItem::new("First row")
                                    .disabled(offset == 0 || locked)
                                    .on_click(move |_, _, cx| {
                                        first.update(cx, |_, cx| {
                                            cx.emit(DataGridEvent::PageRequested(0))
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new("Load as I scroll")
                                    .checked(!options.pages)
                                    .disabled(locked || service)
                                    .on_click(move |_, _, cx| {
                                        mode.update(cx, |g, cx| {
                                            if let Some(mut new) = g.table_view.clone() {
                                                new.pages = !new.pages;
                                                cx.emit(DataGridEvent::TableMode(new.pages));
                                                g.table_view = Some(new);
                                                cx.notify();
                                            }
                                        })
                                    }),
                            );
                        for n in [25, 50, 100, 250, 500, 1000, 2000] {
                            if (s3 && n > 1000) || (service && n > 500) {
                                continue;
                            }
                            let target = grid.clone();
                            menu = menu.item(
                                PopupMenuItem::new(format!("{n} rows"))
                                    .checked(n == size)
                                    .disabled(locked)
                                    .on_click(move |_, _, cx| {
                                        target.update(cx, |g, cx| {
                                            if let Some(mut new) = g.table_view.clone() {
                                                new.size = Some(n);
                                                new.reset_paging();
                                                cx.emit(DataGridEvent::TableRequested(new));
                                            }
                                        })
                                    }),
                            );
                        }
                        if !options.recent.is_empty() {
                            menu = menu.label(if s3 { "Recent prefixes" } else { "Recent filters" });
                            for clause in options.recent.iter().take(5) {
                                let target = grid.clone();
                                let text = clause.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(text.chars().take(48).collect::<String>())
                                        .on_click(move |_, window, cx| {
                                            target.update(cx, |g, cx| {
                                                g.where_input.update(cx, |input, cx| {
                                                    input.set_value(text.clone(), window, cx)
                                                });
                                                g.focus_where(window, cx);
                                            });
                                        }),
                                );
                            }
                        }
                        menu
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_requests_are_bounded_and_ignore_sql_state() {
        for engine in [EngineKind::Kubernetes, EngineKind::Jenkins, EngineKind::RabbitMq] {
            let view = TableView { size: Some(2000), sort: Some(("name".into(), true)), ..Default::default() };
            assert_eq!(view.page_size_for(&engine, 2000), 500);
            assert_eq!(view.clause(&engine, "status = 1"), None);
        }
    }

    #[test]
    fn s3_pages_follow_visited_offsets_even_for_short_responses() {
        let mut view = TableView::default();
        let mut result = QueryResult::empty();
        result.has_more = true;
        for (start, count) in [(0, 50), (50, 17)] {
            result.page_offset = start;
            result.grid.row_count = count;
            assert!(view.navigate(&EngineKind::S3, 1, &result, 50));
            assert_eq!(view.offset, start + count);
        }
        result.page_offset = 67;
        assert!(view.navigate(&EngineKind::S3, -1, &result, 50));
        assert_eq!(view.offset, 50);
        view.reset_paging();
        assert_eq!(view.offset, 0);
        assert!(view.previous_offsets.is_empty());
    }

    #[test]
    fn s3_uses_literal_prefixes_and_bounded_pages() {
        let view = TableView {
            sort: Some(("key".into(), false)),
            size: Some(2000),
            ..Default::default()
        };
        assert_eq!(view.page_size_for(&EngineKind::S3, 2000), 1000);
        assert_eq!(view.page_size_for(&EngineKind::MySql, 2000), 2000);
        assert_eq!(view.clause(&EngineKind::S3, " log; ").as_deref(), Some(" log; "));
        assert_eq!(view.clause(&EngineKind::S3, ""), None);
    }

    #[test]
    fn jumps_are_one_based_and_bounded() {
        assert_eq!(row_offset(" 1 "), Some(0));
        assert_eq!(row_offset("900001"), Some(900000));
        for invalid in ["0", "-1", "99.2", "", "4294967296"] {
            assert_eq!(row_offset(invalid), None);
        }
    }

    #[test]
    fn bounded_history_and_quoted_order() {
        let mut view = TableView::default();
        for i in 0..22 {
            view.remember(&format!("id = {i}"));
        }
        view.remember("id = 10");
        assert_eq!(view.recent.len(), 15);
        assert_eq!(view.recent[0], "id = 10");
        assert_eq!(view.page_size(50000), 2000);
        view.sort = Some(("postal`code".into(), false));
        assert_eq!(
            view.clause(&EngineKind::MySql, "id > 8;").unwrap(),
            "id > 8 ORDER BY `postal``code` DESC"
        );
        assert_eq!(view.clause(&EngineKind::MongoDb, "{}").unwrap(), "{}");
        let saved = serde_json::to_string(&view).unwrap();
        assert_eq!(serde_json::from_str::<TableView>(&saved).unwrap(), view);
    }
}
