//! Selection for rendered labels. Text inputs own their own selection and do
//! not register here. Each window retains only its current and next frame.
use crate::{
    App, Bounds, ClipboardItem, HitboxBehavior, MouseButton, Pixels, PlatformInput, Point,
    TextAlign, TextLayout, Window, WrappedLine, fill, point, rgba, size,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct SelectionState {
    enabled: bool,
    selection: Option<Selection>,
}

struct Selection {
    layout: TextLayout,
    text: String,
    down: Point<Pixels>,
    anchor: usize,
    head: usize,
    pressed: bool,
    dragged: bool,
    exclusive: bool,
}

impl Selection {
    fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn index(&self, position: Point<Pixels>) -> usize {
        let offset = self.layout.label_index(position).min(self.text.len());
        if offset == self.text.len() || self.text.is_ascii() {
            return offset;
        }
        self.text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| *i <= offset)
            .last()
            .unwrap_or(0)
    }

    fn extend(&mut self, position: Point<Pixels>) {
        if self.dragged || (position - self.down).magnitude() > 3.0 {
            self.head = self.index(position);
            self.dragged = true;
        }
    }

    fn select_word(&mut self) {
        if let Some((start, word)) = self
            .text
            .split_word_bound_indices()
            .find(|(start, word)| start + word.len() > self.head)
        {
            self.anchor = start;
            self.head = start + word.len();
        }
    }
}

impl Window {
    /// Enable dragging to select labels and holding Alt to select control text
    /// without activating controls. Does not intercept platform text input.
    pub fn enable_label_selection(&mut self) {
        self.label_selection.enabled = true;
    }

    pub(crate) fn register_label(&mut self, bounds: Bounds<Pixels>, layout: &TextLayout) {
        if self.label_selection.enabled && bounds.intersects(&self.content_mask().bounds) {
            let hit = self.insert_hitbox(bounds, HitboxBehavior::Normal);
            self.next_frame.labels.push((hit.id, layout.clone()));
        }
    }

    pub(crate) fn dragging_label(&self) -> bool {
        self.label_selection
            .selection
            .as_ref()
            .is_some_and(|s| s.pressed && s.dragged)
    }

    pub(crate) fn label_range(&self, layout: &TextLayout) -> Option<Range<usize>> {
        let s = self.label_selection.selection.as_ref()?;
        (s.head != s.anchor
            && layout.bounds() == s.layout.bounds()
            && layout.label_matches(&s.text))
        .then(|| s.range())
    }

    /// Return the selected text only while its source is still rendered.
    pub fn selected_label_text(&self) -> Option<&str> {
        let selection = self.label_selection.selection.as_ref()?;
        self.rendered_frame.labels.iter().find_map(|(_, layout)| {
            self.label_range(layout)
                .and_then(|range| selection.text.get(range))
        })
    }

    /// Cycle through visible labels in paint order without moving keyboard focus.
    pub fn select_next_label(&mut self, reverse: bool) -> bool {
        let labels = &self.rendered_frame.labels;
        let n = labels.len();
        let current = labels
            .iter()
            .position(|(_, layout)| self.label_range(layout).is_some());
        for step in 0..n {
            let i = if reverse {
                (current.unwrap_or(n) + n - step - 1) % n
            } else {
                (current.map_or(0, |i| i + 1) + step) % n
            };
            let (id, layout) = &labels[i];
            let center = layout.bounds().center();
            let hits = self.rendered_frame.hit_test(center);
            if !hits.ids[..hits.hover_hitbox_count].contains(id) {
                continue;
            }
            let text = layout.text();
            if text.trim().is_empty() {
                continue;
            }
            self.label_selection.selection = Some(Selection {
                layout: layout.clone(),
                down: center,
                head: text.len(),
                text,
                anchor: 0,
                pressed: false,
                dragged: false,
                exclusive: false,
            });
            self.refresh();
            return true;
        }
        false
    }

    fn clear_label(&mut self) {
        if self
            .label_selection
            .selection
            .take()
            .is_some_and(|s| s.anchor != s.head)
        {
            self.refresh();
        }
    }

