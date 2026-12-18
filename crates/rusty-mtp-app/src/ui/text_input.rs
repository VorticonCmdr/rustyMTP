use rune::{Align, El, TextEdit, TextStyle, text_input};

use crate::theme::ThemeColors;

/// Compute the byte index separating the filename stem from its final `.ext` (like macOS Finder rename).
pub fn filename_stem_end(filename: &str) -> usize {
    match filename.rfind('.') {
        Some(idx) if idx > 0 => idx,
        _ => filename.len(),
    }
}

/// Build a single-line [`TextEdit`] initialized to `text`, with caret at the end or all selected.
pub fn edit_with_text(text: impl Into<String>, select_all: bool) -> TextEdit {
    let text = text.into();
    let len = text.len();
    let mut edit = TextEdit::new(text);
    if select_all {
        edit.set_selection(0, len);
    } else {
        edit.set_caret(len);
    }
    edit
}

/// Build a [`TextEdit`] pre-selecting the filename stem before the extension.
pub fn edit_with_filename_stem_selected(filename: impl Into<String>) -> TextEdit {
    let filename = filename.into();
    let end = filename_stem_end(&filename);
    let mut edit = TextEdit::new(filename);
    edit.set_selection(0, end);
    edit
}

/// Render a styled single-line Rune `text_input` bound to a [`TextEdit`] in `S`.
pub fn single_line_field<S: 'static>(
    key: &'static str,
    edit: &TextEdit,
    placeholder: &str,
    font_size: f32,
    theme: &ThemeColors,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
) -> El {
    let style = TextStyle::new(font_size, 400.0).lh((font_size * 1.35).round());
    text_input(edit, style)
        .key(key)
        .single_line()
        .align_y(Align::Center)
        .placeholder(placeholder, theme.text_muted)
        .color(theme.text_primary)
        .caret(theme.accent, theme.accent.alpha(0.28))
        .on_edit(on_edit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_stem_selection_skips_extension() {
        let edit = edit_with_filename_stem_selected("vacation_photo.jpg");
        assert_eq!(edit.text, "vacation_photo.jpg");
        assert_eq!(edit.selected(), "vacation_photo");
    }

    #[test]
    fn filename_stem_selection_handles_dotfiles_and_extensionless() {
        let dotfile = edit_with_filename_stem_selected(".gitignore");
        assert_eq!(dotfile.selected(), ".gitignore");

        let plain = edit_with_filename_stem_selected("README");
        assert_eq!(plain.selected(), "README");
    }

    #[test]
    fn edit_with_text_sets_caret_or_full_selection() {
        let selected = edit_with_text("/Users/test/Downloads", true);
        assert_eq!(selected.selected(), "/Users/test/Downloads");

        let end_caret = edit_with_text("abc", false);
        assert_eq!(end_caret.selected(), "");
        assert_eq!(end_caret.range(), (3, 3));
    }
}
