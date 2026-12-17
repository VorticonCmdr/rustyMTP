use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, AsyncApp, Context, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, SharedString, StatefulInteractiveElement,
    Styled, WeakEntity, Window, div, prelude::FluentBuilder, px, uniform_list,
};
use rusty_mtp::CancelToken;

use crate::cache::DirCache;
use crate::config::{
    AppConfig, ColumnWidths, ConflictPolicy, DensityPreset, PaneLayout, ThemeMode, ViewMode,
};
use crate::fs_source::local::{
    create_local_folder, default_start_dir, delete_local_entry, list_local_dir, local_breadcrumbs,
    rename_local_entry, reveal_in_file_manager,
};
use crate::fs_source::{FileEntry, SortKey, SortOrder, format_size};
use crate::theme::ThemeColors;
use crate::transfer::{TransferDirection, TransferJob, TransferRequest, TransferStatus};
use crate::ui::drag::{DragItem, DragPayload};
use crate::ui::icons::render_file_icon;
use crate::ui::pane::{DeviceCrumb, FilePaneState, InlinePrompt, PaneSide};
use crate::ui::toolbar::{render_appearance_popover, render_toolbar};
use crate::ui::transfer_drawer::render_transfer_drawer;
use crate::worker::{DiscoveredDevice, MtpWorkerHandle, WorkerCommand, WorkerEvent};

const GRID_COLUMNS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeCol {
    Size,
    Modified,
    Kind,
}

#[derive(Debug, Clone, Copy)]
pub struct ColumnDrag {
    pub col: ResizeCol,
    pub start_x: f32,
    pub start_width: f32,
}

/// Root pure-GPUI application state for `rustyMTP`.
pub struct RustyMtpApp {
    pub config: AppConfig,
    pub focus_handle: FocusHandle,
    pub active_pane: PaneSide,
    pub local_pane: FilePaneState,
    pub device_pane: FilePaneState,

    pub worker: MtpWorkerHandle,
    pub discovered_devices: Vec<DiscoveredDevice>,
    pub connected_device_label: Option<String>,
    pub is_mock_mode: bool,
    pub connection_busy: bool,
    pub connection_error: Option<String>,

    pub next_request_id: u64,
    pub pending_device_list_req: u64,
    pub dir_cache: DirCache,

    pub next_job_id: u64,
    pub transfers: Vec<TransferJob>,
    pub transfer_drawer_open: bool,

    pub appearance_open: bool,
    pub column_menu_pos: Option<Point<Pixels>>,
    pub dragging_split: bool,
    pub dragging_col: Option<ColumnDrag>,
    pub status_message: Option<String>,
}