    pub(super) fn handle_label_input(&mut self, event: &PlatformInput, cx: &mut App) -> bool {
        if !self.label_selection.enabled {
            return false;
        }
        if let PlatformInput::MouseDown(e) = event {
            self.clear_label();
            if e.button != MouseButton::Left || e.modifiers.secondary() || cx.has_active_drag() {
                return false;
            }
            let hits = self.rendered_frame.hit_test(e.position);
            let Some((_, layout)) = self
                .rendered_frame
                .labels
                .iter()
                .rev()
                .find(|(id, _)| hits.ids[..hits.hover_hitbox_count].contains(id))
            else {
                return false;
            };
            let mut s = Selection {
                layout: layout.clone(),
                text: layout.text(),
                down: e.position,
                pressed: true,
                dragged: false,
                exclusive: e.modifiers.alt,
                anchor: 0,
                head: 0,
            };
            s.anchor = s.index(s.down);
            s.head = s.anchor;
            if s.exclusive && e.click_count == 2 {
                s.select_word();
            }
            self.label_selection.selection = Some(s);
            return e.modifiers.alt;
        }
        let Some(s) = self.label_selection.selection.as_mut() else {
            return false;
        };
        match event {
            PlatformInput::MouseMove(e) if s.pressed => {
                if e.pressed_button != Some(MouseButton::Left) || cx.has_active_drag() {
                    self.clear_label();
                    return false;
                }
                let exclusive = s.exclusive;
                s.extend(e.position);
                if s.dragged {
                    self.refresh();
                }
                return exclusive;
            }
            PlatformInput::MouseUp(e) if s.pressed && e.button == MouseButton::Left => {
                s.extend(e.position);
                if s.exclusive {
                    s.pressed = false;
                    if !s.dragged && s.anchor == s.head {
                        s.anchor = 0;
                        s.head = s.text.len();
                    }
                    self.refresh();
                    return true;
                }
            }
            PlatformInput::KeyDown(e) => {
                let k = &e.keystroke;
                if self.selected_label_text().is_none() {
                    self.clear_label();
                    return false;
                }
                let s = self.label_selection.selection.as_mut().unwrap();
                match k.key.as_str() {
                    "c" if k.modifiers == crate::Modifiers::secondary_key() => {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            s.text[s.range()].to_owned(),
                        ));
                    }
                    "a" if k.modifiers == crate::Modifiers::secondary_key() => {
                        s.anchor = 0;
                        s.head = s.text.len();
                    }
                    "left" if k.modifiers.shift && k.modifiers.number_of_modifiers() == 1 => {
                        s.head = s.text[..s.head]
                            .grapheme_indices(true)
                            .next_back()
                            .map_or(0, |(i, _)| i);
                    }
                    "right" if k.modifiers.shift && k.modifiers.number_of_modifiers() == 1 => {
                        s.head += s.text[s.head..].graphemes(true).next().map_or(0, str::len);
                    }
                    "tab"
                        if k.modifiers == crate::Modifiers::none()
                            || k.modifiers == crate::Modifiers::shift() =>
                    {
                        self.select_next_label(k.modifiers.shift);
                    }
                    "escape" => self.clear_label(),
                    _ => {
                        self.clear_label();
                        return false;
                    }
                }
                self.refresh();
                return true;
            }
            _ => {}
        }
        false
    }

    // Grid gestures and draggable tabs take priority over passive selection.
    // Let mouse-up finish so pressed and hover state are always released.
    pub(super) fn finish_label_event(&mut self, event: &PlatformInput, cx: &App) {
        let Some(s) = self.label_selection.selection.as_mut() else {
            return;
        };
        if cx.has_active_drag()
            || matches!(event, PlatformInput::MouseDown(_)) && !cx.propagate_event
        {
            self.clear_label();
        } else if let PlatformInput::MouseUp(e) = event
            && e.button == MouseButton::Left
            && s.pressed
        {
            s.pressed = false;
            if !s.dragged || s.head == s.anchor {
                self.clear_label();
            } else {
                self.refresh();
            }
        }
    }
}

impl WrappedLine {
    // Use the same wrap boundaries and line alignment as glyph painting.
    pub(crate) fn selection_row(
        &self,
        row: usize,
        width: Pixels,
        align: TextAlign,
    ) -> (usize, usize, Pixels) {
        let boundary = |ix| {
            self.wrap_boundaries()
                .get(ix)
                .map(|b: &crate::WrapBoundary| self.runs()[b.run_ix].glyphs[b.glyph_ix].index)
        };
        let start = row.checked_sub(1).and_then(boundary).unwrap_or(0);
        let end = boundary(row).unwrap_or(self.len());
        let slack = width
            - (self.unwrapped_layout.x_for_index(end) - self.unwrapped_layout.x_for_index(start));
        (
            start,
            end,
            match align {
                TextAlign::Left => Pixels::ZERO,
                TextAlign::Center => slack / 2.,
                TextAlign::Right => slack,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_selection(
        &self,
        bounds: Bounds<Pixels>,
        origin: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        offset: usize,
        range: &Range<usize>,
        window: &mut Window,
    ) {
        for row in 0..=self.wrap_boundaries().len() {
            let (start, end, shift) = self.selection_row(row, bounds.size.width, align);
            let from = range.start.saturating_sub(offset).max(start);
            let to = range.end.saturating_sub(offset).min(end);
            if from >= to {
                continue;
            }
            let x = |ix| self.unwrapped_layout.x_for_index(ix);
            let pos = origin + point(shift + x(from) - x(start), height * row as f32);
            window.paint_quad(fill(
                Bounds::new(pos, size(x(to) - x(from), height)),
                rgba(0x4795ff66),
            ));
        }
    }
}
