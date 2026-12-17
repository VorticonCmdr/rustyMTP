use gpui::{
    Context, FontWeight, IntoElement, ParentElement, Pixels, Point, Render, Styled, Window, div,
    px, rgb,
};

use crate::ui::pane::PaneSide;

/// One dragged file or folder descriptor.
#[derive(Debug, Clone)]
pub struct DragItem {
    pub id: String,
    pub handle: Option<u32>,
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
}

/// Payload carried during GPUI drag-and-drop between panes.
#[derive(Debug, Clone)]
pub struct DragPayload {
    pub source_side: PaneSide,
    pub items: Vec<DragItem>,
    pub position: Point<Pixels>,
}

impl DragPayload {
    pub fn with_position(mut self, position: Point<Pixels>) -> Self {
        self.position = position;
        self
    }
}

impl Render for DragPayload {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let label = if self.items.len() == 1 {
            format!("Copy '{}'", self.items[0].name)
        } else {
            format!("Copy {} items", self.items.len())
        };

        div()
            .pl(self.position.x + px(12.0))
            .pt(self.position.y + px(12.0))
            .child(
                div()
                    .px_2p5()
                    .py_1()
                    .rounded(px(6.0))
                    .bg(rgb(0x2563EB))
                    .text_color(rgb(0xFFFFFF))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .shadow_md()
                    .child(label),
            )
    }
}
