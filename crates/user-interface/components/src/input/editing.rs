//! Local editor operations. Offsets stay in UTF-8 until the input-handler boundary.
use super::{InputState, Rope, RopeExt};
use gpui::{Context, KeyDownEvent, Window};
use std::ops::Range;

#[derive(Clone, Copy, Debug)]
pub enum LineEdit {
    Duplicate,
    MoveUp,
    MoveDown,
    ToggleComment(&'static str),
}

struct Edit {
    range: Range<usize>,
    replacement: String,
    selection: Range<usize>,
}

fn line_edit(text: &Rope, selected: Range<usize>, command: LineEdit) -> Option<Edit> {
    let first = text.offset_to_point(selected.start).row;
    let last_point = text.offset_to_point(selected.end);
    let last = if last_point.column == 0 && last_point.row > first {
        last_point.row - 1
    } else {
        last_point.row
    };
    let start = text.line_start_offset(first);
    let end_of = |row| {
        let end = text.line_end_offset(row);
        end - usize::from(end > 0 && text.char_at(end - 1) == Some('\r'))
    };
    let end = end_of(last);
    let block = text.slice(start..end);
    let newline = if text.char_at(end) == Some('\r')
        || (end == text.len() && start >= 2 && text.char_at(start - 2) == Some('\r'))
    {
        "\r\n"
    } else {
        "\n"
    };
    let shifted = |to: usize| to + (selected.start - start)..to + (selected.end.min(end) - start);
    Some(match command {
        LineEdit::Duplicate => {
            if !selected.is_empty() {
                let replacement = text.slice(selected.clone()).to_string();
                Edit {
                    range: selected.end..selected.end,
                    selection: selected.end..selected.end + replacement.len(),
                    replacement,
                }
            } else {
                Edit {
                    range: end..end,
                    replacement: format!("{newline}{block}"),
                    selection: shifted(end + newline.len()),
                }
            }
        }
        LineEdit::MoveUp => {
            let prev = first.checked_sub(1)?;
            let top = text.line_start_offset(prev);
            let rest = text.slice(top..end_of(prev));
            let sep = text.slice(end_of(prev)..start);
            Edit {
                range: top..end,
                replacement: format!("{block}{sep}{rest}"),
                selection: shifted(top),
            }
        }
        LineEdit::MoveDown => {
            if last + 1 >= text.lines_len() {
                return None;
            }
            let bottom = end_of(last + 1);
            let next = text.line_start_offset(last + 1);
            let rest = text.slice(next..bottom);
            let sep = text.slice(end..next);
            Edit {
                range: start..bottom,
                replacement: format!("{rest}{sep}{block}"),
                selection: shifted(start + bottom - end),
            }
        }
        LineEdit::ToggleComment(prefix) => {
            let block = block.to_string();
            let remove = block
                .split('\n')
                .filter(|line| !line.trim().is_empty())
                .all(|line| line.trim_start().starts_with(prefix))
                && !block.trim().is_empty();
            let mut replacement = String::new();
            let mut caret = selected.start;
            for (i, line) in block.split('\n').enumerate() {
                if i != 0 {
                    replacement.push('\n');
                }
                if line.trim().is_empty() && first != last {
                    replacement.push_str(line);
                    continue;
                }
                let tail = line.trim_start_matches([' ', '\t']);
                let indent = line.len() - tail.len();
                replacement.push_str(&line[..indent]);
                if remove {
                    let stripped = tail.strip_prefix(prefix).unwrap_or(tail);
                    let rest = stripped.strip_prefix(' ').unwrap_or(stripped);
                    caret = caret
                        .saturating_sub(tail.len() - rest.len())
                        .max(start + indent);
                    replacement.push_str(rest);
                } else {
                    replacement.push_str(prefix);
                    replacement.push(' ');
                    caret += prefix.len() + 1;
                    replacement.push_str(tail);
                }
            }
            let selection = if selected.is_empty() {
                caret..caret
            } else {
                start..start + replacement.len()
            };
            Edit {
                range: start..end,
                selection,
                replacement,
            }
        }
    })
}

// Keep only pairs we inserted. Moving to an existing ')' in a saved query
// must not eat a keystroke or delete its matching '(' on backspace.
#[derive(Default)]
pub(super) struct Pairs(Vec<(usize, usize)>);

impl Pairs {
    pub(super) fn update(&mut self, range: &Range<usize>, inserted: usize) {
        self.0.retain_mut(|(left, right)| {
            if range.contains(left) || range.contains(right) {
                return false;
            }
            for pos in [left, right] {
                if *pos >= range.end {
                    *pos = *pos - range.len() + inserted;
                }
            }
            true
        });
    }

    fn remember(&mut self, left: usize, right: usize) {
        if self.0.len() >= 128 {
            self.0.remove(0);
        }
        self.0.push((left, right));
    }
}

impl InputState {
    fn apply_edit(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.range_to_utf16(&edit.range);
        self.history.break_group();
        self.replace_text_in_range_silent(Some(range), &edit.replacement, window, cx);
        self.history.break_group();
        self.move_to(edit.selection.end, None, cx);
        self.selection_reversed = false;
        self.selected_range = edit.selection.into();
    }

    pub fn edit_lines(&mut self, command: LineEdit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.disabled
            && self.mode.is_code_editor()
            && self.ime_marked_range.is_none()
            && let Some(edit) = line_edit(&self.text, self.selected_range.into(), command)
        {
            self.apply_edit(edit, window, cx);
        }
    }

