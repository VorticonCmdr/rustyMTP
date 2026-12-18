use std::collections::HashSet;
use std::path::PathBuf;

use rune::TextEdit;
use rusty_mtp::StorageInfo;

use crate::config::AppConfig;
use crate::fs_source::{FileEntry, SortKey, SortOrder, sort_and_filter_entries};

/// Which side of the explorer a pane represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PaneSide {
    Local,
    Device,
}

impl PaneSide {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Local => "Mac",
            Self::Device => "Device",
        }
    }

    pub const fn row_key_prefix(self) -> &'static str {
        match self {
            Self::Local => "lrow",
            Self::Device => "drow",
        }
    }

    pub fn row_key(self, id: &str) -> String {
        format!("{}-{id}", self.row_key_prefix())
    }
}

/// One breadcrumb segment on an MTP device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCrumb {
    pub name: String,
    pub handle: Option<u32>,
}

/// Active inline prompt inside a pane (create folder, rename, or delete confirmation).
#[derive(Debug, Clone, Default)]
pub enum InlinePrompt {
    #[default]
    None,
    NewFolder {
        input: TextEdit,
    },
    Rename {
        target_id: String,
        target_handle: Option<u32>,
        input: TextEdit,
    },
    ConfirmDelete {
        targets: Vec<(String, Option<u32>, String)>,
    },
}

/// Full navigation, selection, filter, and prompt state for one file pane.
pub struct FilePaneState {
    pub side: PaneSide,
    pub local_path: PathBuf,
    pub local_back: Vec<PathBuf>,
    pub local_forward: Vec<PathBuf>,

    pub storages: Vec<StorageInfo>,
    pub active_storage_id: Option<u32>,
    pub device_path: Vec<DeviceCrumb>,
    pub device_back: Vec<Vec<DeviceCrumb>>,
    pub device_forward: Vec<Vec<DeviceCrumb>>,

    pub raw_entries: Vec<FileEntry>,
    pub visible_entries: Vec<FileEntry>,

    pub selected_ids: HashSet<String>,
    pub cursor_index: Option<usize>,
    pub anchor_index: Option<usize>,

    pub sort_key: SortKey,
    pub sort_order: SortOrder,

    pub filter_active: bool,
    pub filter_input: TextEdit,

    pub path_edit_active: bool,
    pub path_edit_input: TextEdit,

    pub inline_prompt: InlinePrompt,
    pub error: Option<String>,
    pub loading: bool,
    pub loading_progress: Option<(usize, usize)>,
}

impl FilePaneState {
    pub fn new_local(start_dir: PathBuf) -> Self {
        Self {
            side: PaneSide::Local,
            local_path: start_dir,
            local_back: Vec::new(),
            local_forward: Vec::new(),
            storages: Vec::new(),
            active_storage_id: None,
            device_path: Vec::new(),
            device_back: Vec::new(),
            device_forward: Vec::new(),
            raw_entries: Vec::new(),
            visible_entries: Vec::new(),
            selected_ids: HashSet::new(),
            cursor_index: None,
            anchor_index: None,
            sort_key: SortKey::Name,
            sort_order: SortOrder::Asc,
            filter_active: false,
            filter_input: TextEdit::default(),
            path_edit_active: false,
            path_edit_input: TextEdit::default(),
            inline_prompt: InlinePrompt::None,
            error: None,
            loading: false,
            loading_progress: None,
        }
    }

    pub fn new_device() -> Self {
        let mut s = Self::new_local(PathBuf::new());
        s.side = PaneSide::Device;
        s
    }

    /// Recompute `visible_entries` after raw entries, filter, sort, or display config changes.
    pub fn recompute_visible(&mut self, config: &AppConfig) {
        self.visible_entries = sort_and_filter_entries(
            &self.raw_entries,
            &self.filter_input.text,
            config.show_hidden,
            config.folders_first,
            self.sort_key,
            self.sort_order,
        );

        let valid_ids: HashSet<&str> = self.visible_entries.iter().map(|e| e.id.as_str()).collect();
        self.selected_ids.retain(|id| valid_ids.contains(id.as_str()));

        if self.visible_entries.is_empty() {
            self.cursor_index = None;
            self.anchor_index = None;
        } else if let Some(idx) = self.cursor_index {
            if idx >= self.visible_entries.len() {
                self.cursor_index = Some(self.visible_entries.len() - 1);
            }
        }
    }

    /// Display path string for the status bar and path editor.
    pub fn path_string(&self) -> String {
        match self.side {
            PaneSide::Local => self.local_path.to_string_lossy().into_owned(),
            PaneSide::Device => {
                let storage_name = self
                    .active_storage()
                    .map(|s| s.description.as_str())
                    .unwrap_or("Device");
                if self.device_path.is_empty() {
                    format!("{storage_name}:/")
                } else {
                    let joined: Vec<&str> = self.device_path.iter().map(|c| c.name.as_str()).collect();
                    format!("{storage_name}:/{}", joined.join("/"))
                }
            }
        }
    }

