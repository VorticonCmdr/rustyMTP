use std::ops::Range;

use gpui::{AnyElement, IntoElement, KeyDownEvent, ParentElement, Styled, div, px};

use crate::theme::ThemeColors;

/// Result of handling a `KeyDownEvent` inside [`TextInputState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextKeyAction {
    Edited,
    Submit,
    Cancel,
    Copy(String),
    Cut(String),
    Noop,
}

/// Lightweight single-line UTF-8 text input state with cursor, selection, and word navigation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextInputState {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
}

impl TextInputState {
    #[cfg(test)]
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let len = text.len();
        Self {
            text,
            cursor: len,
            anchor: len,
        }
    }

    pub fn with_selection(text: impl Into<String>, anchor: usize, cursor: usize) -> Self {
        let text = text.into();
        let len = text.len();
        Self {
            text,
            cursor: cursor.min(len),
            anchor: anchor.min(len),
        }
    }

    /// Select the filename stem before the extension (just like macOS Finder Rename).
    pub fn with_filename_stem_selected(filename: impl Into<String>) -> Self {
        let text = filename.into();
        let end = match text.rfind('.') {
            Some(idx) if idx > 0 => idx,
            _ => text.len(),
        };
        Self::with_selection(text, 0, end)
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        let len = self.text.len();
        self.cursor = len;
        self.anchor = len;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.anchor = 0;
    }

    pub fn selection_range(&self) -> Range<usize> {
        let a = self.anchor.min(self.text.len());
        let b = self.cursor.min(self.text.len());
        if a <= b { a..b } else { b..a }
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn selected_text(&self) -> Option<String> {
        let range = self.selection_range();
        if range.is_empty() {
            None
        } else {
            Some(self.text[range].to_owned())
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn insert_str(&mut self, s: &str) {
        let range = self.selection_range();
        let start = range.start;
        self.text.replace_range(range, s);
        let next = start + s.len();
        self.cursor = next;
        self.anchor = next;
    }

    pub fn backspace(&mut self) {
        if self.has_selection() {
            let range = self.selection_range();
            self.text.replace_range(range.clone(), "");
            self.cursor = range.start;
            self.anchor = range.start;
        } else if self.cursor > 0 {
            let prev = self.prev_char_boundary(self.cursor);
            self.text.replace_range(prev..self.cursor, "");
            self.cursor = prev;
            self.anchor = prev;
        }
    }

    pub fn delete_forward(&mut self) {
        if self.has_selection() {
            let range = self.selection_range();
            self.text.replace_range(range.clone(), "");
            self.cursor = range.start;
            self.anchor = range.start;
        } else if self.cursor < self.text.len() {
            let next = self.next_char_boundary(self.cursor);
            self.text.replace_range(self.cursor..next, "");
            self.anchor = self.cursor;
        }
    }

    pub fn backspace_word(&mut self) {
        if self.has_selection() {
            self.backspace();
            return;
        }
        if self.cursor > 0 {
            let start = self.prev_word_boundary(self.cursor);
            self.text.replace_range(start..self.cursor, "");
            self.cursor = start;
            self.anchor = start;
        }
    }

    pub fn backspace_to_start(&mut self) {
        if self.has_selection() {
            self.backspace();
            return;
        }
        if self.cursor > 0 {
            self.text.replace_range(0..self.cursor, "");
            self.cursor = 0;
            self.anchor = 0;
        }
    }

    pub fn move_left(&mut self, extend: bool) {
        let next = if !extend && self.has_selection() {
            self.selection_range().start
        } else {
            self.prev_char_boundary(self.cursor)
        };
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        let next = if !extend && self.has_selection() {
            self.selection_range().end
        } else {
            self.next_char_boundary(self.cursor)
        };
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let next = self.prev_word_boundary(self.cursor);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let next = self.next_word_boundary(self.cursor);
        self.cursor = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn move_home(&mut self, extend: bool) {
        self.cursor = 0;
        if !extend {
            self.anchor = 0;
        }
    }

    pub fn move_end(&mut self, extend: bool) {
        self.cursor = self.text.len();
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn cut_selection(&mut self) -> Option<String> {
        let selected = self.selected_text()?;
        let range = self.selection_range();
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
        self.anchor = range.start;
        Some(selected)
    }

    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        clipboard_paste: Option<&str>,
    ) -> TextKeyAction {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;

        match key {
            "escape" => TextKeyAction::Cancel,
            "enter" => TextKeyAction::Submit,
            "a" if cmd => {
                self.select_all();
                TextKeyAction::Edited
            }
            "c" if cmd => self
                .selected_text()
                .map(TextKeyAction::Copy)
                .unwrap_or(TextKeyAction::Noop),
            "x" if cmd => self
                .cut_selection()
                .map(TextKeyAction::Cut)
                .unwrap_or(TextKeyAction::Noop),
            "v" if cmd => {
                if let Some(pasted) = clipboard_paste {
                    let clean = pasted.replace(['\r', '\n'], "");
                    self.insert_str(&clean);
                    TextKeyAction::Edited
                } else {
                    TextKeyAction::Noop
                }
            }
            "backspace" if cmd => {
                self.backspace_to_start();
                TextKeyAction::Edited
            }
            "backspace" if mods.alt => {
                self.backspace_word();
                TextKeyAction::Edited
            }
            "backspace" => {
                self.backspace();
                TextKeyAction::Edited
            }
            "delete" => {
                self.delete_forward();
                TextKeyAction::Edited
            }
            "left" if cmd => {
                self.move_home(mods.shift);
                TextKeyAction::Edited
            }
            "right" if cmd => {
                self.move_end(mods.shift);
                TextKeyAction::Edited
            }
            "left" if mods.alt => {
                self.move_word_left(mods.shift);
                TextKeyAction::Edited
            }
            "right" if mods.alt => {
                self.move_word_right(mods.shift);
                TextKeyAction::Edited
            }
            "left" => {
                self.move_left(mods.shift);
                TextKeyAction::Edited
            }
            "right" => {
                self.move_right(mods.shift);
                TextKeyAction::Edited
            }
            "home" => {
                self.move_home(mods.shift);
                TextKeyAction::Edited
            }
            "end" => {
                self.move_end(mods.shift);
                TextKeyAction::Edited
            }
            _ if !cmd && !mods.function => {
                if let Some(ch) = event.keystroke.key_char.as_deref() {
                    if !ch.is_empty() && ch.chars().all(|c| !c.is_control()) {
                        self.insert_str(ch);
                        return TextKeyAction::Edited;
                    }
                } else if key.chars().count() == 1 && key.chars().all(|c| !c.is_control()) {
                    self.insert_str(key);
                    return TextKeyAction::Edited;
                }
                TextKeyAction::Noop
            }
            _ => TextKeyAction::Noop,
        }
    }

    fn prev_char_boundary(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let mut p = pos.min(self.text.len()) - 1;
        while p > 0 && !self.text.is_char_boundary(p) {
            p -= 1;
        }
        p
    }

    fn next_char_boundary(&self, pos: usize) -> usize {
        let len = self.text.len();
        if pos >= len {
            return len;
        }
        let mut p = pos + 1;
        while p < len && !self.text.is_char_boundary(p) {
            p += 1;
        }
        p
    }

    fn prev_word_boundary(&self, pos: usize) -> usize {
        let slice = &self.text[..pos.min(self.text.len())];
        let mut seen_word = false;
        let mut boundary = 0usize;
        for (idx, ch) in slice.char_indices().rev() {
            let is_sep = ch.is_whitespace() || matches!(ch, '/' | '\\' | '.' | '-' | '_');
            if is_sep {
                if seen_word {
                    boundary = idx + ch.len_utf8();
                    break;
                }
            } else {
                seen_word = true;
            }
        }
        boundary
    }

    fn next_word_boundary(&self, pos: usize) -> usize {
        let start = pos.min(self.text.len());
        let slice = &self.text[start..];
        let mut seen_word = false;
        for (offset, ch) in slice.char_indices() {
            let is_sep = ch.is_whitespace() || matches!(ch, '/' | '\\' | '.' | '-' | '_');
            if is_sep {
                if seen_word {
                    return start + offset;
                }
            } else {
                seen_word = true;
            }
        }
        self.text.len()
    }
}

/// Render a single-line editable text box with visual selection highlight and caret.
pub fn render_text_input(
    state: &TextInputState,
    placeholder: &str,
    theme: &ThemeColors,
) -> AnyElement {
    if state.text.is_empty() {
        return div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .items_center()
            .child(div().w(px(1.5)).h(px(13.0)).bg(theme.accent))
            .child(
                div()
                    .ml_0p5()
                    .text_color(theme.text_muted)
                    .child(placeholder.to_owned()),
            )
            .into_any_element();
    }

    let range = state.selection_range();
    let before = state.text[..range.start].to_owned();
    let selected = state.text[range.clone()].to_owned();
    let after = state.text[range.end..].to_owned();
    let caret_at_start = state.cursor == range.start;

    let mut row = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .flex()
        .items_center();

    if !before.is_empty() {
        row = row.child(div().text_color(theme.text_primary).child(before));
    }

    if range.is_empty() {
        row = row.child(div().w(px(1.5)).h(px(13.0)).bg(theme.accent));
    } else {
        if caret_at_start {
            row = row.child(div().w(px(1.5)).h(px(13.0)).bg(theme.accent));
        }
        row = row.child(
            div()
                .bg(theme.bg_row_selected)
                .text_color(theme.text_primary)
                .child(selected),
        );
        if !caret_at_start {
            row = row.child(div().w(px(1.5)).h(px(13.0)).bg(theme.accent));
        }
    }

    if !after.is_empty() {
        row = row.child(div().text_color(theme.text_primary).child(after));
    }

    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_cursor_word_delete_and_selection() {
        let mut s = TextInputState::new("hello café.jpg");
        assert_eq!(s.cursor, "hello café.jpg".len());

        s.move_word_left(false);
        assert_eq!(&s.text[s.cursor..], "jpg");

        s.move_left(false); // before '.'
        s.backspace_word();
        assert_eq!(s.text, "hello .jpg");

        s.select_all();
        assert_eq!(s.selected_text().as_deref(), Some("hello .jpg"));
        s.insert_str("sunset.png");
        assert_eq!(s.text, "sunset.png");
        assert!(!s.has_selection());
    }

    #[test]
    fn filename_stem_selection_handles_extensions_and_dotfiles() {
        let img = TextInputState::with_filename_stem_selected("vacation.2026.jpg");
        assert_eq!(img.selected_text().as_deref(), Some("vacation.2026"));

        let dotfile = TextInputState::with_filename_stem_selected(".gitignore");
        assert_eq!(dotfile.selected_text().as_deref(), Some(".gitignore"));
    }

    #[test]
    fn cut_and_delete_forward() {
        let mut s = TextInputState::with_selection("abcdef", 1, 4);
        assert_eq!(s.cut_selection().as_deref(), Some("bcd"));
        assert_eq!(s.text, "aef");
        assert_eq!(s.cursor, 1);

        s.delete_forward();
        assert_eq!(s.text, "af");
    }
}
