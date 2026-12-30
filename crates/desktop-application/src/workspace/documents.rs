//! Shared document controls for tables, consoles and combined worksheets.
use super::*;
use crate::dialog_states::{modal_backdrop, modal_card};
use gpui::{MouseDownEvent, ScrollDelta, ScrollWheelEvent};

pub(super) struct CloseDocuments {
    ids: HashSet<Uuid>,
    message: String,
    discard_selected: bool,
}

impl KoshWorkspace {
    pub(super) fn request_close_documents(
        &mut self,
        index: usize,
        others: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.tabs.len() || self.tabs.len() <= 1 || self.has_modal_open() {
            return;
        }
        let current = self.tabs[index].id;
        let mut ids = HashSet::new();
        let mut changed = 0;
        for tab in self.tabs.iter().filter(|t| (t.id == current) != others) {
            if self.document_busy(tab, cx) {
                self.status_notice = format!(
                    "{} is busy. Finish or cancel the operation before closing.",
                    tab.title
                );
                cx.notify();
                return;
            }
            if tab.dirty
                || tab
                    .grid
                    .as_ref()
                    .is_some_and(|grid| grid.read(cx).staged_change_count() > 0)
            {
                changed += 1;
            }
            ids.insert(tab.id);
        }
        if changed == 0 {
            self.close_documents(&ids, window, cx);
            return;
        }
        let message = if others {
            format!("Close other tabs and discard changes in {changed} of them?")
        } else {
            format!("Discard changes in “{}”?", self.tabs[index].title)
        };
        self.capture_previous_focus(window, cx);
        self.context_menu = None;
        self.pending_close = Some(CloseDocuments {
            ids,
            message,
            discard_selected: false,
        });
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn finish_close(&mut self, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.pending_close.take() else {
            return;
        };
        let focus = self.previous_focus.take();
        if discard {
            self.close_documents(&request.ids, window, cx);
        }
        self.ensure_valid_workspace_focus(focus, window, cx);
        cx.notify();
    }

    pub(super) fn close_prompt_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.pending_close.as_mut() else {
            return;
        };
        let discard = request.discard_selected;
        match key {
            "escape" => self.finish_close(false, window, cx),
            "space" | "enter" => self.finish_close(discard, window, cx),
            "tab" | "left" | "right" => {
                request.discard_selected = !discard;
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn close_prompt(
        &self,
        request: &CloseDocuments,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = &self.theme;
        let mut actions = h_flex().gap_2().justify_end();
        for (id, title, discard) in [
            ("keep", "Keep editing", false),
            ("discard", "Discard and close", true),
        ] {
            let selected = request.discard_selected == discard;
            actions = actions.child(
                Button::new(id)
                    .tab_stop(false)
                    .label(title)
                    .outline()
                    .when(selected && discard, |b| b.danger())
                    .when(selected && !discard, |b| b.primary())
                    .on_click(
                        cx.listener(move |ws, _, window, cx| ws.finish_close(discard, window, cx)),
                    ),
            );
        }
        modal_backdrop(
            cx.listener(|ws, _, window, cx| ws.finish_close(false, window, cx)),
            modal_card(
                theme.bg_modal,
                theme.border,
                450.,
                v_flex()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(request.message.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text_secondary)
                            .child("Unsaved text and staged grid edits will be lost. Changes already applied to the database will stay."),
                    )
                    .child(actions),
            ),
        )
        .into_any_element()
    }

    fn document_busy(&self, tab: &QueryTab, cx: &App) -> bool {
        self.loading_tabs.contains(&tab.id)
            || self.paging_tabs.contains(&tab.id)
            || tab
                .grid
                .as_ref()
                .is_some_and(|grid| grid.read(cx).applying_changes())
    }

    fn close_documents(
        &mut self,
        ids: &HashSet<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A prompt can complete after a reorder or project change. Only close
        // the original IDs, and never pick a hidden draft ahead of a visible tab.
        if self.tabs.iter().all(|tab| ids.contains(&tab.id))
            || self
                .tabs
                .iter()
                .any(|tab| ids.contains(&tab.id) && self.document_busy(tab, cx))
        {
            return;
        }
        let selected = self.tabs.get(self.active_tab_idx).map(|t| t.id);
        let before = self
            .tabs
            .iter()
            .take(self.active_tab_idx)
            .filter(|t| !ids.contains(&t.id))
            .count();
        self.tabs.retain(|tab| !ids.contains(&tab.id));
        if let Some(index) = self.tabs.iter().position(|t| Some(t.id) == selected) {
            self.active_tab_idx = index;
        } else {
            let ix = next_visible_document(self.tabs.len(), before, |i| !self.tabs[i].minimized);
            self.restore_or_focus_console_tab(ix, window, cx);
        }
        self.schedule_console_save(window, cx);
        cx.notify();
    }

    pub(super) fn document_strip(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = &self.theme;
        h_flex()
            .id("document-strip")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.console_tab_scroll)
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                let delta = match ev.delta {
                    ScrollDelta::Pixels(p) => {
                        f32::from(if p.x.abs() > p.y.abs() { p.x } else { p.y })
                    }
                    ScrollDelta::Lines(l) => (if l.x.abs() > l.y.abs() { l.x } else { l.y }) * 32.,
                };
                let handle = &this.console_tab_scroll;
                let mut offset = handle.offset();
                offset.x =
                    (offset.x + px(delta)).clamp(-handle.max_offset().width.max(px(0.)), px(0.));
                handle.set_offset(offset);
                cx.notify();
                cx.stop_propagation();
            }))
            .children(
                self.tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| !t.minimized)
                    .map(|(index, tab)| {
                        let active = index == self.active_tab_idx;
                        let busy = self.loading_tabs.contains(&tab.id)
                            || self.paging_tabs.contains(&tab.id);
                        let icon = if busy {
                            IconName::LoaderCircle
                        } else if tab.table_context.is_some() {
                            IconName::Table2
                        } else {
                            IconName::SquareTerminal
                        };
                        let mut detail = tab.title.clone();
                        if let Some(profile) = self
                            .profiles
                            .iter()
                            .find(|p| Some(p.id) == tab.connection_id)
                        {
                            detail = format!(
                                "{} · {} · {}",
                                tab.title,
                                profile.name,
                                tab.engine.display_name()
                            );
                        }
                        if tab.dirty {
                            detail.push_str(" · Unsaved");
                        }
                        let color = if active {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        };
                        h_flex()
                            .id(("document", index))
                            .cursor_pointer()
                            .h(rems(2.15))
                            .px_1p5()
                            .gap_1p5()
                            .flex_none()
                            .border_r_1()
                            .border_color(theme.border)
                            .bg(if active {
                                theme.bg_surface
                            } else {
                                theme.bg_header
                            })
                            .when(!active, |tab| tab.hover(|s| s.bg(theme.bg_elevated)))
                            .relative()
                            .when(active, |tab| {
                                tab.child(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(2.))
                                        .bg(theme.accent),
                                )
                            })
                            .child(Icon::new(icon).size(rems(1.)).text_color(if active {
                                theme.accent
                            } else {
                                color
                            }))
                            .child(
                                div()
                                    .max_w(rems(13.))
                                    .truncate()
                                    .text_sm()
                                    .text_color(color)
                                    .child(tab.title.clone()),
                            )
                            .when(tab.dirty, |tab| {
                                tab.child(div().size(px(6.)).rounded_full().bg(theme.warning))
                            })
                            .tooltip(move |w, cx| {
                                ui_components::tooltip::Tooltip::new(detail.clone()).build(w, cx)
                            })
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.restore_or_focus_console_tab(index, window, cx)
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |ws, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    ws.context_menu = Some(WorkspaceContextMenu {
                                        position: ev.position,
                                        target: WorkspaceMenuTarget::QueryTab(index),
                                    });
                                    cx.notify();
                                }),
                            )
                            .on_mouse_down(
                                MouseButton::Middle,
                                cx.listener(move |ws, _, window, cx| {
                                    cx.stop_propagation();
                                    ws.request_close_documents(index, false, window, cx);
                                }),
                            )
                            .when(self.tabs.len() > 1, |item| {
                                item.child(
                                    div()
                                        .id(("close-document", index))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(rems(1.28))
                                        .rounded(r_xs(cx))
                                        .text_color(theme.text_muted)
                                        .hover(|s| {
                                            s.bg(theme.border).text_color(theme.text_primary)
                                        })
                                        .child(Icon::new(IconName::Close).size(rems(0.86)))
                                        .on_click(cx.listener(move |ws, _, window, cx| {
                                            cx.stop_propagation();
                                            ws.request_close_documents(index, false, window, cx);
                                        })),
                                )
                            })
                    }),
            )
    }
}

fn next_visible_document(len: usize, next: usize, visible: impl Fn(usize) -> bool) -> usize {
    (next..len)
        .chain((0..next).rev())
        .find(|i| visible(*i))
        .unwrap_or(next.min(len.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_a_tab_prefers_visible_neighbors() {
        assert_eq!(next_visible_document(4, 1, |i| i != 1), 2);
        assert_eq!(next_visible_document(3, 3, |i| i == 1), 1);
        assert_eq!(next_visible_document(2, 2, |_| false), 1);
    }
}