    pub(super) fn pair_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &event.keystroke;
        if self.disabled
            || self.masked
            || !self.mode.is_code_editor()
            || self.ime_marked_range.is_some()
            || k.modifiers.platform
            || k.modifiers.control
            || k.modifiers.alt
        {
            return false;
        }
        let Some(typed) = k.key_char.as_deref() else {
            return false;
        };
        let range = self.selected_text_range_bytes();
        let start = range.start;
        let close = match typed {
            "(" => ")",
            "[" => "]",
            "{" => "}",
            "'" | "\"" | "`" if !range.is_empty() => typed,
            ")" | "]" | "}"
                if range.is_empty() && self.text.char_at(start) == typed.chars().next() =>
            {
                if let Some(ix) = self.pairs.0.iter().position(|(_, r)| *r == start) {
                    self.pairs.0.remove(ix);
                    self.move_to(start + 1, None, cx);
                    return true;
                }
                return false;
            }
            _ => return false,
        };
        if range.is_empty()
            && self
                .text
                .char_at(start)
                .is_some_and(|c| !c.is_whitespace() && !")]}.,;:".contains(c))
        {
            return false;
        }
        let replacement = format!("{typed}{}{close}", self.text.slice(range.clone()));
        let right = range.end + 1;
        self.apply_edit(
            Edit {
                range,
                replacement,
                selection: start + 1..right,
            },
            window,
            cx,
        );
        self.pairs.remember(start, right);
        true
    }

    pub(super) fn delete_pair(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let pos = self.cursor();
        if pos == 0
            || !self.selected_range.is_empty()
            || self.ime_marked_range.is_some()
            || !self.pairs.0.contains(&(pos - 1, pos))
        {
            return false;
        }
        self.apply_edit(
            Edit {
                range: pos - 1..pos + 1,
                replacement: String::new(),
                selection: pos - 1..pos - 1,
            },
            window,
            cx,
        );
        true
    }

    pub(super) fn insert_newline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mode.is_code_editor() {
            self.replace_text_in_range_silent(None, "\n", window, cx);
            return;
        }
        let range = self.selected_text_range_bytes();
        let row = self.text.offset_to_point(range.start).row;
        let prefix = self
            .text
            .slice(self.text.line_start_offset(row)..range.start);
        let indent: String = prefix
            .chars()
            .take_while(|ch| matches!(ch, ' ' | '\t'))
            .collect();
        let close = match prefix.chars().last() {
            Some('(') => Some(')'),
            Some('[') => Some(']'),
            Some('{') => Some('}'),
            _ => None,
        };
        let eol = if self.text.slice_line(row).chars().last() == Some('\r') {
            "\r\n"
        } else {
            "\n"
        };
        let mut value = format!("{eol}{indent}");
        if let Some(close) = close {
            value.push_str(&self.mode.tab_size().to_string());
            if self.text.char_at(range.end) == Some(close) {
                let caret = range.start + value.len();
                value.push_str(eol);
                value.push_str(&indent);
                self.apply_edit(
                    Edit {
                        range,
                        replacement: value,
                        selection: caret..caret,
                    },
                    window,
                    cx,
                );
                return;
            }
        }
        self.replace_text_in_range_silent(None, &value, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(original: &str, selected: Range<usize>, command: LineEdit) -> (String, Range<usize>) {
        let mut rope = Rope::from(original);
        let edit = line_edit(&rope, selected, command).unwrap();
        rope.replace(edit.range, &edit.replacement);
        assert!(rope.is_char_boundary(edit.selection.start));
        assert!(rope.is_char_boundary(edit.selection.end));
        (rope.to_string(), edit.selection)
    }

    #[test]
    fn duplicate_selected_bytes_or_line_with_original_ending() {
        assert_eq!(
            edit("a🦀z", 1..5, LineEdit::Duplicate),
            ("a🦀🦀z".into(), 5..9)
        );
        assert_eq!(
            edit("a\r\nπ", 5..5, LineEdit::Duplicate),
            ("a\r\nπ\r\nπ".into(), 9..9)
        );
        assert_eq!(
            edit("a\nb", 1..1, LineEdit::Duplicate),
            ("a\na\nb".into(), 3..3)
        );
    }

    #[test]
    fn move_only_selected_lines_and_preserve_crlf() {
        let (down, range) = edit("a\r\nβ\r\nc\r\nxyz", 3..10, LineEdit::MoveDown);
        assert_eq!(down, "a\r\nxyz\r\nβ\r\nc");
        assert_eq!(&down[range.clone()], "β\r\nc");
        assert_eq!(edit(&down, range, LineEdit::MoveUp).0, "a\r\nβ\r\nc\r\nxyz");
        assert!(line_edit(&Rope::from("a"), 0..0, LineEdit::MoveUp).is_none());
        assert!(line_edit(&Rope::from("a"), 1..1, LineEdit::MoveDown).is_none());
    }

    #[test]
    fn line_comments_preserve_indentation_blank_lines_and_selection_end() {
        let cmd = LineEdit::ToggleComment("--");
        let src = "  a\n\n β\nx";
        let (commented, range) = edit(src, 0..9, cmd);
        assert_eq!(commented, "  -- a\n\n -- β\nx");
        assert_eq!(edit(&commented, range, cmd).0, src);
        let line = "  // 中";
        assert_eq!(
            edit(line, line.len()..line.len(), LineEdit::ToggleComment("//")),
            ("  中".into(), 5..5)
        );
    }

    #[test]
    fn nested_pairs_follow_edits_and_expire_when_removed() {
        let mut pairs = Pairs::default();
        pairs.remember(0, 1);
        pairs.update(&(1..1), 2);
        pairs.remember(1, 2);
        pairs.update(&(2..2), 4);
        assert_eq!(pairs.0, [(0, 7), (1, 6)]);
        pairs.update(&(1..7), 0);
        assert_eq!(pairs.0, [(0, 1)]);
        pairs.update(&(1..2), 1);
        assert!(pairs.0.is_empty());
    }
}
