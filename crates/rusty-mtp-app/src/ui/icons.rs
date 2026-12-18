use rune::{El, Icon, TextStyle, icon, row, text};

use crate::fs_source::FileKind;
use crate::theme::{ThemeColors, hex_color};

static FOLDER_ICON: Icon = Icon {
    name: "rustymtp-folder",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z"/>"#,
};

/// Render a crisp, scalable vector folder icon or geometric file badge using Rune.
pub fn render_file_icon(kind: FileKind, size_px: f32, theme: &ThemeColors) -> El {
    let size = size_px.max(10.0);
    let color = theme.icon_color(kind);

    if kind == FileKind::Folder {
        return row()
            .size(size, size)
            .center()
            .child(icon(&FOLDER_ICON, size).color(color));
    }

    let badge_h = (size * 0.88).round();
    let font_px = (size * 0.44).clamp(7.0, 26.0);
    let radius = (size * 0.18).max(2.0);
    let text_color = hex_color("#101216");

    row()
        .size(size, size)
        .center()
        .child(
            row()
                .size(size, badge_h)
                .radius(radius)
                .fill(color)
                .center()
                .child(
                    text(kind.badge_text())
                        .font(TextStyle::new(font_px, 700.0).lh(font_px))
                        .color(text_color)
                        .a11y_hidden(),
                ),
        )
}
