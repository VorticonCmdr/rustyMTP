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

/// Payload carried during in-app Rune drag-and-drop between panes.
#[derive(Debug, Clone)]
pub struct PaneDragData {
    pub source_side: PaneSide,
    pub items: Vec<DragItem>,
}
