use gpui::{IntoElement, ParentElement, Styled, div, px, rgb};

use crate::fs_source::FileKind;
use crate::theme::ThemeColors;

/// Render a crisp, scalable geometric file or folder icon badge using pure GPUI primitives.
pub fn render_file_icon(kind: FileKind, size_px: f32, theme: &ThemeColors) -> impl IntoElement {
    let size = size_px.max(10.0);
    let color = theme.icon_color(kind);

    if kind == FileKind::Folder {
        let tab_w = (size * 0.44).round();
        let tab_h = (size * 0.22).max(2.0).round();
        let body_h = (size * 0.68).max(6.0).round();
        let radius = (size * 0.14).max(1.5);

        return div()
            .w(px(size))
            .h(px(size))
            .flex()
            .flex_col()
            .justify_center()
            .flex_shrink_0()
            .child(
                div()
                    .w(px(tab_w))
                    .h(px(tab_h))
                    .ml(px(1.0))
                    .rounded_tl(px(radius))
                    .rounded_tr(px(radius))
                    .bg(color),
            )
            .child(
                div()
                    .w(px(size))
                    .h(px(body_h))
                    .rounded(px(radius))
                    .bg(color),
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