impl RustyMtpApp {
    pub fn new(start_mock: bool, cx: &mut Context<Self>) -> Self {
        let config = AppConfig::load();
        let focus_handle = cx.focus_handle();

        let local_pane = FilePaneState::new_local(default_start_dir());
        let device_pane = FilePaneState::new_device();
        let worker = MtpWorkerHandle::spawn();

        if start_mock {
            worker.send(WorkerCommand::ConnectMock);
        } else {
            worker.send(WorkerCommand::ScanDevices { auto_connect: true });
        }

        // Poll background worker events without blocking the UI thread.
        cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                let keep_going = this.update(cx, |app, cx| {
                    app.drain_worker_events(cx);
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut app = Self {
            config,
            focus_handle,
            active_pane: PaneSide::Local,
            local_pane,
            device_pane,
            worker,
            discovered_devices: Vec::new(),
            connected_device_label: None,
            is_mock_mode: start_mock,
            connection_busy: false,
            connection_error: None,
            next_request_id: 1,
            pending_device_list_req: 0,
            dir_cache: DirCache::default(),
            next_job_id: 1,
            transfers: Vec::new(),
            transfer_drawer_open: false,
            appearance_open: false,
            column_menu_pos: None,
            dragging_split: false,
            dragging_col: None,
            status_message: Some(if start_mock {
                "Connecting to mock MTP device...".into()
            } else {
                "Scanning for USB MTP devices...".into()
            }),
        };

        app.load_local_dir(false);
        app
    }

    fn drain_worker_events(&mut self, cx: &mut Context<Self>) {
        let events = self.worker.try_recv_all();
        if events.is_empty() {
            return;
        }
        for ev in events {
            match ev {
                WorkerEvent::DevicesScanned { devices } => {
                    let count = devices.len();
                    self.discovered_devices = devices;
                    if self.connected_device_label.is_none() && self.connection_error.is_none() {
                        self.status_message = Some(if count == 0 {
                            "No USB MTP devices detected — plug in Android (File Transfer) or use Mock".into()
                        } else {
                            format!("Found {count} MTP device(s)")
                        });
                    }
                }
                WorkerEvent::Connecting { label } => {
                    self.connection_busy = false;
                    self.connection_error = None;
                    self.status_message = Some(format!("Connecting to {label}..."));
                }
                WorkerEvent::Connected {
                    is_mock,
                    device_label,
                    storages,
                } => {
                    self.is_mock_mode = is_mock;
                    self.connected_device_label = Some(device_label.clone());
                    self.connection_busy = false;
                    self.connection_error = None;
                    self.device_pane.error = None;
                    self.device_pane.device_path.clear();
                    self.device_pane.device_back.clear();
                    self.device_pane.device_forward.clear();
                    self.device_pane.selected_ids.clear();
                    self.device_pane.active_storage_id = storages.first().map(|s| s.storage_id);
                    self.device_pane.storages = storages;
                    self.dir_cache.clear();
                    self.status_message = Some(format!("Connected: {device_label}"));
                    self.request_device_dir(true);
                }
                WorkerEvent::Disconnected => {
                    self.connected_device_label = None;
                    self.is_mock_mode = false;
                    self.connection_busy = false;
                    self.device_pane.storages.clear();
                    self.device_pane.active_storage_id = None;
                    self.device_pane.device_path.clear();
                    self.device_pane.raw_entries.clear();
                    self.device_pane.visible_entries.clear();
                    self.device_pane.loading = false;
                    self.dir_cache.clear();
                    self.status_message = Some("Device disconnected".into());
                }
                WorkerEvent::StoragesUpdated { storages } => {
                    self.device_pane.storages = storages;
                    if self.device_pane.active_storage_id.is_none() {
                        self.device_pane.active_storage_id =
                            self.device_pane.storages.first().map(|s| s.storage_id);
                    }
                    if !self.device_pane.storages.is_empty() {
                        self.request_device_dir(true);
                    }
                }
                WorkerEvent::ConnectionError {
                    is_interface_busy,
                    message,
                } => {
                    self.connection_busy = is_interface_busy;
                    self.connection_error = Some(message.clone());
                    self.device_pane.loading = false;
                    self.device_pane.loading_progress = None;
                    self.status_message = Some(message);
                }
                WorkerEvent::DirBatch {
                    request_id,
                    storage_id,
                    parent,
                    entries,
                    loaded,
                    total,
                } => {
                    if request_id == self.pending_device_list_req
                        && self.device_pane.active_storage_id == Some(storage_id)
                        && self.device_pane.current_device_parent() == parent
                    {
                        if loaded <= entries.len() {
                            self.device_pane.raw_entries = entries;
                        } else {
                            self.device_pane.raw_entries.extend(entries);
                        }
                        self.device_pane.loading = true;
                        self.device_pane.loading_progress = Some((loaded, total));
                        self.device_pane.recompute_visible(&self.config);
                    }
                }
                WorkerEvent::DirListed {
                    request_id,
                    storage_id,
                    parent,
                    entries,
                } => {
                    self.dir_cache.insert(storage_id, parent, entries.clone());
                    if request_id == self.pending_device_list_req
                        && self.device_pane.active_storage_id == Some(storage_id)
                        && self.device_pane.current_device_parent() == parent
                    {
                        self.device_pane.loading = false;
                        self.device_pane.loading_progress = None;
                        self.device_pane.error = None;
                        self.device_pane.raw_entries = entries;
                        self.device_pane.recompute_visible(&self.config);
                    }
                }
                WorkerEvent::DevicePathResolved {
                    path,
                    entries,
                    missing_segment,
                } => {
                    self.device_pane.loading = false;
                    self.device_pane.loading_progress = None;
                    self.device_pane.error = None;
                    if self.device_pane.device_path != path {
                        let prev = std::mem::replace(&mut self.device_pane.device_path, path);
                        self.device_pane.device_back.push(prev);
                        self.device_pane.device_forward.clear();
                    }
                    if let Some(sid) = self.device_pane.active_storage_id {
                        let parent = self.device_pane.current_device_parent();
                        self.dir_cache.insert(sid, parent, entries.clone());
                    }
                    self.device_pane.raw_entries = entries;
                    self.device_pane.recompute_visible(&self.config);
                    if let Some(seg) = missing_segment {
                        self.status_message = Some(format!("Folder '{seg}' not found on device"));
                    }
                }
                WorkerEvent::DirError { message } => {
                    self.device_pane.loading = false;
                    self.device_pane.loading_progress = None;
                    self.device_pane.error = Some(message);
                }
                WorkerEvent::MutationComplete {
                    message,
                    storage_id,
                    parent,
                } => {
                    self.dir_cache.invalidate(storage_id, parent);
                    self.status_message = Some(message);
                    if self.device_pane.active_storage_id == Some(storage_id)
                        && self.device_pane.current_device_parent() == parent
                    {
                        self.request_device_dir(true);
                    }
                }
                WorkerEvent::MutationError { message } => {
                    self.device_pane.error = Some(message);
                }
                WorkerEvent::TransferStarted {
                    job_id,
                    total_bytes,
                } => {
                    if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id) {
                        job.total_bytes = total_bytes;
                        job.status = TransferStatus::InProgress {
                            bytes_transferred: 0,
                            total_bytes,
                            speed_bps: 0.0,
                        };
                    }
                }
                WorkerEvent::TransferProgress {
                    job_id,
                    bytes_transferred,
                    total_bytes,
                    speed_bps,
                } => {
                    if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id) {
                        job.status = TransferStatus::InProgress {
                            bytes_transferred,
                            total_bytes,
                            speed_bps,
                        };
                    }
                }
                WorkerEvent::TransferFinished {
                    job_id,
                    status,
                    refresh_local,
                    refresh_device,
                } => {
                    if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id) {
                        job.status = status.clone();
                    }
                    if refresh_local {
                        self.load_local_dir(false);
                    }
                    if refresh_device {
                        if let Some(sid) = self.device_pane.active_storage_id {
                            self.dir_cache
                                .invalidate(sid, self.device_pane.current_device_parent());
                        }
                        self.request_device_dir(true);
                    }
                    match &status {
                        TransferStatus::Completed { bytes } => {
                            self.status_message =
                                Some(format!("Transfer complete ({})", format_size(*bytes)));
                        }
                        TransferStatus::Failed { error } => {
                            self.status_message = Some(format!("Transfer failed: {error}"));
                        }
                        TransferStatus::Cancelled => {
                            self.status_message = Some("Transfer cancelled".into());
                        }
                        TransferStatus::Skipped { .. } => {
                            self.status_message = Some("Skipped existing item".into());
                        }
                        _ => {}
                    }
                }
            }
        }
        cx.notify();
    }

    fn save_config(&self) {
        self.config.save();
    }

    fn pane(&self, side: PaneSide) -> &FilePaneState {
        match side {
            PaneSide::Local => &self.local_pane,
            PaneSide::Device => &self.device_pane,
        }
    }

    fn pane_mut(&mut self, side: PaneSide) -> &mut FilePaneState {
        match side {
            PaneSide::Local => &mut self.local_pane,
            PaneSide::Device => &mut self.device_pane,
        }
    }

    fn load_local_dir(&mut self, clear_history_forward: bool) {
        if clear_history_forward {
            self.local_pane.local_forward.clear();
        }
        match list_local_dir(&self.local_pane.local_path) {
            Ok(entries) => {
                self.local_pane.error = None;
                self.local_pane.raw_entries = entries;
                self.local_pane.recompute_visible(&self.config);
            }
            Err(err) => {
                self.local_pane.error = Some(err);
                self.local_pane.raw_entries.clear();
                self.local_pane.visible_entries.clear();
            }
        }
    }

    fn request_device_dir(&mut self, force_refresh: bool) {
        let Some(storage_id) = self.device_pane.active_storage_id else {
            self.device_pane.raw_entries.clear();
            self.device_pane.visible_entries.clear();
            self.device_pane.loading = false;
            return;
        };
        let parent = self.device_pane.current_device_parent();
        if force_refresh {
            self.dir_cache.invalidate(storage_id, parent);
            self.device_pane.loading = true;
        } else if let Some(cached) = self.dir_cache.get(storage_id, parent) {
            self.device_pane.raw_entries = cached.to_vec();
            self.device_pane.recompute_visible(&self.config);
            self.device_pane.loading = false;
        } else {
            self.device_pane.loading = true;
        }

        let req_id = self.next_request_id;
        self.next_request_id += 1;
        self.pending_device_list_req = req_id;
        self.worker.send(WorkerCommand::ListDir {
            request_id: req_id,
            storage_id,
            parent,
            cancel: CancelToken::new(),
        });
    }

    pub fn refresh_pane(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        match side {
            PaneSide::Local => self.load_local_dir(false),
            PaneSide::Device => {
                if self.connected_device_label.is_some() {
                    self.request_device_dir(true);
                } else {
                    self.worker
                        .send(WorkerCommand::ScanDevices { auto_connect: true });
                }
            }
        }
        cx.notify();
    }

    pub fn refresh_both_panes(&mut self, cx: &mut Context<Self>) {
        self.load_local_dir(false);
        if self.connected_device_label.is_some() {
            self.request_device_dir(true);
        } else {
            self.worker
                .send(WorkerCommand::ScanDevices { auto_connect: true });
        }
        self.status_message = Some("Refreshed".into());
        cx.notify();
    }

    fn navigate_local(&mut self, target: PathBuf, push_back: bool, cx: &mut Context<Self>) {
        if target == self.local_pane.local_path {
            return;
        }
        if push_back {
            let current = self.local_pane.local_path.clone();
            self.local_pane.local_back.push(current);
            self.local_pane.local_forward.clear();
        }
        self.local_pane.local_path = target;
        self.local_pane.selected_ids.clear();
        self.local_pane.cursor_index = None;
        self.local_pane.anchor_index = None;
        self.load_local_dir(false);
        cx.notify();
    }

    fn navigate_device(
        &mut self,
        new_path: Vec<DeviceCrumb>,
        push_back: bool,
        cx: &mut Context<Self>,
    ) {
        if push_back {
            let current = self.device_pane.device_path.clone();
            self.device_pane.device_back.push(current);
            self.device_pane.device_forward.clear();
        }
        self.device_pane.device_path = new_path;
        self.device_pane.selected_ids.clear();
        self.device_pane.cursor_index = None;
        self.device_pane.anchor_index = None;
        self.request_device_dir(false);
        cx.notify();
    }

    fn select_storage(&mut self, storage_id: u32, cx: &mut Context<Self>) {
        if self.device_pane.active_storage_id == Some(storage_id) {
            return;
        }
        self.device_pane.active_storage_id = Some(storage_id);
        self.device_pane.device_path.clear();
        self.device_pane.device_back.clear();
        self.device_pane.device_forward.clear();
        self.device_pane.selected_ids.clear();
        self.request_device_dir(false);
        cx.notify();
    }

    fn go_back(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        match side {
            PaneSide::Local => {
                if let Some(prev) = self.local_pane.local_back.pop() {
                    let cur = self.local_pane.local_path.clone();
                    self.local_pane.local_forward.push(cur);
                    self.navigate_local(prev, false, cx);
                }
            }
            PaneSide::Device => {
                if let Some(prev) = self.device_pane.device_back.pop() {
                    let cur = self.device_pane.device_path.clone();
                    self.device_pane.device_forward.push(cur);
                    self.navigate_device(prev, false, cx);
                }
            }
        }
    }

    fn go_forward(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        match side {
            PaneSide::Local => {
                if let Some(next) = self.local_pane.local_forward.pop() {
                    let cur = self.local_pane.local_path.clone();
                    self.local_pane.local_back.push(cur);
                    self.navigate_local(next, false, cx);
                }
            }
            PaneSide::Device => {
                if let Some(next) = self.device_pane.device_forward.pop() {
                    let cur = self.device_pane.device_path.clone();
                    self.device_pane.device_back.push(cur);
                    self.navigate_device(next, false, cx);
                }
            }
        }
    }

    fn go_up(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        match side {
            PaneSide::Local => {
                if let Some(parent) = self.local_pane.local_path.parent().map(PathBuf::from) {
                    self.navigate_local(parent, true, cx);
                }
            }
            PaneSide::Device => {
                if !self.device_pane.device_path.is_empty() {
                    let mut next = self.device_pane.device_path.clone();
                    next.pop();
                    self.navigate_device(next, true, cx);
                }
            }
        }
    }

    fn open_entry(&mut self, side: PaneSide, entry: &FileEntry, cx: &mut Context<Self>) {
        match side {
            PaneSide::Local => {
                let path = PathBuf::from(&entry.id);
                if entry.is_folder {
                    self.navigate_local(path, true, cx);
                } else {
                    reveal_in_file_manager(&path);
                    self.status_message = Some(format!("Revealed '{}' in Finder", entry.name));
                    cx.notify();
                }
            }
            PaneSide::Device => {
                if entry.is_folder {
                    let mut next = self.device_pane.device_path.clone();
                    next.push(DeviceCrumb {
                        name: entry.name.clone(),
                        handle: entry.handle,
                    });
                    self.navigate_device(next, true, cx);
                } else {
                    let item = DragItem {
                        id: entry.id.clone(),
                        handle: entry.handle,
                        name: entry.name.clone(),
                        is_folder: entry.is_folder,
                        size: entry.size,
                    };
                    self.enqueue_transfers(PaneSide::Device, vec![item], cx);
                }
            }
        }
    }

    fn open_cursor_entry(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        let entry = {
            let pane = self.pane(side);
            pane.cursor_index
                .and_then(|idx| pane.visible_entries.get(idx))
                .cloned()
        };
        if let Some(entry) = entry {
            self.open_entry(side, &entry, cx);
        }
    }

    fn set_sort(&mut self, side: PaneSide, key: SortKey, cx: &mut Context<Self>) {
        let pane = self.pane_mut(side);
        if pane.sort_key == key {
            pane.sort_order = pane.sort_order.toggle();
        } else {
            pane.sort_key = key;
            pane.sort_order = SortOrder::Asc;
        }
        let cfg = self.config.clone();
        self.pane_mut(side).recompute_visible(&cfg);
        cx.notify();
    }

    // --- Transfers ---

    fn selected_drag_items(&self, side: PaneSide) -> Vec<DragItem> {
        self.pane(side)
            .selected_entries()
            .into_iter()
            .map(|e| DragItem {
                id: e.id.clone(),
                handle: e.handle,
                name: e.name.clone(),
                is_folder: e.is_folder,
                size: e.size,
            })
            .collect()
    }

    pub fn transfer_selected_from(&mut self, from_side: PaneSide, cx: &mut Context<Self>) {
        let items = self.selected_drag_items(from_side);
        if items.is_empty() {
            return;
        }
        self.enqueue_transfers(from_side, items, cx);
    }

    fn enqueue_transfers(
        &mut self,
        from_side: PaneSide,
        items: Vec<DragItem>,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let Some(storage_id) = self.device_pane.active_storage_id else {
            self.status_message = Some("Connect an MTP device first to transfer files".into());
            cx.notify();
            return;
        };

        let policy = self.config.conflict_policy;
        let device_parent = self.device_pane.current_device_parent();
        let device_dest_label = self.device_pane.path_string();
        let local_dest_dir = self.local_pane.local_path.clone();
        let local_dest_label = local_dest_dir.to_string_lossy().into_owned();

        let mut queued_count = 0usize;
        for item in items {
            let job_id = self.next_job_id;
            self.next_job_id += 1;
            let cancel = CancelToken::new();

            match from_side {
                PaneSide::Local => {
                    let local_path = PathBuf::from(&item.id);
                    let src_label = local_path
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "/".into());
                    let req = TransferRequest::Upload {
                        job_id,
                        local_path,
                        target_storage_id: storage_id,
                        target_parent: device_parent,
                        conflict_policy: policy,
                        cancel: cancel.clone(),
                    };
                    self.transfers.push(TransferJob {
                        id: job_id,
                        direction: TransferDirection::Upload,
                        name: item.name.clone(),
                        source_display: src_label,
                        dest_display: device_dest_label.clone(),
                        total_bytes: item.size,
                        status: TransferStatus::Queued,
                        cancel_token: cancel,
                        retry_template: Some(req.clone()),
                    });
                    self.worker.send(WorkerCommand::Transfer(req));
                    queued_count += 1;
                }
                PaneSide::Device => {
                    let Some(handle) = item.handle else {
                        continue;
                    };
                    let modified = self
                        .device_pane
                        .raw_entries
                        .iter()
                        .find(|e| e.id == item.id)
                        .and_then(|e| e.modified);
                    let req = TransferRequest::Download {
                        job_id,
                        handle,
                        name: item.name.clone(),
                        is_folder: item.is_folder,
                        size: item.size,
                        modified,
                        storage_id,
                        dest_dir: local_dest_dir.clone(),
                        conflict_policy: policy,
                        cancel: cancel.clone(),
                    };
                    self.transfers.push(TransferJob {
                        id: job_id,
                        direction: TransferDirection::Download,
                        name: item.name,
                        source_display: device_dest_label.clone(),
                        dest_display: local_dest_label.clone(),
                        total_bytes: item.size,
                        status: TransferStatus::Queued,
                        cancel_token: cancel,
                        retry_template: Some(req.clone()),
                    });
                    self.worker.send(WorkerCommand::Transfer(req));
                    queued_count += 1;
                }
            }
        }

        if queued_count > 0 {
            self.transfer_drawer_open = true;
            self.status_message = Some(format!("Queued {queued_count} transfer(s)"));
        }
        cx.notify();
    }

    pub fn cancel_transfer(&mut self, job_id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id) {
            job.cancel_token.cancel();
            if matches!(job.status, TransferStatus::Queued) {
                job.status = TransferStatus::Cancelled;
            }
            cx.notify();
        }
    }

    pub fn clear_finished_transfers(&mut self, cx: &mut Context<Self>) {
        self.transfers.retain(|j| j.status.is_active());
        cx.notify();
    }

    pub fn set_conflict_policy(&mut self, policy: ConflictPolicy, cx: &mut Context<Self>) {
        self.config.conflict_policy = policy;
        self.save_config();
        cx.notify();
    }

    // --- Toolbar & appearance actions ---

    pub fn set_pane_layout(&mut self, layout: PaneLayout, cx: &mut Context<Self>) {
        self.config.pane_layout = layout;
        match layout {
            PaneLayout::LocalOnly => self.active_pane = PaneSide::Local,
            PaneLayout::DeviceOnly => self.active_pane = PaneSide::Device,
            PaneLayout::Dual => {}
        }
        self.save_config();
        cx.notify();
    }

    pub fn toggle_swap_panes(&mut self, cx: &mut Context<Self>) {
        self.config.swapped = !self.config.swapped;
        self.save_config();
        cx.notify();
    }

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.config.view_mode = mode;
        self.save_config();
        cx.notify();
    }

    pub fn toggle_show_hidden(&mut self, cx: &mut Context<Self>) {
        self.config.show_hidden = !self.config.show_hidden;
        let cfg = self.config.clone();
        self.local_pane.recompute_visible(&cfg);
        self.device_pane.recompute_visible(&cfg);
        self.save_config();
        cx.notify();
    }

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.config.theme = match self.config.theme {
            ThemeMode::System => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::System,
        };
        self.save_config();
        cx.notify();
    }

    pub fn apply_density_preset(&mut self, preset: DensityPreset, cx: &mut Context<Self>) {
        self.config.apply_preset(preset);
        self.save_config();
        cx.notify();
    }

    pub fn adjust_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.config.font_size += delta;
        self.config.clamp();
        self.save_config();
        cx.notify();
    }

    pub fn adjust_list_icon_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.config.list_icon_size += delta;
        self.config.clamp();
        self.save_config();
        cx.notify();
    }

    pub fn adjust_grid_icon_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.config.grid_icon_size += delta;
        self.config.clamp();
        self.save_config();
        cx.notify();
    }

    pub fn reset_scale(&mut self, cx: &mut Context<Self>) {
        self.config.reset_scale();
        self.save_config();
        cx.notify();
    }

    pub fn toggle_col_size(&mut self, cx: &mut Context<Self>) {
        self.config.columns.size = !self.config.columns.size;
        self.save_config();
        cx.notify();
    }

    pub fn toggle_col_modified(&mut self, cx: &mut Context<Self>) {
        self.config.columns.modified = !self.config.columns.modified;
        self.save_config();
        cx.notify();
    }

    pub fn toggle_col_kind(&mut self, cx: &mut Context<Self>) {
        self.config.columns.kind = !self.config.columns.kind;
        self.save_config();
        cx.notify();
    }

    pub fn reset_column_widths(&mut self, cx: &mut Context<Self>) {
        self.config.column_widths = ColumnWidths::default();
        self.save_config();
        cx.notify();
    }

    pub fn toggle_folders_first(&mut self, cx: &mut Context<Self>) {
        self.config.folders_first = !self.config.folders_first;
        let cfg = self.config.clone();
        self.local_pane.recompute_visible(&cfg);
        self.device_pane.recompute_visible(&cfg);
        self.save_config();
        cx.notify();
    }

    pub fn toggle_mono_numbers(&mut self, cx: &mut Context<Self>) {
        self.config.mono_numbers = !self.config.mono_numbers;
        self.save_config();
        cx.notify();
    }

    // --- Inline prompts & mutations ---

    fn start_new_folder(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        self.active_pane = side;
        if side == PaneSide::Device && self.connected_device_label.is_none() {
            return;
        }
        let pane = self.pane_mut(side);
        pane.filter_active = false;
        pane.path_edit_active = false;
        pane.inline_prompt = InlinePrompt::NewFolder {
            input: String::new(),
        };
        cx.notify();
    }

    fn start_rename(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        self.active_pane = side;
        let selected = {
            let pane = self.pane(side);
            pane.selected_entries().into_iter().next().cloned()
        };
        let Some(entry) = selected else {
            return;
        };
        let pane = self.pane_mut(side);
        pane.filter_active = false;
        pane.path_edit_active = false;
        pane.inline_prompt = InlinePrompt::Rename {
            target_id: entry.id,
            target_handle: entry.handle,
            input: entry.name,
        };
        cx.notify();
    }

    fn start_delete(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        self.active_pane = side;
        let targets: Vec<(String, Option<u32>, String)> = self
            .pane(side)
            .selected_entries()
            .into_iter()
            .map(|e| (e.id.clone(), e.handle, e.name.clone()))
            .collect();
        if targets.is_empty() {
            return;
        }
        let pane = self.pane_mut(side);
        pane.filter_active = false;
        pane.path_edit_active = false;
        pane.inline_prompt = InlinePrompt::ConfirmDelete { targets };
        cx.notify();
    }

    fn confirm_inline_prompt(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        let prompt = std::mem::take(&mut self.pane_mut(side).inline_prompt);
        match prompt {
            InlinePrompt::None => {}
            InlinePrompt::NewFolder { input } => {
                let name = input.trim().to_owned();
                if name.is_empty() {
                    return;
                }
                match side {
                    PaneSide::Local => {
                        match create_local_folder(&self.local_pane.local_path, &name) {
                            Ok(_) => {
                                self.status_message = Some(format!("Created folder '{name}'"));
                                self.load_local_dir(false);
                            }
                            Err(err) => self.local_pane.error = Some(err),
                        }
                    }
                    PaneSide::Device => {
                        if let Some(storage_id) = self.device_pane.active_storage_id {
                            let parent = self.device_pane.current_device_parent();
                            self.worker.send(WorkerCommand::CreateFolder {
                                storage_id,
                                parent,
                                name,
                            });
                        }
                    }
                }
                cx.notify();
            }
            InlinePrompt::Rename {
                target_id,
                target_handle,
                input,
            } => {
                let new_name = input.trim().to_owned();
                if new_name.is_empty() {
                    return;
                }
                match side {
                    PaneSide::Local => {
                        match rename_local_entry(&PathBuf::from(&target_id), &new_name) {
                            Ok(_) => {
                                self.status_message = Some(format!("Renamed to '{new_name}'"));
                                self.load_local_dir(false);
                            }
                            Err(err) => self.local_pane.error = Some(err),
                        }
                    }
                    PaneSide::Device => {
                        if let (Some(handle), Some(storage_id)) =
                            (target_handle, self.device_pane.active_storage_id)
                        {
                            let parent = self.device_pane.current_device_parent();
                            self.worker.send(WorkerCommand::Rename {
                                handle,
                                new_name,
                                storage_id,
                                parent,
                            });
                        }
                    }
                }
                cx.notify();
            }
            InlinePrompt::ConfirmDelete { targets } => match side {
                PaneSide::Local => {
                    let count = targets.len();
                    let mut first_err: Option<String> = None;
                    for (id, _, _) in targets {
                        if let Err(err) = delete_local_entry(&PathBuf::from(&id)) {
                            first_err = Some(err);
                            break;
                        }
                    }
                    if let Some(err) = first_err {
                        self.local_pane.error = Some(err);
                    } else {
                        self.status_message = Some(format!("Deleted {count} item(s)"));
                    }
                    self.load_local_dir(false);
                    cx.notify();
                }
                PaneSide::Device => {
                    if let Some(storage_id) = self.device_pane.active_storage_id {
                        let handles: Vec<u32> = targets.into_iter().filter_map(|(_, h, _)| h).collect();
                        let parent = self.device_pane.current_device_parent();
                        self.worker.send(WorkerCommand::Delete {
                            handles,
                            storage_id,
                            parent,
                        });
                    }
                    cx.notify();
                }
            },
        }
    }

    fn cancel_inline_prompt(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        self.pane_mut(side).inline_prompt = InlinePrompt::None;
        cx.notify();
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let cmd = mods.platform || mods.control;
        let side = self.active_pane;

        // 1. Inline prompt / filter / path input text capture
        if self.pane(side).has_active_text_input() {
            match key {
                "escape" => {
                    let cfg = self.config.clone();
                    let pane = self.pane_mut(side);
                    pane.filter_active = false;
                    pane.path_edit_active = false;
                    pane.inline_prompt = InlinePrompt::None;
                    if !pane.filter_query.is_empty() {
                        pane.filter_query.clear();
                        pane.recompute_visible(&cfg);
                    }
                    cx.notify();
                    return;
                }
                "enter" => {
                    if self.pane(side).path_edit_active {
                        let raw = self.pane(side).path_edit_input.trim().to_owned();
                        self.pane_mut(side).path_edit_active = false;
                        if side == PaneSide::Local && !raw.is_empty() {
                            let target = PathBuf::from(&raw);
                            if target.is_dir() {
                                self.navigate_local(target, true, cx);
                            } else {
                                self.local_pane.error = Some(format!("Directory not found: {raw}"));
                                cx.notify();
                            }
                        } else {
                            cx.notify();
                        }
                    } else if self.pane(side).filter_active {
                        self.pane_mut(side).filter_active = false;
                        cx.notify();
                    } else {
                        self.confirm_inline_prompt(side, cx);
                    }
                    return;
                }
                "backspace" => {
                    let cfg = self.config.clone();
                    let pane = self.pane_mut(side);
                    if pane.filter_active {
                        pane.filter_query.pop();
                        pane.recompute_visible(&cfg);
                    } else if pane.path_edit_active {
                        pane.path_edit_input.pop();
                    } else {
                        match &mut pane.inline_prompt {
                            InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } => {
                                input.pop();
                            }
                            _ => {}
                        }
                    }
                    cx.notify();
                    return;
                }
                _ => {
                    if !cmd
                        && let Some(ch) = event.keystroke.key_char.as_deref()
                    {
                        let cfg = self.config.clone();
                        let pane = self.pane_mut(side);
                        if pane.filter_active {
                            pane.filter_query.push_str(ch);
                            pane.recompute_visible(&cfg);
                        } else if pane.path_edit_active {
                            pane.path_edit_input.push_str(ch);
                        } else {
                            match &mut pane.inline_prompt {
                                InlinePrompt::NewFolder { input }
                                | InlinePrompt::Rename { input, .. } => {
                                    input.push_str(ch);
                                }
                                _ => {}
                            }
                        }
                        cx.notify();
                        return;
                    }
                }
            }
            return;
        }

        // 2. Delete confirmation dialog shortcuts
        if matches!(self.pane(side).inline_prompt, InlinePrompt::ConfirmDelete { .. }) {
            match key {
                "enter" => {
                    self.confirm_inline_prompt(side, cx);
                    return;
                }
                "escape" => {
                    self.cancel_inline_prompt(side, cx);
                    return;
                }
                _ => return,
            }
        }

        // 3. Global & navigation shortcuts
        match key {
            "q" if cmd => cx.quit(),
            "escape" => {
                if self.column_menu_pos.is_some() {
                    self.column_menu_pos = None;
                } else if self.appearance_open {
                    self.appearance_open = false;
                } else {
                    let cfg = self.config.clone();
                    let pane = self.pane_mut(side);
                    if !pane.filter_query.is_empty() {
                        pane.filter_query.clear();
                        pane.recompute_visible(&cfg);
                    } else {
                        pane.clear_selection();
                    }
                }
                cx.notify();
            }
            "tab" => {
                if self.config.pane_layout == PaneLayout::Dual {
                    self.active_pane = match self.active_pane {
                        PaneSide::Local => PaneSide::Device,
                        PaneSide::Device => PaneSide::Local,
                    };
                    cx.notify();
                }
            }
            "f5" => self.transfer_selected_from(side, cx),
            "c" if cmd && mods.shift => self.transfer_selected_from(side, cx),
            "up" if cmd => self.go_up(side, cx),
            "up" => {
                self.pane_mut(side).move_cursor(-1, mods.shift);
                cx.notify();
            }
            "down" => {
                self.pane_mut(side).move_cursor(1, mods.shift);
                cx.notify();
            }
            "enter" => self.open_cursor_entry(side, cx),
            "backspace" if cmd => self.start_delete(side, cx),
            "backspace" => self.go_up(side, cx),
            "[" if cmd => self.go_back(side, cx),
            "]" if cmd => self.go_forward(side, cx),
            "a" if cmd => {
                self.pane_mut(side).select_all();
                cx.notify();
            }
            "f" if cmd => {
                let pane = self.pane_mut(side);
                pane.filter_active = true;
                pane.path_edit_active = false;
                cx.notify();
            }
            "l" if cmd => {
                if side == PaneSide::Local {
                    let current = self.local_pane.local_path.to_string_lossy().into_owned();
                    self.local_pane.path_edit_input = current;
                    self.local_pane.path_edit_active = true;
                    self.local_pane.filter_active = false;
                    cx.notify();
                }
            }
            "n" if cmd => self.start_new_folder(side, cx),
            "f2" => self.start_rename(side, cx),
            "r" if cmd => self.refresh_pane(side, cx),
            "." if cmd => self.toggle_show_hidden(cx),
            "=" | "+" if cmd => {
                self.config.zoom_in();
                self.save_config();
                cx.notify();
            }
            "-" if cmd => {
                self.config.zoom_out();
                self.save_config();
                cx.notify();
            }
            "0" if cmd => {
                self.config.reset_scale();
                self.save_config();
                cx.notify();
            }
            _ => {}
        }
    }

    // --- Pane Rendering ---

    fn render_pane(
        &self,
        side: PaneSide,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self.pane(side);
        let is_active = self.active_pane == side;
        let cfg = &self.config;
        let border_col = if is_active {
            theme.border_focus
        } else {
            theme.border
        };
        let drop_accent = theme.accent;

        div()
            .id(match side {
                PaneSide::Local => "pane-local",
                PaneSide::Device => "pane-device",
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.bg_surface)
            .border_1()
            .border_color(border_col)
            .rounded(px(6.0))
            .overflow_hidden()
            .drag_over::<DragPayload>(move |style, payload: &DragPayload, _, _| {
                if payload.source_side != side {
                    style.border_color(drop_accent).border_2()
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, payload: &DragPayload, _, cx| {
                if payload.source_side != side {
                    this.enqueue_transfers(payload.source_side, payload.items.clone(), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.active_pane = side;
                    this.appearance_open = false;
                    this.column_menu_pos = None;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }),
            )
            .child(self.render_pane_header(side, is_active, theme, cx))
            .when(side == PaneSide::Device, |el| {
                el.child(self.render_device_connection_bar(theme, cx))
            })
            .when_some(
                (side == PaneSide::Device && self.connection_busy)
                    .then(|| self.render_busy_banner(theme, cx)),
                |el, banner| el.child(banner),
            )
            .when_some(
                (side == PaneSide::Device && !self.connection_busy)
                    .then(|| {
                        self.connection_error
                            .as_ref()
                            .map(|err| self.render_connection_error_banner(err, theme, cx))
                    })
                    .flatten(),
                |el, banner| el.child(banner),
            )
            .when_some(
                (side == PaneSide::Device && self.connected_device_label.is_some())
                    .then(|| self.render_storage_bar(theme, cx)),
                |el, bar| el.child(bar),
            )
            .when(pane.filter_active || !pane.filter_query.is_empty(), |el| {
                el.child(self.render_filter_bar(side, theme, cx))
            })
            .when(!matches!(pane.inline_prompt, InlinePrompt::None), |el| {
                el.child(self.render_inline_prompt(side, theme, cx))
            })
            .when_some(pane.error.as_ref(), |el, err| {
                el.child(
                    div()
                        .px_2p5()
                        .py_1()
                        .bg(theme.bg_pane_header)
                        .border_b_1()
                        .border_color(theme.danger)
                        .text_size(px(11.5))
                        .text_color(theme.danger)
                        .child(err.clone()),
                )
            })
            .when(
                cfg.view_mode == ViewMode::List
                    && (side == PaneSide::Local || self.connected_device_label.is_some()),
                |el| el.child(self.render_list_header(side, theme, cx)),
            )
            .child(self.render_pane_body(side, is_active, theme, cx))
            .into_any_element()
    }

    fn render_pane_header(
        &self,
        side: PaneSide,
        is_active: bool,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self.pane(side);
        let id_prefix = match side {
            PaneSide::Local => "loc",
            PaneSide::Device => "dev",
        };

        let title_label = match side {
            PaneSide::Local => "Mac".to_owned(),
            PaneSide::Device => self
                .connected_device_label
                .clone()
                .unwrap_or_else(|| "Device (Disconnected)".to_owned()),
        };

        let breadcrumbs_or_input: AnyElement = if pane.path_edit_active {
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .py(px(3.0))
                .rounded(px(4.0))
                .bg(theme.bg_input)
                .border_1()
                .border_color(theme.border_focus)
                .text_size(px(11.5))
                .text_color(theme.text_primary)
                .overflow_hidden()
                .child(format!("{}|", pane.path_edit_input))
                .into_any_element()
        } else {
            self.render_breadcrumbs(side, theme, cx)
        };

        let has_one_selected = pane.selected_ids.len() == 1;
        let has_any_selected = !pane.selected_ids.is_empty();
        let can_transfer = has_any_selected && self.connected_device_label.is_some();
        let transfer_label = match side {
            PaneSide::Local => "Send →",
            PaneSide::Device => "← Copy",
        };
        let can_mutate = side == PaneSide::Local || self.connected_device_label.is_some();

        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1p5()
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.5))
                                    .rounded(px(4.0))
                                    .bg(if is_active {
                                        theme.accent
                                    } else {
                                        theme.bg_badge
                                    })
                                    .text_color(if is_active {
                                        theme.accent_text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title_label),
                            )
                            .child(
                                nav_icon_btn(
                                    SharedString::from(format!("{id_prefix}-back")),
                                    "←",
                                    pane.can_go_back(),
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.go_back(side, cx);
                                })),
                            )
                            .child(
                                nav_icon_btn(
                                    SharedString::from(format!("{id_prefix}-fwd")),
                                    "→",
                                    pane.can_go_forward(),
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.go_forward(side, cx);
                                })),
                            )
                            .child(
                                nav_icon_btn(
                                    SharedString::from(format!("{id_prefix}-up")),
                                    "↑",
                                    pane.can_go_up(),
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.go_up(side, cx);
                                })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                small_action_btn(
                                    SharedString::from(format!("{id_prefix}-xfer")),
                                    transfer_label,
                                    can_transfer,
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.transfer_selected_from(side, cx);
                                })),
                            )
                            .child(
                                small_action_btn(
                                    SharedString::from(format!("{id_prefix}-filter")),
                                    "Filter",
                                    true,
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let p = this.pane_mut(side);
                                    p.filter_active = !p.filter_active;
                                    cx.notify();
                                })),
                            )
                            .child(
                                small_action_btn(
                                    SharedString::from(format!("{id_prefix}-mkdir")),
                                    "+ Folder",
                                    can_mutate,
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_new_folder(side, cx);
                                })),
                            )
                            .child(
                                small_action_btn(
                                    SharedString::from(format!("{id_prefix}-ren")),
                                    "Rename",
                                    has_one_selected && can_mutate,
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_rename(side, cx);
                                })),
                            )
                            .child(
                                small_action_btn(
                                    SharedString::from(format!("{id_prefix}-del")),
                                    "Delete",
                                    has_any_selected && can_mutate,
                                    theme,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.start_delete(side, cx);
                                })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .child(breadcrumbs_or_input)
                    .when(side == PaneSide::Local, |el| {
                        el.child(
                            small_action_btn(
                                SharedString::from(format!("{id_prefix}-edit-path")),
                                if pane.path_edit_active { "Done" } else { "✎" },
                                true,
                                theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.local_pane.path_edit_active {
                                    this.local_pane.path_edit_active = false;
                                } else {
                                    this.local_pane.path_edit_input =
                                        this.local_pane.local_path.to_string_lossy().into_owned();
                                    this.local_pane.path_edit_active = true;
                                    this.local_pane.filter_active = false;
                                }
                                cx.notify();
                            })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_device_connection_bar(
        &self,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py(px(3.5))
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        small_action_btn("scan-usb-btn".into(), "Scan USB", true, theme).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.connection_error = None;
                                this.connection_busy = false;
                                this.status_message = Some("Scanning USB bus...".into());
                                this.worker
                                    .send(WorkerCommand::ScanDevices { auto_connect: true });
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        small_action_btn("connect-mock-btn".into(), "Mock", !self.is_mock_mode, theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.worker.send(WorkerCommand::ConnectMock);
                                cx.notify();
                            })),
                    )
                    .when(self.connected_device_label.is_some(), |el| {
                        el.child(
                            small_action_btn("disconnect-dev-btn".into(), "Disconnect", true, theme)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.worker.send(WorkerCommand::Disconnect);
                                    cx.notify();
                                })),
                        )
                    })
                    .children(self.discovered_devices.iter().map(|dev| {
                        let idx = dev.index;
                        let label = dev.label.clone();
                        small_action_btn(
                            SharedString::from(format!("usb-dev-{idx}")),
                            format!("Connect: {label}"),
                            true,
                            theme,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.connection_error = None;
                            this.connection_busy = false;
                            this.worker.send(WorkerCommand::ConnectLive { device_index: idx });
                            cx.notify();
                        }))
                    })),
            )
            .into_any_element()
    }

    fn render_connection_error_banner(
        &self,
        err: &str,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.danger)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.0))
                    .text_color(theme.danger)
                    .child(err.to_owned()),
            )
            .child(
                div()
                    .id("retry-conn-err")
                    .px_2()
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(theme.bg_badge)
                    .text_color(theme.text_primary)
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.connection_error = None;
                        this.worker
                            .send(WorkerCommand::ScanDevices { auto_connect: true });
                        cx.notify();
                    }))
                    .child("Retry"),
            )
            .into_any_element()
    }

    fn render_busy_banner(&self, theme: &ThemeColors, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.warning)
            .child(
                div()
                    .flex_1()
                    .text_size(px(11.0))
                    .text_color(theme.warning)
                    .child(
                        "USB interface locked (on macOS, close Image Capture / Photos or run `killall ptpcamerad`, then Retry).",
                    ),
            )
            .child(
                div()
                    .id("retry-busy-usb")
                    .px_2()
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(theme.warning)
                    .text_color(theme.accent_text)
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.connection_busy = false;
                        this.connection_error = None;
                        this.worker
                            .send(WorkerCommand::ScanDevices { auto_connect: true });
                        cx.notify();
                    }))
                    .child("Retry"),
            )
            .into_any_element()
    }

    fn render_breadcrumbs(
        &self,
        side: PaneSide,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_prefix = match side {
            PaneSide::Local => "loc-bc",
            PaneSide::Device => "dev-bc",
        };
        let mut row = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap_0p5()
            .px_1p5()
            .py(px(2.0))
            .rounded(px(4.0))
            .bg(theme.bg_input)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden();

        match side {
            PaneSide::Local => {
                let crumbs = local_breadcrumbs(&self.local_pane.local_path);
                let len = crumbs.len();
                for (i, (label, path)) in crumbs.into_iter().enumerate() {
                    let is_last = i + 1 == len;
                    let target = path.clone();
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("{id_prefix}-{i}")))
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px_1()
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .text_size(px(11.5))
                            .text_color(if is_last {
                                theme.text_primary
                            } else {
                                theme.text_secondary
                            })
                            .font_weight(if is_last {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.bg_row_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate_local(target.clone(), true, cx);
                            }))
                            .child(label),
                    );
                    if !is_last && i > 0 {
                        row = row.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child("/"),
                        );
                    }
                }
            }
            PaneSide::Device => {
                if self.connected_device_label.is_none() {
                    return row
                        .child(
                            div()
                                .px_1()
                                .text_size(px(11.5))
                                .text_color(theme.text_muted)
                                .child("Not connected"),
                        )
                        .into_any_element();
                }

                let crumbs = &self.device_pane.device_path;
                let storage_name = self
                    .device_pane
                    .active_storage()
                    .map(|s| s.volume_label.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Root".to_owned());

                row = row.child(
                    div()
                        .id("dev-bc-root")
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .px_1()
                        .py(px(1.0))
                        .rounded(px(3.0))
                        .text_size(px(11.5))
                        .text_color(if crumbs.is_empty() {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        })
                        .font_weight(if crumbs.is_empty() {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.bg_row_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.navigate_device(Vec::new(), true, cx);
                        }))
                        .child(format!("{storage_name}:/")),
                );

                for (i, crumb) in crumbs.iter().enumerate() {
                    let is_last = i + 1 == crumbs.len();
                    let target_path = crumbs[..=i].to_vec();
                    row = row
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child("/"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("dev-bc-{i}")))
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .px_1()
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .text_size(px(11.5))
                                .text_color(if is_last {
                                    theme.text_primary
                                } else {
                                    theme.text_secondary
                                })
                                .font_weight(if is_last {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.navigate_device(target_path.clone(), true, cx);
                                }))
                                .child(crumb.name.clone()),
                        );
                }
            }
        }

        row.into_any_element()
    }

    fn render_storage_bar(&self, theme: &ThemeColors, cx: &mut Context<Self>) -> AnyElement {
        let active_id = self.device_pane.active_storage_id;
        let active_info = self.device_pane.active_storage();

        let cap_label = active_info
            .map(|s| {
                format!(
                    "{} free / {}",
                    format_size(s.free_space_bytes),
                    format_size(s.max_capacity)
                )
            })
            .unwrap_or_default();

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py(px(4.0))
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(self.device_pane.storages.iter().enumerate().map(|(idx, st)| {
                        let sid = st.storage_id;
                        let selected = active_id == Some(sid);
                        div()
                            .id(SharedString::from(format!("storage-{idx}")))
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(if selected {
                                theme.accent
                            } else {
                                theme.bg_badge
                            })
                            .text_color(if selected {
                                theme.accent_text
                            } else {
                                theme.text_secondary
                            })
                            .text_size(px(11.0))
                            .cursor_pointer()
                            .hover(|s| {
                                s.bg(if selected {
                                    theme.accent_hover
                                } else {
                                    theme.bg_row_hover
                                })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_storage(sid, cx);
                            }))
                            .child(st.description.clone())
                    })),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(cap_label),
            )
            .into_any_element()
    }

    fn render_filter_bar(
        &self,
        side: PaneSide,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self.pane(side);
        let id = match side {
            PaneSide::Local => "loc-filter-clear",
            PaneSide::Device => "dev-filter-clear",
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py(px(4.0))
            .bg(theme.bg_input)
            .border_b_1()
            .border_color(if pane.filter_active {
                theme.border_focus
            } else {
                theme.border
            })
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.text_primary)
                    .child(if pane.filter_active {
                        format!("Filter: {}|", pane.filter_query)
                    } else {
                        format!("Filter: {}", pane.filter_query)
                    }),
            )
            .child(
                div()
                    .id(id)
                    .px_1p5()
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .text_size(px(11.0))
                    .text_color(theme.text_secondary)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_row_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let cfg = this.config.clone();
                        let p = this.pane_mut(side);
                        p.filter_active = false;
                        p.filter_query.clear();
                        p.recompute_visible(&cfg);
                        cx.notify();
                    }))
                    .child("Clear"),
            )
            .into_any_element()
    }

    fn render_inline_prompt(
        &self,
        side: PaneSide,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self.pane(side);
        let id_pfx = match side {
            PaneSide::Local => "loc-pr",
            PaneSide::Device => "dev-pr",
        };

        let (label, is_danger) = match &pane.inline_prompt {
            InlinePrompt::None => return div().into_any_element(),
            InlinePrompt::NewFolder { input } => (format!("New folder: {input}|"), false),
            InlinePrompt::Rename { input, .. } => (format!("Rename to: {input}|"), false),
            InlinePrompt::ConfirmDelete { targets } => {
                if targets.len() == 1 {
                    (format!("Delete '{}'?", targets[0].2), true)
                } else {
                    (format!("Delete {} selected items?", targets.len()), true)
                }
            }
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py(px(5.0))
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(if is_danger {
                theme.danger
            } else {
                theme.border_focus
            })
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(if is_danger {
                        theme.danger
                    } else {
                        theme.text_primary
                    })
                    .child(label),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_pfx}-ok")))
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(if is_danger {
                                theme.danger
                            } else {
                                theme.accent
                            })
                            .text_color(theme.accent_text)
                            .text_size(px(11.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_inline_prompt(side, cx);
                            }))
                            .child(if is_danger {
                                "Delete (Enter)"
                            } else {
                                "Confirm (Enter)"
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{id_pfx}-cancel")))
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme.bg_badge)
                            .text_color(theme.text_secondary)
                            .text_size(px(11.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_inline_prompt(side, cx);
                            }))
                            .child("Cancel"),
                    ),
            )
            .into_any_element()
    }

    fn render_list_header(
        &self,
        side: PaneSide,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = self.pane(side);
        let cfg = &self.config;
        let id_pfx = match side {
            PaneSide::Local => "loc-hdr",
            PaneSide::Device => "dev-hdr",
        };

        let arrow_for = |key: SortKey| -> &'static str {
            if pane.sort_key == key {
                pane.sort_order.arrow()
            } else {
                ""
            }
        };

        div()
            .h(px(24.0))
            .w_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .px_2()
            .gap_2()
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_secondary)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.appearance_open = false;
                    this.column_menu_pos = Some(ev.position);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id_pfx}-name")))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.text_primary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_sort(side, SortKey::Name, cx);
                    }))
                    .child(format!("Name {}", arrow_for(SortKey::Name))),
            )
            .when(cfg.columns.size, |el| {
                let start_w = cfg.column_widths.size;
                el.child(
                    div()
                        .w(px(cfg.column_widths.size))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(col_resize_handle(
                            SharedString::from(format!("{id_pfx}-rsz-size")),
                            ResizeCol::Size,
                            start_w,
                            theme,
                            cx,
                        ))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_pfx}-size")))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_right()
                                .cursor_pointer()
                                .hover(|s| s.text_color(theme.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(side, SortKey::Size, cx);
                                }))
                                .child(format!("Size {}", arrow_for(SortKey::Size))),
                        ),
                )
            })
            .when(cfg.columns.modified, |el| {
                let start_w = cfg.column_widths.modified;
                el.child(
                    div()
                        .w(px(cfg.column_widths.modified))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(col_resize_handle(
                            SharedString::from(format!("{id_pfx}-rsz-mod")),
                            ResizeCol::Modified,
                            start_w,
                            theme,
                            cx,
                        ))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_pfx}-mod")))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_right()
                                .cursor_pointer()
                                .hover(|s| s.text_color(theme.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(side, SortKey::Modified, cx);
                                }))
                                .child(format!("Modified {}", arrow_for(SortKey::Modified))),
                        ),
                )
            })
            .when(cfg.columns.kind, |el| {
                let start_w = cfg.column_widths.kind;
                el.child(
                    div()
                        .w(px(cfg.column_widths.kind))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .child(col_resize_handle(
                            SharedString::from(format!("{id_pfx}-rsz-kind")),
                            ResizeCol::Kind,
                            start_w,
                            theme,
                            cx,
                        ))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_pfx}-kind")))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_right()
                                .cursor_pointer()
                                .hover(|s| s.text_color(theme.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_sort(side, SortKey::Kind, cx);
                                }))
                                .child(format!("Kind {}", arrow_for(SortKey::Kind))),
                        ),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("{id_pfx}-col-menu")))
                    .w(px(20.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_row_hover).text_color(theme.text_primary))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.appearance_open = false;
                            if this.column_menu_pos.is_some() {
                                this.column_menu_pos = None;
                            } else {
                                this.column_menu_pos = Some(ev.position);
                            }
                            cx.notify();
                        }),
                    )
                    .child("⋯"),
            )
            .into_any_element()
    }

    fn render_pane_body(
        &self,
        side: PaneSide,
        is_active: bool,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if side == PaneSide::Device && self.connected_device_label.is_none() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_6()
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_primary)
                        .child("No MTP device connected"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child("Plug in your Android device in File Transfer (MTP) mode, or test with the Mock device."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("empty-scan-usb")
                                .px_3()
                                .py_1p5()
                                .rounded(px(5.0))
                                .bg(theme.accent)
                                .text_color(theme.accent_text)
                                .text_size(px(12.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.worker
                                        .send(WorkerCommand::ScanDevices { auto_connect: true });
                                    cx.notify();
                                }))
                                .child("Scan USB Devices"),
                        )
                        .child(
                            div()
                                .id("empty-open-mock")
                                .px_3()
                                .py_1p5()
                                .rounded(px(5.0))
                                .bg(theme.bg_badge)
                                .text_color(theme.text_primary)
                                .text_size(px(12.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.bg_row_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.worker.send(WorkerCommand::ConnectMock);
                                    cx.notify();
                                }))
                                .child("Use Mock Device"),
                        ),
                )
                .into_any_element();
        }

        let pane = self.pane(side);
        if pane.loading && pane.visible_entries.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child("Loading device directory...")
                .into_any_element();
        }

        if pane.visible_entries.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child(if pane.filter_query.is_empty() {
                    "Empty folder"
                } else {
                    "No matching items"
                })
                .into_any_element();
        }

        let theme_copy = *theme;
        let list_id: SharedString = match (side, self.config.view_mode) {
            (PaneSide::Local, ViewMode::List) => "list-local".into(),
            (PaneSide::Device, ViewMode::List) => "list-device".into(),
            (PaneSide::Local, ViewMode::Grid) => "grid-local".into(),
            (PaneSide::Device, ViewMode::Grid) => "grid-device".into(),
        };

        let scroll_handle = pane.scroll_handle.clone();
        let item_count = match self.config.view_mode {
            ViewMode::List => pane.visible_entries.len(),
            ViewMode::Grid => pane.visible_entries.len().div_ceil(GRID_COLUMNS),
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                uniform_list(
                    list_id,
                    item_count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let cfg = &this.config;
                        match cfg.view_mode {
                            ViewMode::List => range
                                .filter_map(|idx| {
                                    let entry = this.pane(side).visible_entries.get(idx)?.clone();
                                    let selected =
                                        this.pane(side).selected_ids.contains(&entry.id);
                                    Some(render_list_row(
                                        this,
                                        side,
                                        idx,
                                        entry,
                                        selected,
                                        is_active,
                                        cfg,
                                        &theme_copy,
                                        cx,
                                    ))
                                })
                                .collect(),
                            ViewMode::Grid => range
                                .map(|row_idx| {
                                    render_grid_row(
                                        this,
                                        side,
                                        row_idx,
                                        is_active,
                                        &theme_copy,
                                        cx,
                                    )
                                })
                                .collect(),
                        }
                    }),
                )
                .size_full()
                .track_scroll(&scroll_handle),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &ThemeColors) -> AnyElement {
        let pane = self.pane(self.active_pane);
        let (sel_count, sel_bytes) = pane.selection_stats();
        let total_items = pane.visible_entries.len();

        let left = format!(
            "{}: {}  ({total_items} items{})",
            self.active_pane.label(),
            pane.path_string(),
            if sel_count > 0 {
                format!(", {sel_count} selected · {}", format_size(sel_bytes))
            } else {
                String::new()
            }
        );

        let right = self
            .status_message
            .clone()
            .unwrap_or_else(|| "Drag & Drop or F5 transfer · Tab switch · Cmd+F filter".into());

        div()
            .h(px(24.0))
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_2p5()
            .bg(theme.bg_toolbar)
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.text_secondary)
                    .child(left),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(theme.text_muted)
                    .child(right),
            )
            .into_any_element()
    }

    fn render_column_menu(
        &self,
        pos: Point<Pixels>,
        viewport: gpui::Size<Pixels>,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let menu_w = 188.0f32;
        let menu_h = 176.0f32;
        let max_x = (f32::from(viewport.width) - menu_w - 8.0).max(8.0);
        let max_y = (f32::from(viewport.height) - menu_h - 8.0).max(8.0);
        let left = f32::from(pos.x).clamp(8.0, max_x);
        let top = f32::from(pos.y).clamp(8.0, max_y);
        let cols = self.config.columns;

        let check_row = |id: &'static str,
                         label: &'static str,
                         checked: bool,
                         locked: bool| {
            let mut row = div()
                .id(id)
                .px_2()
                .py(px(4.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(11.5))
                .text_color(if locked {
                    theme.text_muted
                } else {
                    theme.text_primary
                });
            if !locked {
                row = row.cursor_pointer().hover(|s| s.bg(theme.bg_row_hover));
            }
            row.child(
                div()
                    .w(px(12.0))
                    .text_center()
                    .text_color(if checked && !locked {
                        theme.accent
                    } else {
                        theme.text_muted
                    })
                    .child(if checked { "✓" } else { "" }),
            )
            .child(div().flex_1().truncate().child(label))
        };

        div()
            .id("column-selector-menu")
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(menu_w))
            .p_1p5()
            .rounded(px(8.0))
            .bg(theme.bg_popover)
            .border_1()
            .border_color(theme.border_focus)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_2()
                    .py(px(2.0))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_muted)
                    .child("Columns"),
            )
            .child(check_row("col-menu-name", "Name", true, true))
            .child(
                check_row("col-menu-size", "Size", cols.size, false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.toggle_col_size(cx);
                    },
                )),
            )
            .child(
                check_row("col-menu-modified", "Date Modified", cols.modified, false).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.toggle_col_modified(cx);
                    }),
                ),
            )
            .child(
                check_row("col-menu-kind", "Kind", cols.kind, false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.toggle_col_kind(cx);
                    },
                )),
            )
            .child(div().my_1().h(px(1.0)).w_full().bg(theme.border))
            .child(
                div()
                    .id("col-menu-reset-widths")
                    .px_2()
                    .py(px(4.0))
                    .rounded(px(4.0))
                    .text_size(px(11.5))
                    .text_color(theme.text_secondary)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.bg_row_hover).text_color(theme.text_primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reset_column_widths(cx);
                        this.column_menu_pos = None;
                        cx.notify();
                    }))
                    .child("Reset Column Widths"),
            )
            .into_any_element()
    }
}

