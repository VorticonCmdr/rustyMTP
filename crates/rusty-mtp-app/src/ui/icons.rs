use gpui::{IntoElement, ParentElement, Styled, div, px, rgb, svg};

use crate::fs_source::FileKind;
use crate::theme::ThemeColors;

const FOLDER_ICON_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><path fill="#000000" d="M10 4H4c-1.1 0-2 .9-2 2v12c0 1.1.9 2 2 2h16c1.1 0 2-.9 2-2V8c0-1.1-.9-2-2-2h-8l-2-2z"/></svg>"##;

/// Render a crisp, scalable vector folder icon or geometric file badge using GPUI.
pub fn render_file_icon(kind: FileKind, size_px: f32, theme: &ThemeColors) -> impl IntoElement {
    let size = size_px.max(10.0);
    let color = theme.icon_color(kind);

    if kind == FileKind::Folder {
        return div()
            .w(px(size))
            .h(px(size))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(
                svg()
                    .data(FOLDER_ICON_SVG)
                    .w(px(size))
                    .h(px(size))
                    .text_color(color),
            );
    }

    let badge_h = (size * 0.88).round();
    let font_px = (size * 0.44).clamp(7.0, 26.0);
    let radius = (size * 0.18).max(2.0);
    let text_color = rgb(0x101216);

    div()
        .w(px(size))
        .h(px(size))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            div()
                .w(px(size))
                .h(px(badge_h))
                .rounded(px(radius))
                .bg(color)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(font_px))
                        .font_weight(gpui::FontWeight::BOLD)
                        .line_height(px(font_px))
                        .text_color(text_color)
                        .child(kind.badge_text()),
                ),
        )
}
