//! An interactive view of the same snapshot and selection as the relationship list.
use super::{Diagram, layout::*};
use crate::dialog_states::modal_backdrop;
use crate::workspace::*;
use gpui::{MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent, canvas, point};
use std::cell::Cell;
use ui_components::input::Input;

const MARGIN: f32 = 20.;
const TOOLBAR: f32 = 42.;
const STATUS: f32 = 32.;

fn viewport(window: &Window) -> Pt {
    let size = window.viewport_size();
    Pt {
        x: (f32::from(size.width) - 2. * MARGIN).max(1.),
        y: (f32::from(size.height) - 2. * MARGIN - TOOLBAR - STATUS).max(1.),
    }
}

fn position(p: gpui::Point<gpui::Pixels>) -> Pt {
    Pt {
        x: p.x.into(),
        y: p.y.into(),
    }
}

pub(in crate::workspace) struct Chart {
    pub model: Diagram,
    pub start: usize,
    pub list: bool,
    index: Index,
    map: Layout,
    camera: Option<Camera>,
    search: Entity<InputState>,
    matches: Vec<usize>,
    _search_events: Subscription,
    board_origin: Rc<Cell<Pt>>,
    drag: Option<(Option<usize>, Pt)>,
}

impl Chart {
    pub fn new(
        model: Diagram,
        context: Option<&(Uuid, Option<String>, String)>,
        window: &mut Window,
        cx: &mut Context<KoshWorkspace>,
    ) -> Self {
        let index = Index::new(&model);
        let start = index.start(&model, context);
        let map = Layout::new(&model, &index, start);
        let matches = index.tables.clone();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a table   /"));
        let events = cx.subscribe_in(
            &search,
            window,
            |this, input, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::Change => {
                        let Some((chart, selected)) = this.active_chart() else {
                            return;
                        };
                        let query = input.read(cx).value();
                        chart.matches = chart.index.matches(&query);
                        if !query.trim().is_empty()
                            && let Some(&row) = chart.matches.first()
                        {
                            *selected = row;
                            chart.reveal(row, viewport(window));
                        }
                    }
                    InputEvent::PressEnter { .. } => this.focus_handle.focus(window),
                    _ => return,
                }
                cx.notify();
            },
        );
        Self {
            model,
            start,
            list: false,
            index,
            map,
            camera: None,
            search,
            matches,
            _search_events: events,
            board_origin: Rc::default(),
            drag: None,
        }
    }

    pub fn search_focused(&self, window: &Window, cx: &App) -> bool {
        !self.list && self.search.focus_handle(cx).is_focused(window)
    }

    fn local(&self, mouse: Pt) -> Pt {
        let origin = self.board_origin.get();
        mouse.offset(-origin.x, -origin.y)
    }

    fn camera(&self, size: Pt) -> Camera {
        self.camera.unwrap_or_else(|| {
            let fit = self.map.fit(size);
            // Start with readable type. Overview is available explicitly via Fit.
            if fit.scale < 0.75 {
                Camera {
                    center: self.map.cards[0].center(),
                    scale: 1.,
                }
            } else {
                fit
            }
        })
    }

    fn reveal(&mut self, row: usize, size: Pt) {
        let link = self.index.rows[row];
        let shown = self.map.cards.iter().find(|c| c.id == link.source);
        let edge_visible = link.target.is_none() || self.map.edges.iter().any(|e| e.row == row);
        if let Some(card) = shown
            && edge_visible
        {
            let mut camera = self.camera(size);
            let center = card.center();
            let screen = camera.project(center, size);
            let half_width = WIDTH * camera.scale * 0.5;
            let half_height = card.height() * camera.scale * 0.5;
            if camera.scale < 0.75
                || screen.x - half_width < 0.
                || screen.x + half_width > size.x
                || screen.y - half_height < 0.
                || screen.y + half_height > size.y
            {
                camera.center = center;
                camera.scale = camera.scale.max(1.);
                self.camera = Some(camera);
            }
        } else {
            self.map = Layout::new(&self.model, &self.index, row);
            self.camera = None;
        }
        self.drag = None;
    }

    pub fn key(
        &mut self,
        selected: &mut usize,
        key: &str,
        window: &mut Window,
        cx: &mut Context<KoshWorkspace>,
    ) -> bool {
        if self.index.rows.is_empty() {
            return false;
        }
        let size = viewport(window);
        let focus = self.search.focus_handle(cx);
        if focus.is_focused(window) && !matches!(key, "tab" | "backtab" | "up" | "down") {
            return true;
        }
        match key {
            "l" => {
                self.list = !self.list;
                if !self.list {
                    self.reveal(*selected, size);
                }
            }
            _ if self.list => return false,
            "/" => focus.focus(window),
            "0" => self.camera = Some(self.map.fit(size)),
            "=" | "+" | "-" => {
                let mut cam = self.camera(size);
                cam.zoom(
                    if key == "-" { 0.8 } else { 1.25 },
                    Pt {
                        x: size.x / 2.,
                        y: size.y / 2.,
                    },
                    size,
                );
                self.camera = Some(cam);
            }
            "left" | "right" => {
                *selected = self.index.next_key(*selected, key == "left");
                self.reveal(*selected, size);
            }
            "home" | "end" | "up" | "down" | "tab" | "backtab" | "pageup" | "pagedown" => {
                let len = self.matches.len();
                if len == 0 {
                    return true;
                }
                let table = self.index.tables[self.index.rows[*selected].source];
                let pos = self.matches.iter().position(|&row| row == table);
                let next = match key {
                    "home" => 0,
                    "end" => len - 1,
                    "up" | "backtab" | "pageup" => (pos.unwrap_or(0) + len - 1) % len,
                    _ => pos.map_or(0, |i| (i + 1) % len),
                };
                *selected = self.matches[next];
                self.reveal(*selected, size);
            }
            _ => return false,
        }
        true
    }

    fn wires(
        &self,
        theme: &ResolvedKoshTheme,
        selected: usize,
        camera: Camera,
        size: Pt,
    ) -> gpui::AnyElement {
        let mut lines = self
            .map
            .edges
            .iter()
            .map(|edge| {
                let path = self.map.route(edge).map(|p| camera.project(p, size));
                (edge.row == selected, path)
            })
            .collect::<Vec<_>>();
        lines.sort_by_key(|(active, _)| *active);
        let accent = theme.accent;
        let muted = theme.text_muted.opacity(0.75);
        let origin = self.board_origin.clone();
        canvas(
            move |bounds, _, _| origin.set(position(bounds.origin)),
            move |bounds, _, window, _| {
                let project = |p: Pt| point(bounds.origin.x + px(p.x), bounds.origin.y + px(p.y));
                for (active, [a, b, c, d]) in lines {
                    let mut path = gpui::PathBuilder::stroke(px(if active { 2. } else { 1.25 }));
                    path.move_to(project(a));
                    for p in [b, c, d] {
                        path.line_to(project(p));
                    }
                    let delta = (c.x - d.x).signum() * 6.;
                    path.move_to(project(d.offset(delta, -4.)));
                    path.line_to(project(d));
                    path.line_to(project(d.offset(delta, 4.)));
                    if let Ok(line) = path.build() {
                        window.paint_path(line, if active { accent } else { muted });
                    }
                }
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    fn card(
        &self,
        card: &Card,
        origin: Pt,
        selected: usize,
        scale: f32,
        theme: &ResolvedKoshTheme,
    ) -> gpui::AnyElement {
        let source = self.index.rows[selected].source == card.id;
        let target = self.index.rows[selected].target == Some(card.id);
        let relation = self.model.get(self.index.tables[card.id]).unwrap();
        let current = self.model.get(selected).unwrap().key;
        let table = relation.table;
        let mut node = v_flex()
            .absolute()
            .left(px(origin.x))
            .top(px(origin.y))
            .w(px(WIDTH * scale))
            .h(px(card.height() * scale))
            .rounded(px(6. * scale))
            .overflow_hidden()
            .bg(theme.bg_surface)
            .border_1()
            .border_color(if source || target {
                theme.accent
            } else {
                theme.border
            })
            .text_size(px(12. * scale))
            .line_height(px(16. * scale))
            .child(
                v_flex()
                    .flex_none()
                    .justify_center()
                    .px(px(9. * scale))
                    .h(px(HEADER * scale))
                    .bg(if source {
                        theme.selection_bg
                    } else {
                        theme.bg_header
                    })
                    .child(
                        div()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(table.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(10. * scale))
                            .text_color(theme.text_secondary)
                            .child(super::qualify(&relation.db.name, &relation.schema.name, "")),
                    ),
            );
        if scale >= 0.42 {
            for &i in &card.fields {
                let col = &table.columns[i];
                let fk = table.foreign_keys.iter().any(|k| k.column == col.name);
                let active = current.is_some_and(|k| {
                    (source && k.column == col.name) || (target && k.ref_column == col.name)
                });
                let key = match (col.is_primary_key, fk) {
                    (true, true) => "P/F",
                    (true, _) => "PK",
                    (_, true) => "FK",
                    _ => "",
                };
                node = node.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .px(px(8. * scale))
                        .h(px(LINE * scale))
                        .when(active, |row| row.bg(theme.accent.opacity(0.12)))
                        .child(
                            div()
                                .w(px(24. * scale))
                                .text_size(px(10. * scale))
                                .text_color(if col.is_primary_key {
                                    theme.warning
                                } else {
                                    theme.accent
                                })
                                .child(key),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(col.name.clone()))
                        .child(
                            div()
                                .ml(px(3. * scale))
                                .max_w(px(72. * scale))
                                .truncate()
                                .text_size(px(10. * scale))
                                .text_color(theme.text_secondary)
                                .child(col.data_type.clone()),
                        ),
                );
            }
            if card.hidden > 0 || table.columns.is_empty() {
                node = node.child(
                    div()
                        .px(px(9. * scale))
                        .h(px(LINE * scale))
                        .text_color(theme.text_muted)
                        .child(if card.hidden > 0 {
                            format!("+ {} columns", card.hidden)
                        } else {
                            "No cached columns".into()
                        }),
                );
            }
        }
        node.into_any_element()
    }

    fn begin_drag(&mut self, selected: &mut usize, mouse: Pt, size: Pt) -> bool {
        let camera = self.camera(size);
        let position = self.local(mouse);
        let hit = self.map.cards.iter().enumerate().rev().find(|(_, card)| {
            let origin = camera.project(card.origin, size);
            (origin.x..origin.x + WIDTH * camera.scale).contains(&position.x)
                && (origin.y..origin.y + card.height() * camera.scale).contains(&position.y)
        });
        if let Some((_, card)) = hit {
            let row = self.index.tables[card.id];
            if self.index.rows[*selected].source != card.id {
                *selected = row;
            }
            // Click a foreign-key column to inspect its target in the footer.
            let y = (position.y - camera.project(card.origin, size).y) / camera.scale;
            if y >= HEADER
                && let Some(&i) = card.fields.get(((y - HEADER) / LINE) as usize)
            {
                let table = self.model.get(row).unwrap().table;
                if let Some(n) = table
                    .foreign_keys
                    .iter()
                    .position(|k| k.column == table.columns[i].name)
                    && row + n < self.index.rows.len()
                {
                    *selected = row + n;
                }
            }
        }
        self.camera = Some(camera);
        self.drag = Some((hit.map(|(n, _)| n), mouse));
        hit.is_some()
    }

    fn board(
        &self,
        theme: &ResolvedKoshTheme,
        selected: usize,
        size: Pt,
        cx: &mut Context<KoshWorkspace>,
    ) -> gpui::AnyElement {
        let camera = self.camera(size);
        let mut board = div()
            .id("schema-board")
            .relative()
            .flex_none()
            .w(px(size.x))
            .h(px(size.y))
            .overflow_hidden()
            .bg(theme.bg_base)
            .cursor_grab()
            .child(self.wires(theme, selected, camera, size));
        for card in &self.map.cards {
            let origin = camera.project(card.origin, size);
            if origin.x + WIDTH * camera.scale < 0.
                || origin.y + card.height() * camera.scale < 0.
                || origin.x > size.x
                || origin.y > size.y
            {
                continue;
            }
            board = board.child(self.card(card, origin, selected, camera.scale, theme));
        }

        let release = |this: &mut KoshWorkspace,
                       _: &MouseUpEvent,
                       _: &mut Window,
                       _: &mut Context<KoshWorkspace>| {
            if let Some((chart, _)) = this.active_chart() {
                chart.drag = None;
            }
        };
        board
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, w, cx| {
                    this.focus_handle.focus(w);
                    if let Some((chart, selected)) = this.active_chart()
                        && chart.begin_drag(selected, position(ev.position), size)
                        && ev.click_count == 2
                    {
                        this.sheet_key("enter", w, cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if ev.dragging()
                    && let Some((chart, _)) = this.active_chart()
                    && let Some((slot, last)) = &mut chart.drag
                    && let Some(camera) = &mut chart.camera
                {
                    let p = position(ev.position);
                    let dx = (p.x - last.x) / camera.scale;
                    let dy = (p.y - last.y) / camera.scale;
                    if let Some(slot) = *slot {
                        let origin = &mut chart.map.cards[slot].origin;
                        *origin = origin.offset(dx, dy);
                    } else {
                        camera.center = camera.center.offset(-dx, -dy);
                    }
                    *last = p;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(release))
            .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                if let Some((chart, _)) = this.active_chart() {
                    let mut camera = chart.camera(size);
                    let delta = position(ev.delta.pixel_delta(px(24.)));
                    if ev.modifiers.control || ev.modifiers.platform {
                        let anchor = chart.local(position(ev.position));
                        camera.zoom((delta.y * 0.01).exp(), anchor, size);
                    } else {
                        camera.center = camera
                            .center
                            .offset(-delta.x / camera.scale, -delta.y / camera.scale);
                    }
                    chart.camera = Some(camera);
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    pub fn render(
        &self,
        theme: &ResolvedKoshTheme,
        selected: usize,
        window: &Window,
        cx: &mut Context<KoshWorkspace>,
    ) -> gpui::AnyElement {
        let size = viewport(window);
        let current = self.model.get(selected).unwrap();
        let button = |key: &'static str, icon: IconName, tip: &'static str| {
            Button::new(key)
                .ghost()
                .xsmall()
                .compact()
                .icon(icon)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.focus_handle.focus(w);
                    this.sheet_key(key, w, cx);
                }))
        };
        let total = self.index.tables.len();
        let n = self.matches.len();
        let status = if n == 0 {
            "No tables found".to_string()
        } else if n < total {
            format!("{n} matches")
        } else {
            format!(
                "{} of {}{} tables",
                self.map.cards.len(),
                total,
                if self.model.truncated { "+" } else { "" }
            )
        };
        let relation = match current.key {
            Some(fk) => format!(
                "{}.{}  →  {}.{}",
                current.table.name,
                fk.column,
                current.target_label(fk),
                fk.ref_column
            ),
            None => current.source_label(),
        };
        let header = h_flex()
            .flex_none()
            .items_center()
            .px_2()
            .gap_1()
            .h(px(TOOLBAR))
            .border_b_1()
            .border_color(theme.border)
            .when(size.x > 760., |h| {
                h.child(
                    div()
                        .pr_1()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("Schema diagram"),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(340.))
                    .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, w, cx| {
                        match ev.keystroke.key.as_str() {
                            "escape" => this.focus_handle.focus(w),
                            "up" | "down" => this.sheet_key(&ev.keystroke.key, w, cx),
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .child(Input::new(&self.search).small().cleanable(true)),
            )
            .child(button("up", IconName::ChevronLeft, "Previous table · ↑"))
            .child(button("down", IconName::ChevronRight, "Next table · ↓"))
            .when(size.x > 600., |h| {
                h.child(
                    div()
                        .flex_1()
                        .truncate()
                        .pl_1()
                        .text_color(theme.text_secondary)
                        .child(status),
                )
            })
            .child(button("-", IconName::Minus, "Zoom out · −"))
            .when(size.x > 450., |h| {
                h.child(format!("{:.0}%", self.camera(size).scale * 100.))
            })
            .child(button("=", IconName::Plus, "Zoom in · +"))
            .child(button("0", IconName::Maximize, "Fit map · 0"))
            .child(
                button("l", IconName::Layers, "Relationships list · L")
                    .when(size.x > 710., |b| b.label("List")),
            )
            .child(
                button("c", IconName::Copy, "Copy Graphviz DOT · C")
                    .when(size.x > 870., |b| b.label("Copy DOT")),
            )
            .child(button("escape", IconName::Close, "Close diagram · Esc"));
        let footer = h_flex()
            .items_center()
            .flex_none()
            .h(px(STATUS))
            .px_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .when(current.table.foreign_keys.len() > 1, |f| {
                f.child(button(
                    "left",
                    IconName::ChevronLeft,
                    "Previous foreign key · ←",
                ))
                .child(button(
                    "right",
                    IconName::ChevronRight,
                    "Next foreign key · →",
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.text_secondary)
                    .child(relation),
            )
            .when(self.map.clipped, |f| f.child("First 96 links"))
            .when(size.x > 920., |f| {
                f.child(
                    div()
                        .pr_2()
                        .text_color(theme.text_muted)
                        .child("Drag to move   ·   Ctrl + scroll to zoom"),
                )
            })
            .child(button("enter", IconName::Table2, "Open table DDL · Enter").label("DDL"))
            .when(self.index.rows[selected].target.is_some(), |f| {
                f.child(
                    button("r", IconName::Link2, "Open referenced table DDL · R")
                        .label("Target DDL"),
                )
            });
        modal_backdrop(
            cx.listener(|this, _, w, cx| this.close_all_modals(w, cx)),
            v_flex()
                .relative()
                .w(px(size.x + 2.))
                .h(px(size.y + TOOLBAR + STATUS + 2.))
                .bg(theme.bg_modal)
                .text_color(theme.text_primary)
                .text_size(px(12.))
                .border_1()
                .border_color(theme.border)
                .rounded(r_md(cx))
                .shadow_lg()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    canvas(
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
                )
                .child(header)
                .child(self.board(theme, selected, size, cx))
                .child(footer),
        )
        .into_any_element()
    }
}