impl Focusable for RustyMtpApp {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RustyMtpApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ThemeColors::for_mode(self.config.theme);
        let viewport = window.viewport_size();

        let workspace: AnyElement = match self.config.pane_layout {
            PaneLayout::LocalOnly => self.render_pane(PaneSide::Local, &theme, cx),
            PaneLayout::DeviceOnly => self.render_pane(PaneSide::Device, &theme, cx),
            PaneLayout::Dual => {
                let (left_side, right_side) = if self.config.swapped {
                    (PaneSide::Device, PaneSide::Local)
                } else {
                    (PaneSide::Local, PaneSide::Device)
                };
                let left_pct = (self.config.split_ratio * 100.0).clamp(20.0, 80.0);
                let right_pct = 100.0 - left_pct;

                div()
                    .size_full()
                    .flex()
                    .min_w_0()
                    .min_h_0()
                    .child(
                        div()
                            .w(gpui::relative(left_pct / 100.0))
                            .h_full()
                            .min_w_0()
                            .min_h_0()
                            .child(self.render_pane(left_side, &theme, cx)),
                    )
                    .child(
                        div()
                            .id("split-sash")
                            .w(px(6.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_col_resize()
                            .hover(|s| s.bg(theme.bg_row_hover))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.dragging_split = true;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .w(px(1.5))
                                    .h(px(32.0))
                                    .rounded(px(1.0))
                                    .bg(theme.divider),
                            ),
                    )
                    .child(
                        div()
                            .w(gpui::relative(right_pct / 100.0))
                            .h_full()
                            .min_w_0()
                            .min_h_0()
                            .child(self.render_pane(right_side, &theme, cx)),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("root-window")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.bg_window)
            .text_color(theme.text_primary)
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.appearance_open || this.column_menu_pos.is_some() {
                        this.appearance_open = false;
                        this.column_menu_pos = None;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if this.dragging_split {
                    let win_w = f32::from(window.viewport_size().width).max(320.0);
                    let x = f32::from(ev.position.x);
                    this.config.split_ratio = (x / win_w).clamp(0.2, 0.8);
                    cx.notify();
                } else if let Some(col_drag) = this.dragging_col {
                    let delta = f32::from(ev.position.x) - col_drag.start_x;
                    let new_w = col_drag.start_width - delta;
                    match col_drag.col {
                        ResizeCol::Size => this.config.column_widths.size = new_w,
                        ResizeCol::Modified => this.config.column_widths.modified = new_w,
                        ResizeCol::Kind => this.config.column_widths.kind = new_w,
                    }
                    this.config.clamp();
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.dragging_split || this.dragging_col.is_some() {
                        this.dragging_split = false;
                        this.dragging_col = None;
                        this.save_config();
                        cx.notify();
                    }
                }),
            )
            .child(render_toolbar(self, &theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_1p5()
                    .child(workspace),
            )
            .when(self.transfer_drawer_open, |el| {
                el.child(render_transfer_drawer(self, &theme, cx))
            })
            .child(self.render_status_bar(&theme))
            .when(self.appearance_open, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(40.0))
                        .right(px(10.0))
                        .child(render_appearance_popover(&self.config, &theme, cx)),
                )
            })
            .when_some(self.column_menu_pos, |el, pos| {
                el.child(self.render_column_menu(pos, viewport, &theme, cx))
            })
    }
}