    pub fn active_storage(&self) -> Option<&StorageInfo> {
        let id = self.active_storage_id?;
        self.storages.iter().find(|s| s.storage_id == id)
    }

    pub fn current_device_parent(&self) -> Option<u32> {
        self.device_path.last().and_then(|c| c.handle)
    }

    pub fn can_go_back(&self) -> bool {
        match self.side {
            PaneSide::Local => !self.local_back.is_empty(),
            PaneSide::Device => !self.device_back.is_empty(),
        }
    }

    pub fn can_go_forward(&self) -> bool {
        match self.side {
            PaneSide::Local => !self.local_forward.is_empty(),
            PaneSide::Device => !self.device_forward.is_empty(),
        }
    }

    pub fn can_go_up(&self) -> bool {
        match self.side {
            PaneSide::Local => self.local_path.parent().is_some(),
            PaneSide::Device => !self.device_path.is_empty(),
        }
    }

    pub fn select_single(&mut self, index: usize) {
        let Some(entry) = self.visible_entries.get(index) else {
            return;
        };
        self.selected_ids.clear();
        self.selected_ids.insert(entry.id.clone());
        self.cursor_index = Some(index);
        self.anchor_index = Some(index);
    }

    pub fn select_by_id(&mut self, id: &str, shift: bool, cmd_or_ctrl: bool) {
        let Some(index) = self.visible_entries.iter().position(|e| e.id == id) else {
            return;
        };
        if shift {
            self.select_range(index);
        } else if cmd_or_ctrl {
            self.toggle_select(index);
        } else {
            self.select_single(index);
        }
    }

    pub fn toggle_select(&mut self, index: usize) {
        let Some(entry) = self.visible_entries.get(index) else {
            return;
        };
        if !self.selected_ids.remove(&entry.id) {
            self.selected_ids.insert(entry.id.clone());
        }
        self.cursor_index = Some(index);
        self.anchor_index = Some(index);
    }

    pub fn select_range(&mut self, index: usize) {
        if self.visible_entries.is_empty() {
            return;
        }
        let anchor = self.anchor_index.unwrap_or(index).min(self.visible_entries.len() - 1);
        let target = index.min(self.visible_entries.len() - 1);
        let (lo, hi) = if anchor <= target {
            (anchor, target)
        } else {
            (target, anchor)
        };
        self.selected_ids.clear();
        for item in &self.visible_entries[lo..=hi] {
            self.selected_ids.insert(item.id.clone());
        }
        self.cursor_index = Some(target);
    }

    pub fn select_all(&mut self) {
        self.selected_ids.clear();
        for item in &self.visible_entries {
            self.selected_ids.insert(item.id.clone());
        }
        if !self.visible_entries.is_empty() && self.cursor_index.is_none() {
            self.cursor_index = Some(0);
            self.anchor_index = Some(0);
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected_ids.clear();
    }

    /// Move selection cursor by `delta` and return the newly selected element's Rune row key.
    pub fn move_cursor(&mut self, delta: isize, extend: bool) -> Option<String> {
        if self.visible_entries.is_empty() {
            return None;
        }
        let len = self.visible_entries.len() as isize;
        let current = self.cursor_index.map(|i| i as isize).unwrap_or(-1);
        let next = if current < 0 {
            if delta >= 0 { 0 } else { len - 1 }
        } else {
            (current + delta).clamp(0, len - 1)
        } as usize;

        if extend {
            self.select_range(next);
        } else {
            self.select_single(next);
        }
        self.visible_entries
            .get(next)
            .map(|entry| self.side.row_key(&entry.id))
    }

    pub fn selected_entries(&self) -> Vec<&FileEntry> {
        self.visible_entries
            .iter()
            .filter(|e| self.selected_ids.contains(&e.id))
            .collect()
    }

    pub fn selection_stats(&self) -> (usize, u64) {
        let mut count = 0usize;
        let mut bytes = 0u64;
        for entry in &self.visible_entries {
            if self.selected_ids.contains(&entry.id) {
                count += 1;
                if !entry.is_folder {
                    bytes = bytes.saturating_add(entry.size);
                }
            }
        }
        (count, bytes)
    }

    pub fn has_active_text_input(&self) -> bool {
        self.filter_active
            || self.path_edit_active
            || matches!(
                self.inline_prompt,
                InlinePrompt::NewFolder { .. } | InlinePrompt::Rename { .. }
            )
    }
}