fn build_drag_payload(app: &RustyMtpApp, side: PaneSide, clicked: &FileEntry) -> DragPayload {
    let items = if app.pane(side).selected_ids.contains(&clicked.id) {
        app.selected_drag_items(side)
    } else {
        vec![DragItem {
            id: clicked.id.clone(),
            handle: clicked.handle,
            name: clicked.name.clone(),
            is_folder: clicked.is_folder,
            size: clicked.size,
        }]
    };
    DragPayload {
        source_side: side,
        items,
        position: Point::default(),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_list_row(
    app: &RustyMtpApp,
    side: PaneSide,
    idx: usize,
    entry: FileEntry,
    selected: bool,
    pane_active: bool,
    cfg: &AppConfig,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let row_h = cfg.row_height();
    let font_px = cfg.font_size;
    let icon_px = cfg.list_icon_size;
    let meta_font = (font_px - 1.0).max(10.0);

    let bg = if selected {
        if pane_active {
            theme.bg_row_selected
        } else {
            theme.bg_row_selected_inactive
        }
    } else if idx % 2 == 1 {
        theme.bg_row_alt
    } else {
        theme.bg_surface
    };

    let size_text = if entry.is_folder {
        "—".to_owned()
    } else {
        format_size(entry.size)
    };
    let drag_payload = build_drag_payload(app, side, &entry);
    let entry_for_open = entry.clone();
    let row_id: SharedString = format!(
        "{}-{idx}",
        match side {
            PaneSide::Local => "lrow",
            PaneSide::Device => "drow",
        }
    )
    .into();

    let mut row = div()
        .id(row_id)
        .h(px(row_h))
        .w_full()
        .flex()
        .items_center()
        .overflow_hidden()
        .px_2()
        .gap_2()
        .bg(bg)
        .cursor_pointer()
        .hover(|s| s.bg(if selected { bg } else { theme.bg_row_hover }))
        .on_drag(drag_payload, |payload: &DragPayload, position, _, cx| {
            let p = payload.clone().with_position(position);
            cx.new(|_| p)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                this.active_pane = side;
                this.appearance_open = false;
                this.column_menu_pos = None;
                window.focus(&this.focus_handle, cx);
                if ev.click_count >= 2 {
                    this.pane_mut(side).select_single(idx);
                    this.open_entry(side, &entry_for_open, cx);
                    return;
                }
                if ev.modifiers.shift {
                    this.pane_mut(side).select_range(idx);
                } else if ev.modifiers.platform || ev.modifiers.control {
                    this.pane_mut(side).toggle_select(idx);
                } else {
                    this.pane_mut(side).select_single(idx);
                }
                cx.notify();
            }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .overflow_hidden()
                .child(render_file_icon(entry.kind, icon_px, theme))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(font_px))
                        .text_color(theme.text_primary)
                        .font_weight(if entry.is_folder {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(entry.name),
                ),
        );

    if cfg.columns.size {
        let mut cell = div()
            .w(px(cfg.column_widths.size))
            .flex_shrink_0()
            .truncate()
            .text_right()
            .text_size(px(meta_font))
            .text_color(theme.text_secondary);
        if cfg.mono_numbers {
            cell = cell.font_family("Menlo");
        }
        row = row.child(cell.child(size_text));
    }

    if cfg.columns.modified {
        let mut cell = div()
            .w(px(cfg.column_widths.modified))
            .flex_shrink_0()
            .truncate()
            .text_right()
            .text_size(px(meta_font))
            .text_color(theme.text_muted);
        if cfg.mono_numbers {
            cell = cell.font_family("Menlo");
        }
        row = row.child(cell.child(entry.modified_display));
    }

    if cfg.columns.kind {
        row = row.child(
            div()
                .w(px(cfg.column_widths.kind))
                .flex_shrink_0()
                .truncate()
                .text_right()
                .text_size(px(meta_font))
                .text_color(theme.text_muted)
                .child(entry.kind_label),
        );
    }

    row = row.child(div().w(px(20.0)).flex_shrink_0());

    row.into_any_element()
}

fn render_grid_row(
    app: &RustyMtpApp,
    side: PaneSide,
    row_idx: usize,
    pane_active: bool,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let pane = app.pane(side);
    let cfg = &app.config;
    let start = row_idx * GRID_COLUMNS;
    let icon_px = cfg.grid_icon_size;
    let font_px = cfg.font_size;
    let tile_h = (icon_px + font_px * 2.4 + 24.0).round();

    let mut tiles = Vec::with_capacity(GRID_COLUMNS);
    for col in 0..GRID_COLUMNS {
        let idx = start + col;
        if let Some(entry) = pane.visible_entries.get(idx).cloned() {
            let selected = pane.selected_ids.contains(&entry.id);
            let bg = if selected {
                if pane_active {
                    theme.bg_row_selected
                } else {
                    theme.bg_row_selected_inactive
                }
            } else {
                theme.bg_pane_header
            };
            let drag_payload = build_drag_payload(app, side, &entry);
            let entry_for_open = entry.clone();
            let tile_id: SharedString = format!(
                "{}-tile-{idx}",
                match side {
                    PaneSide::Local => "l",
                    PaneSide::Device => "d",
                }
            )
            .into();

            tiles.push(
                div()
                    .id(tile_id)
                    .flex_1()
                    .min_w_0()
                    .h(px(tile_h))
                    .p_2()
                    .rounded(px(6.0))
                    .bg(bg)
                    .border_1()
                    .border_color(if selected {
                        theme.border_focus
                    } else {
                        theme.border
                    })
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .gap_1p5()
                    .cursor_pointer()
                    .hover(|s| s.bg(if selected { bg } else { theme.bg_row_hover }))
                    .on_drag(drag_payload, |payload: &DragPayload, position, _, cx| {
                        let p = payload.clone().with_position(position);
                        cx.new(|_| p)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            this.active_pane = side;
                            this.appearance_open = false;
                            this.column_menu_pos = None;
                            window.focus(&this.focus_handle, cx);
                            if ev.click_count >= 2 {
                                this.pane_mut(side).select_single(idx);
                                this.open_entry(side, &entry_for_open, cx);
                                return;
                            }
                            if ev.modifiers.shift {
                                this.pane_mut(side).select_range(idx);
                            } else if ev.modifiers.platform || ev.modifiers.control {
                                this.pane_mut(side).toggle_select(idx);
                            } else {
                                this.pane_mut(side).select_single(idx);
                            }
                            cx.notify();
                        }),
                    )
                    .child(render_file_icon(entry.kind, icon_px, theme))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_center()
                            .text_size(px(font_px))
                            .text_color(theme.text_primary)
                            .child(entry.name),
                    )
                    .into_any_element(),
            );
        } else {
            tiles.push(div().flex_1().min_w_0().into_any_element());
        }
    }

    div()
        .id(SharedString::from(format!(
            "{}-grow-{row_idx}",
            match side {
                PaneSide::Local => "l",
                PaneSide::Device => "d",
            }
        )))
        .w_full()
        .px_2()
        .py_1()
        .flex()
        .gap_2()
        .children(tiles)
        .into_any_element()
}

fn nav_icon_btn(
    id: SharedString,
    label: &'static str,
    enabled: bool,
    theme: &ThemeColors,
) -> gpui::Stateful<gpui::Div> {
    let mut el = div()
        .id(id)
        .px_1p5()
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(theme.bg_badge)
        .text_size(px(11.5))
        .text_color(if enabled {
            theme.text_primary
        } else {
            theme.text_muted
        });
    if enabled {
        el = el.cursor_pointer().hover(|s| s.bg(theme.bg_row_hover));
    }
    el.child(label)
}

fn small_action_btn(
    id: SharedString,
    label: impl Into<SharedString>,
    enabled: bool,
    theme: &ThemeColors,
) -> gpui::Stateful<gpui::Div> {
    let mut el = div()
        .id(id)
        .px_1p5()
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(theme.bg_badge)
        .text_size(px(11.0))
        .text_color(if enabled {
            theme.text_secondary
        } else {
            theme.text_muted
        });
    if enabled {
        el = el
            .cursor_pointer()
            .hover(|s| s.bg(theme.bg_row_hover).text_color(theme.text_primary));
    }
    el.child(label.into())
}

fn col_resize_handle(
    id: SharedString,
    col: ResizeCol,
    start_width: f32,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(6.0))
        .h(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_col_resize()
        .hover(|s| s.bg(theme.bg_row_hover))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.dragging_col = Some(ColumnDrag {
                    col,
                    start_x: f32::from(ev.position.x),
                    start_width,
                });
                cx.notify();
            }),
        )
        .child(div().w(px(1.0)).h(px(10.0)).bg(theme.divider))
}
