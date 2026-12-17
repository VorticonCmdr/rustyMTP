use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, AsyncApp, ClipboardItem, Context, ExternalPaths, FocusHandle,
    Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, actions, div,
    prelude::FluentBuilder, px, uniform_list,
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
use crate::ui::sidebar::render_sidebar;
use crate::ui::text_input::{TextInputState, TextKeyAction, render_text_input};
use crate::ui::toolbar::{render_settings_popover, render_toolbar};
use crate::ui::transfer_drawer::render_transfer_drawer;
use crate::updater::{CURRENT_VERSION, UpdateStatus, check_latest_release_async, open_release_url};
use crate::worker::{DiscoveredDevice, MtpWorkerHandle, WorkerCommand, WorkerEvent};

actions!(
    rustymtp,
    [
        QuitApp,
        HideApp,
        HideOtherApps,
        CloseWindowAction,
        MinimizeWindowAction,
        NewFolderAction,
        RenameAction,
        DeleteAction,
        TransferSelectedAction,
        SyncSelectedAction,
        RefreshAction,
        FilterAction,
        SelectAllAction,
        CopyAction,
        CutAction,
        PasteAction,
        ToggleHiddenAction,
        ToggleSidebarAction,
        ToggleTransfersAction,
        ToggleAppearanceAction,
        ToggleThemeAction,
        CheckForUpdatesAction,
        ZoomInAction,
        ZoomOutAction,
        ResetScaleAction,
    ]
);

#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub pos: Point<Pixels>,
    pub side: PaneSide,
    pub target: Option<FileEntry>,
}

struct TextTooltip {
    text: SharedString,
    detail: Option<SharedString>,
    theme: ThemeColors,
}

impl Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2p5()
            .py_1p5()
            .max_w(px(460.0))
            .rounded(px(6.0))
            .bg(self.theme.bg_popover)
            .border_1()
            .border_color(self.theme.border_focus)
            .shadow_md()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(self.theme.text_primary)
                    .child(self.text.clone()),
            )
            .when_some(self.detail.as_ref(), |el, detail| {
                el.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(self.theme.text_muted)
                        .child(detail.clone()),
                )
            })
    }
}

fn compute_grid_columns(cfg: &AppConfig, viewport: gpui::Size<Pixels>) -> usize {
    let mut avail = f32::from(viewport.width) - 24.0;
    if cfg.show_sidebar {
        avail -= 164.0;
    }
    if cfg.pane_layout == PaneLayout::Dual {
        avail *= cfg.split_ratio.clamp(0.25, 0.75);
    }
    let tile_min_w = (cfg.grid_icon_size + 52.0).max(88.0);
    ((avail / tile_min_w).floor() as usize).clamp(2, 10)
}

#[cfg(target_os = "macos")]
fn trigger_batch_notification(summary: String) {
    let sanitized = summary.replace(['\r', '\n'], " ");
    let escaped = sanitized.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("display notification \"{escaped}\" with title \"rustyMTP\"");
    std::thread::spawn(move || {
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .status();
    });
}

#[cfg(not(target_os = "macos"))]
fn trigger_batch_notification(_summary: String) {}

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
    persist_config: bool,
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
    pub queue_paused: bool,
    batch_had_active: bool,
    batch_completed_count: usize,
    batch_completed_bytes: u64,

    pub appearance_open: bool,
    pub column_menu_pos: Option<Point<Pixels>>,
    pub context_menu: Option<ContextMenuState>,
    pub dragging_split: bool,
    pub dragging_col: Option<ColumnDrag>,
    pub status_message: Option<String>,

    pub update_status: UpdateStatus,
    update_rx: Option<mpsc::Receiver<UpdateStatus>>,
    update_banner_dismissed: bool,
    update_check_manual: bool,
}

impl Drop for RustyMtpApp {
    fn drop(&mut self) {
        self.save_config();
    }
}

impl RustyMtpApp {
    pub fn new(
        start_mock: bool,
        device_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut config = AppConfig::load();
        if device_only {
            config.pane_layout = PaneLayout::DeviceOnly;
            config.show_sidebar = true;
        }
        let focus_handle = cx.focus_handle();

        cx.observe_window_appearance(window, |_, _, cx| {
            cx.notify();
        })
        .detach();

        let initial_local_dir = config
            .last_local_path
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(default_start_dir);

        let mut local_pane = FilePaneState::new_local(initial_local_dir);
        local_pane.sort_key = config.local_sort_key;
        local_pane.sort_order = config.local_sort_order;

        let mut device_pane = FilePaneState::new_device();
        device_pane.sort_key = config.device_sort_key;
        device_pane.sort_order = config.device_sort_order;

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
            persist_config: !device_only,
            focus_handle,
            active_pane: if device_only {
                PaneSide::Device
            } else {
                PaneSide::Local
            },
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
            queue_paused: false,
            batch_had_active: false,
            batch_completed_count: 0,
            batch_completed_bytes: 0,
            appearance_open: false,
            column_menu_pos: None,
            context_menu: None,
            dragging_split: false,
            dragging_col: None,
            status_message: Some(if start_mock {
                "Connecting to mock MTP device...".into()
            } else {
                "Scanning for USB MTP devices...".into()
            }),
            update_status: UpdateStatus::Idle,
            update_rx: None,
            update_banner_dismissed: false,
            update_check_manual: false,
        };

        app.load_local_dir(false);
        if !device_only && app.config.check_updates_on_startup {
            app.start_update_check(false);
        }
        app
    }

    fn drain_worker_events(&mut self, cx: &mut Context<Self>) {
        let mut updated_release = false;
        if let Some(rx) = self.update_rx.as_ref() {
            match rx.try_recv() {
                Ok(status) => {
                    self.update_rx = None;
                    if matches!(status, UpdateStatus::Available { .. }) {
                        self.update_banner_dismissed = false;
                    }
                    if self.update_check_manual {
                        self.status_message = Some(match &status {
                            UpdateStatus::Available { latest, .. } => {
                                format!("Update available: rustyMTP {latest}")
                            }
                            UpdateStatus::UpToDate { latest } => {
                                format!("rustyMTP is up to date ({latest})")
                            }
                            UpdateStatus::Failed(err) => format!("Update check failed: {err}"),
                            _ => format!("rustyMTP v{CURRENT_VERSION}"),
                        });
                    }
                    self.update_status = status;
                    self.update_check_manual = false;
                    updated_release = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.update_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let events = self.worker.try_recv_all();
        if events.is_empty() {
            if updated_release {
                cx.notify();
            }
            return;
        }
        for ev in events {
            match ev {
                WorkerEvent::DevicesScanned { devices } => {
                    let count = devices.len();
                    self.discovered_devices = devices;
                    if self.connected_device_label.is_none() && self.connection_error.is_none() {
                        self.status_message = Some(if count == 0 {
                            if self.config.show_mock_device {
                                "No USB MTP devices detected — plug in Android (File Transfer) or use Mock".into()
                            } else {
                                "No USB MTP devices detected — plug in Android (File Transfer mode)".into()
                            }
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
                    let upload_target = if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id)
                    {
                        job.status = status.clone();
                        match job.retry_template.as_ref() {
                            Some(TransferRequest::Upload {
                                target_storage_id,
                                target_parent,
                                ..
                            }) => Some((*target_storage_id, *target_parent)),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    if refresh_local {
                        self.load_local_dir(false);
                    }
                    if refresh_device {
                        if let Some((sid, parent)) = upload_target {
                            self.dir_cache.invalidate(sid, parent);
                        }
                        if let Some(sid) = self.device_pane.active_storage_id {
                            self.dir_cache
                                .invalidate(sid, self.device_pane.current_device_parent());
                        }
                        self.request_device_dir(true);
                    }
                    match &status {
                        TransferStatus::Completed { bytes } => {
                            self.batch_completed_count += 1;
                            self.batch_completed_bytes =
                                self.batch_completed_bytes.saturating_add(*bytes);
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
        let has_active = self.transfers.iter().any(|j| j.status.is_active());
        if has_active {
            self.batch_had_active = true;
        } else if self.batch_had_active {
            self.batch_had_active = false;
            if self.batch_completed_count >= 3
                || self.batch_completed_bytes >= 1024 * 1024
            {
                trigger_batch_notification(format!(
                    "Finished {} transfer(s) ({})",
                    self.batch_completed_count,
                    format_size(self.batch_completed_bytes)
                ));
            }
            self.batch_completed_count = 0;
            self.batch_completed_bytes = 0;
        }
        cx.notify();
    }

    fn save_config(&self) {
        if self.persist_config {
            self.config.save();
        }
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

    pub fn navigate_local(&mut self, target: PathBuf, push_back: bool, cx: &mut Context<Self>) {
        if target == self.local_pane.local_path {
            return;
        }
        if push_back {
            let current = self.local_pane.local_path.clone();
            self.local_pane.local_back.push(current);
            self.local_pane.local_forward.clear();
        }
        self.config.last_local_path = Some(target.to_string_lossy().into_owned());
        self.local_pane.local_path = target;
        self.local_pane.selected_ids.clear();
        self.local_pane.cursor_index = None;
        self.local_pane.anchor_index = None;
        self.load_local_dir(false);
        self.save_config();
        cx.notify();
    }

    pub fn navigate_device_shortcut(&mut self, segments: Vec<String>, cx: &mut Context<Self>) {
        let Some(storage_id) = self.device_pane.active_storage_id else {
            return;
        };
        self.active_pane = PaneSide::Device;
        self.device_pane.loading = true;
        self.device_pane.loading_progress = None;
        self.device_pane.selected_ids.clear();
        self.device_pane.cursor_index = None;
        self.device_pane.anchor_index = None;
        self.worker.send(WorkerCommand::NavigateDevicePath {
            storage_id,
            segments,
        });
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
        let (next_key, next_order) = {
            let pane = self.pane_mut(side);
            if pane.sort_key == key {
                pane.sort_order = pane.sort_order.toggle();
            } else {
                pane.sort_key = key;
                pane.sort_order = SortOrder::Asc;
            }
            (pane.sort_key, pane.sort_order)
        };
        match side {
            PaneSide::Local => {
                self.config.local_sort_key = next_key;
                self.config.local_sort_order = next_order;
            }
            PaneSide::Device => {
                self.config.device_sort_key = next_key;
                self.config.device_sort_order = next_order;
            }
        }
        let cfg = self.config.clone();
        self.pane_mut(side).recompute_visible(&cfg);
        self.save_config();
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
        self.enqueue_transfers_with_options(from_side, items, None, None, self.config.conflict_policy, cx);
    }

    fn enqueue_transfers_with_options(
        &mut self,
        from_side: PaneSide,
        items: Vec<DragItem>,
        target_local_override: Option<PathBuf>,
        target_device_override: Option<Option<u32>>,
        policy: ConflictPolicy,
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

        let device_parent = target_device_override.unwrap_or_else(|| self.device_pane.current_device_parent());
        let mut device_dest_label = self.device_pane.path_string();
        if let Some(Some(override_handle)) = target_device_override {
            if let Some(folder) = self
                .device_pane
                .raw_entries
                .iter()
                .find(|e| e.handle == Some(override_handle))
            {
                let sep = if device_dest_label.ends_with('/') {
                    ""
                } else {
                    "/"
                };
                device_dest_label = format!("{device_dest_label}{sep}{}", folder.name);
            }
        }
        let local_dest_dir = target_local_override.unwrap_or_else(|| self.local_pane.local_path.clone());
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

    fn enqueue_external_uploads(
        &mut self,
        paths: &[PathBuf],
        target_parent: Option<Option<u32>>,
        cx: &mut Context<Self>,
    ) {
        let items: Vec<DragItem> = paths
            .iter()
            .filter_map(|p| {
                let meta = std::fs::metadata(p).ok()?;
                let name = p.file_name()?.to_string_lossy().into_owned();
                Some(DragItem {
                    id: p.to_string_lossy().into_owned(),
                    handle: None,
                    name,
                    is_folder: meta.is_dir(),
                    size: if meta.is_file() { meta.len() } else { 0 },
                })
            })
            .collect();
        self.enqueue_transfers_with_options(
            PaneSide::Local,
            items,
            None,
            target_parent,
            self.config.conflict_policy,
            cx,
        );
    }

    pub fn sync_selected_or_current(&mut self, side: PaneSide, cx: &mut Context<Self>) {
        let mut items = self.selected_drag_items(side);
        if items.is_empty() {
            items = self
                .pane(side)
                .visible_entries
                .iter()
                .map(|e| DragItem {
                    id: e.id.clone(),
                    handle: e.handle,
                    name: e.name.clone(),
                    is_folder: e.is_folder,
                    size: e.size,
                })
                .collect();
        }
        self.enqueue_transfers_with_options(
            side,
            items,
            None,
            None,
            ConflictPolicy::SkipIfSameSize,
            cx,
        );
    }

    pub fn toggle_queue_paused(&mut self, cx: &mut Context<Self>) {
        self.queue_paused = !self.queue_paused;
        self.worker.set_queue_paused(self.queue_paused);
        self.status_message = Some(if self.queue_paused {
            "Transfer queue paused".into()
        } else {
            "Transfer queue resumed".into()
        });
        cx.notify();
    }

    pub fn retry_transfer(&mut self, job_id: u64, cx: &mut Context<Self>) {
        let Some(idx) = self.transfers.iter().position(|j| j.id == job_id) else {
            return;
        };
        let new_id = self.next_job_id;
        let Some((req, cancel)) = self.transfers[idx].build_retry_request(new_id) else {
            return;
        };
        self.next_job_id += 1;
        self.transfers[idx].id = new_id;
        self.transfers[idx].status = TransferStatus::Queued;
        self.transfers[idx].cancel_token = cancel;
        self.worker.send(WorkerCommand::Transfer(req));
        self.status_message = Some("Retrying transfer...".into());
        cx.notify();
    }

    pub fn retry_failed_transfers(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .transfers
            .iter()
            .filter(|j| {
                matches!(
                    j.status,
                    TransferStatus::Failed { .. } | TransferStatus::Cancelled
                ) && j.retry_template.is_some()
            })
            .map(|j| j.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.retry_transfer(id, cx);
        }
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.config.show_sidebar = !self.config.show_sidebar;
        self.save_config();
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

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.config.theme = mode;
        self.save_config();
        cx.notify();
    }

    pub fn toggle_show_mock_device(&mut self, cx: &mut Context<Self>) {
        self.config.show_mock_device = !self.config.show_mock_device;
        self.save_config();
        cx.notify();
    }

    pub fn toggle_check_updates_on_startup(&mut self, cx: &mut Context<Self>) {
        self.config.check_updates_on_startup = !self.config.check_updates_on_startup;
        self.save_config();
        cx.notify();
    }

    pub fn start_update_check(&mut self, manual: bool) {
        if matches!(self.update_status, UpdateStatus::Checking) {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        self.update_check_manual = manual;
        self.update_rx = Some(check_latest_release_async());
    }

    pub fn open_available_update(&self) {
        if let UpdateStatus::Available { url, .. } = &self.update_status {
            open_release_url(url);
        }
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
            input: TextInputState::default(),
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
            input: TextInputState::with_filename_stem_selected(entry.name),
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
                let name = input.text.trim().to_owned();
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
                let new_name = input.text.trim().to_owned();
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
            let paste = if cmd && key == "v" {
                cx.read_from_clipboard().and_then(|item| item.text())
            } else {
                None
            };
            let cfg = self.config.clone();
            let action = {
                let pane = self.pane_mut(side);
                if pane.filter_active {
                    let act = pane.filter_input.handle_key_down(event, paste.as_deref());
                    if act == TextKeyAction::Edited {
                        pane.recompute_visible(&cfg);
                    }
                    act
                } else if pane.path_edit_active {
                    pane.path_edit_input.handle_key_down(event, paste.as_deref())
                } else {
                    match &mut pane.inline_prompt {
                        InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } => {
                            input.handle_key_down(event, paste.as_deref())
                        }
                        _ => TextKeyAction::Noop,
                    }
                }
            };

            match action {
                TextKeyAction::Cancel => {
                    let cfg = self.config.clone();
                    let pane = self.pane_mut(side);
                    let was_filter = pane.filter_active;
                    pane.filter_active = false;
                    pane.path_edit_active = false;
                    pane.inline_prompt = InlinePrompt::None;
                    if was_filter && !pane.filter_input.text.is_empty() {
                        pane.filter_input.clear();
                        pane.recompute_visible(&cfg);
                    }
                    cx.notify();
                }
                TextKeyAction::Submit => {
                    if self.pane(side).path_edit_active {
                        let raw = self.pane(side).path_edit_input.text.trim().to_owned();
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
                }
                TextKeyAction::Copy(text) | TextKeyAction::Cut(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    cx.notify();
                }
                TextKeyAction::Edited | TextKeyAction::Noop => {
                    cx.notify();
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
                if self.context_menu.is_some() {
                    self.context_menu = None;
                } else if self.column_menu_pos.is_some() {
                    self.column_menu_pos = None;
                } else if self.appearance_open {
                    self.appearance_open = false;
                } else {
                    let cfg = self.config.clone();
                    let pane = self.pane_mut(side);
                    if !pane.filter_input.text.is_empty() {
                        pane.filter_input.clear();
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
            "l" if cmd && side == PaneSide::Local => {
                let current = self.local_pane.local_path.to_string_lossy().into_owned();
                self.local_pane.path_edit_input.set_text(current);
                self.local_pane.path_edit_input.select_all();
                self.local_pane.path_edit_active = true;
                self.local_pane.filter_active = false;
                cx.notify();
            }
            _ => {}
        }
    }

    fn handle_select_all_action(&mut self, _: &SelectAllAction, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active_pane;
        if self.pane(side).has_active_text_input() {
            let pane = self.pane_mut(side);
            if pane.filter_active {
                pane.filter_input.select_all();
            } else if pane.path_edit_active {
                pane.path_edit_input.select_all();
            } else if let InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } =
                &mut pane.inline_prompt
            {
                input.select_all();
            }
        } else {
            self.pane_mut(side).select_all();
        }
        cx.notify();
    }

    fn handle_copy_action(&mut self, _: &CopyAction, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active_pane;
        if self.pane(side).has_active_text_input() {
            let pane = self.pane(side);
            let selected = if pane.filter_active {
                pane.filter_input.selected_text()
            } else if pane.path_edit_active {
                pane.path_edit_input.selected_text()
            } else if let InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } =
                &pane.inline_prompt
            {
                input.selected_text()
            } else {
                None
            };
            if let Some(text) = selected {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            return;
        }
        let names: Vec<String> = self
            .pane(side)
            .selected_entries()
            .into_iter()
            .map(|e| e.name.clone())
            .collect();
        if !names.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(names.join("\n")));
            self.status_message = Some(format!("Copied {} filename(s)", names.len()));
            cx.notify();
        }
    }

    fn handle_cut_action(&mut self, _: &CutAction, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active_pane;
        if self.pane(side).has_active_text_input() {
            let cfg = self.config.clone();
            let pane = self.pane_mut(side);
            let cut = if pane.filter_active {
                let c = pane.filter_input.cut_selection();
                pane.recompute_visible(&cfg);
                c
            } else if pane.path_edit_active {
                pane.path_edit_input.cut_selection()
            } else if let InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } =
                &mut pane.inline_prompt
            {
                input.cut_selection()
            } else {
                None
            };
            if let Some(text) = cut {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.notify();
            }
        }
    }

    fn handle_paste_action(&mut self, _: &PasteAction, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active_pane;
        if !self.pane(side).has_active_text_input() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let clean = text.replace(['\r', '\n'], "");
        let cfg = self.config.clone();
        let pane = self.pane_mut(side);
        if pane.filter_active {
            pane.filter_input.insert_str(&clean);
            pane.recompute_visible(&cfg);
        } else if pane.path_edit_active {
            pane.path_edit_input.insert_str(&clean);
        } else if let InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } =
            &mut pane.inline_prompt
        {
            input.insert_str(&clean);
        }
        cx.notify();
    }

    fn handle_delete_action(&mut self, _: &DeleteAction, _: &mut Window, cx: &mut Context<Self>) {
        let side = self.active_pane;
        if self.pane(side).has_active_text_input() {
            let cfg = self.config.clone();
            let pane = self.pane_mut(side);
            if pane.filter_active {
                pane.filter_input.backspace_to_start();
                pane.recompute_visible(&cfg);
            } else if pane.path_edit_active {
                pane.path_edit_input.backspace_to_start();
            } else if let InlinePrompt::NewFolder { input } | InlinePrompt::Rename { input, .. } =
                &mut pane.inline_prompt
            {
                input.backspace_to_start();
            }
            cx.notify();
            return;
        }
        self.start_delete(side, cx);
    }

    // --- Pane Rendering ---

    fn render_pane(
        &self,
        side: PaneSide,
        grid_cols: usize,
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
            .when(side == PaneSide::Device, |el| {
                el.drag_over::<ExternalPaths>(move |style, _, _, _| {
                    style.border_color(drop_accent).border_2()
                })
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.enqueue_external_uploads(&paths.0, None, cx);
                }))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    this.active_pane = side;
                    this.appearance_open = false;
                    this.column_menu_pos = None;
                    this.context_menu = None;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }),
            )
            .child(self.render_pane_header(side, is_active, theme, cx))
            .when(side == PaneSide::Device, |el| {
                el.child(self.render_device_bar(theme, cx))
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
            .when(
                side == PaneSide::Device
                    && self.connected_device_label.is_some()
                    && self.device_pane.storages.is_empty(),
                |el| el.child(self.render_lock_screen_banner(theme, cx)),
            )
            .when(pane.filter_active || !pane.filter_input.text.is_empty(), |el| {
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
            .child(self.render_pane_body(side, is_active, grid_cols, theme, cx))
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
                .flex()
                .items_center()
                .child(render_text_input(&pane.path_edit_input, "/path/to/folder", theme))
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
                                    let current =
                                        this.local_pane.local_path.to_string_lossy().into_owned();
                                    this.local_pane.path_edit_input.set_text(current);
                                    this.local_pane.path_edit_input.select_all();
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

    fn render_device_bar(
        &self,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.connected_device_label.is_none() {
            return div()
                .h(px(28.0))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .bg(theme.bg_pane_header)
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            small_action_btn("scan-usb-btn".into(), "Scan USB", true, theme)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.connection_error = None;
                                    this.connection_busy = false;
                                    this.status_message = Some("Scanning USB bus...".into());
                                    this.worker
                                        .send(WorkerCommand::ScanDevices { auto_connect: true });
                                    cx.notify();
                                })),
                        )
                        .when(self.config.show_mock_device, |el| {
                            el.child(
                                small_action_btn(
                                    "connect-mock-btn".into(),
                                    "Mock",
                                    !self.is_mock_mode,
                                    theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.worker.send(WorkerCommand::ConnectMock);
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
                .into_any_element();
        }

        let active_id = self.device_pane.active_storage_id;
        let active_info = self.device_pane.active_storage();
        let (cap_label, used_frac) = active_info
            .map(|s| {
                let used = s.max_capacity.saturating_sub(s.free_space_bytes);
                let frac = if s.max_capacity > 0 {
                    (used as f64 / s.max_capacity as f64).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                (
                    format!(
                        "{} free / {}",
                        format_size(s.free_space_bytes),
                        format_size(s.max_capacity)
                    ),
                    frac,
                )
            })
            .unwrap_or_else(|| ("No storage".into(), 0.0));

        div()
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .bg(theme.bg_pane_header)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .overflow_hidden()
                    .children(self.device_pane.storages.iter().enumerate().map(|(idx, st)| {
                        let sid = st.storage_id;
                        let selected = active_id == Some(sid);
                        div()
                            .id(SharedString::from(format!("storage-{idx}")))
                            .px_2()
                            .py(px(1.5))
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
                            .whitespace_nowrap()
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
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_2()
                    .when(active_info.is_some(), |el| {
                        el.child(
                            div()
                                .w(px(54.0))
                                .h(px(5.0))
                                .rounded(px(2.5))
                                .bg(theme.bg_input)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(used_frac))
                                        .bg(theme.accent),
                                ),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.text_muted)
                            .whitespace_nowrap()
                            .child(cap_label),
                    )
                    .child(
                        small_action_btn("disconnect-dev-btn".into(), "Disconnect", true, theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.worker.send(WorkerCommand::Disconnect);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_lock_screen_banner(
        &self,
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
            .border_color(theme.warning)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.0))
                    .text_color(theme.warning)
                    .child(
                        "Device connected with no exposed storage — unlock your phone and pick File Transfer (MTP).",
                    ),
            )
            .child(
                div()
                    .id("refresh-storages-btn")
                    .px_2()
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(theme.warning)
                    .text_color(theme.accent_text)
                    .text_size(px(11.0))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.worker.send(WorkerCommand::RefreshStorages);
                        cx.notify();
                    }))
                    .child("Refresh Storages"),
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
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_1p5()
                    .child(
                        div()
                            .id("kill-ptpcamerad-btn")
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme.warning)
                            .text_color(theme.accent_text)
                            .text_size(px(11.0))
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.connection_busy = false;
                                this.connection_error = None;
                                this.status_message = Some("Stopping ptpcamerad & reconnecting...".into());
                                this.worker.send(WorkerCommand::KillPtpCameraAndRetry);
                                cx.notify();
                            }))
                            .child("Stop ptpcamerad & Retry"),
                    )
                    .child(
                        div()
                            .id("retry-busy-usb")
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(theme.bg_badge)
                            .text_color(theme.text_primary)
                            .text_size(px(11.0))
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.bg_row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.connection_busy = false;
                                this.connection_error = None;
                                this.worker
                                    .send(WorkerCommand::ScanDevices { auto_connect: true });
                                cx.notify();
                            }))
                            .child("Retry"),
                    ),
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
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.text_muted)
                            .child("Filter:"),
                    )
                    .child(render_text_input(&pane.filter_input, "Type to filter…", theme)),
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
                        p.filter_input.clear();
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

        let mut is_danger = false;
        let prompt_content: AnyElement = match &pane.inline_prompt {
            InlinePrompt::None => return div().into_any_element(),
            InlinePrompt::NewFolder { input } => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child("New folder:"),
                )
                .child(
                    div()
                        .flex_1()
                        .max_w(px(340.0))
                        .px_2()
                        .py(px(2.5))
                        .rounded(px(4.0))
                        .bg(theme.bg_input)
                        .border_1()
                        .border_color(theme.border_focus)
                        .text_size(px(12.0))
                        .child(render_text_input(input, "Folder name", theme)),
                )
                .into_any_element(),
            InlinePrompt::Rename { input, .. } => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .text_color(theme.text_secondary)
                        .child("Rename to:"),
                )
                .child(
                    div()
                        .flex_1()
                        .max_w(px(340.0))
                        .px_2()
                        .py(px(2.5))
                        .rounded(px(4.0))
                        .bg(theme.bg_input)
                        .border_1()
                        .border_color(theme.border_focus)
                        .text_size(px(12.0))
                        .child(render_text_input(input, "New name", theme)),
                )
                .into_any_element(),
            InlinePrompt::ConfirmDelete { targets } => {
                is_danger = true;
                let label = if targets.len() == 1 {
                    format!("Delete '{}'?", targets[0].2)
                } else {
                    format!("Delete {} selected items?", targets.len())
                };
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(theme.danger)
                    .child(label)
                    .into_any_element()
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
            .child(prompt_content)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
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
        grid_cols: usize,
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
                        .child(if self.config.show_mock_device {
                            "Plug in your Android device in File Transfer (MTP) mode, or test with the Mock device."
                        } else {
                            "Plug in your Android device in File Transfer (MTP) mode."
                        }),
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
                        .when(self.config.show_mock_device, |el| {
                            el.child(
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
                            )
                        }),
                )
                .into_any_element();
        }

        let pane = self.pane(side);
        let right_click_bg = cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            this.active_pane = side;
            this.appearance_open = false;
            this.column_menu_pos = None;
            this.context_menu = Some(ContextMenuState {
                pos: ev.position,
                side,
                target: None,
            });
            window.focus(&this.focus_handle, cx);
            cx.notify();
        });

        if pane.loading && pane.visible_entries.is_empty() {
            let loading_msg = pane
                .loading_progress
                .map(|(loaded, total)| format!("Loading device directory ({loaded} / {total})..."))
                .unwrap_or_else(|| "Loading device directory...".into());
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .on_mouse_down(MouseButton::Right, right_click_bg)
                .child(loading_msg)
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
                .on_mouse_down(MouseButton::Right, right_click_bg)
                .child(if pane.filter_input.text.is_empty() {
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
            ViewMode::Grid => pane.visible_entries.len().div_ceil(grid_cols.max(1)),
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Right, right_click_bg)
            .when_some(
                (pane.loading).then_some(pane.loading_progress).flatten(),
                |el, (loaded, total)| {
                    el.child(
                        div()
                            .h(px(20.0))
                            .w_full()
                            .px_2p5()
                            .flex()
                            .items_center()
                            .bg(theme.bg_pane_header)
                            .border_b_1()
                            .border_color(theme.border)
                            .text_size(px(10.5))
                            .text_color(theme.accent)
                            .child(format!("Streaming listing: {loaded} / {total} items…")),
                    )
                },
            )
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
                                        grid_cols,
                                        is_active,
                                        &theme_copy,
                                        cx,
                                    )
                                })
                                .collect(),
                        }
                    }),
                )
                .flex_1()
                .size_full()
                .track_scroll(&scroll_handle),
            )
            .into_any_element()
    }

    fn render_status_bar(&self, theme: &ThemeColors, cx: &mut Context<Self>) -> AnyElement {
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

        let mut active_total: u64 = 0;
        let mut active_done: u64 = 0;
        let mut active_jobs = 0usize;
        for job in &self.transfers {
            if job.status.is_active() {
                active_jobs += 1;
                match job.status {
                    TransferStatus::Queued => {
                        active_total = active_total.saturating_add(job.total_bytes);
                    }
                    TransferStatus::InProgress {
                        bytes_transferred,
                        total_bytes,
                        ..
                    } => {
                        active_done = active_done.saturating_add(bytes_transferred);
                        active_total =
                            active_total.saturating_add(total_bytes.max(job.total_bytes));
                    }
                    _ => {}
                }
            }
        }
        let progress_frac = if active_total > 0 {
            (active_done as f64 / active_total as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let progress_pct = (progress_frac * 100.0).round() as u32;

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
            .when(active_jobs > 0 && !self.transfer_drawer_open, |el| {
                el.child(
                    div()
                        .id("status-progress-pill")
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_1p5()
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(theme.bg_badge)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.bg_row_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.transfer_drawer_open = true;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(64.0))
                                .h(px(5.0))
                                .rounded(px(2.5))
                                .bg(theme.bg_input)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(progress_frac))
                                        .bg(theme.accent),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(theme.text_primary)
                                .child(format!("{active_jobs} running · {progress_pct}%")),
                        ),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(theme.text_muted)
                    .child(right),
            )
            .into_any_element()
    }

    fn render_context_menu(
        &self,
        menu: &ContextMenuState,
        viewport: gpui::Size<Pixels>,
        theme: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let side = menu.side;
        let has_device = self.connected_device_label.is_some();
        let can_mutate = side == PaneSide::Local || has_device;
        let menu_w = 218.0f32;
        let est_h = if menu.target.is_some() { 260.0f32 } else { 188.0f32 };
        let max_x = (f32::from(viewport.width) - menu_w - 8.0).max(8.0);
        let max_y = (f32::from(viewport.height) - est_h - 8.0).max(8.0);
        let left = f32::from(menu.pos.x).clamp(8.0, max_x);
        let top = f32::from(menu.pos.y).clamp(8.0, max_y);

        let item_row = |id: &'static str, label: String, enabled: bool, danger: bool| {
            let mut row = div()
                .id(id)
                .px_2()
                .py(px(4.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(11.5))
                .truncate()
                .text_color(if !enabled {
                    theme.text_muted
                } else if danger {
                    theme.danger
                } else {
                    theme.text_primary
                });
            if enabled {
                row = row.cursor_pointer().hover(|s| s.bg(theme.bg_row_hover));
            }
            row.child(label)
        };

        let mut container = div()
            .id("file-context-menu")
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
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        if let Some(target) = menu.target.clone() {
            let sel_count = self.pane(side).selected_ids.len().max(1);
            let transfer_label = match side {
                PaneSide::Local => format!("Send to Device ({sel_count}) →"),
                PaneSide::Device => format!("← Copy to Mac ({sel_count})"),
            };
            let target_open = target.clone();
            let target_name = target.name.clone();
            let target_path = match side {
                PaneSide::Local => target.id.clone(),
                PaneSide::Device => {
                    let base = self.device_pane.path_string();
                    if base.ends_with('/') {
                        format!("{base}{}", target.name)
                    } else {
                        format!("{base}/{}", target.name)
                    }
                }
            };
            let reveal_path = PathBuf::from(&target.id);

            container = container
                .child(
                    item_row(
                        "ctx-open",
                        if target.is_folder {
                            "Open Folder".into()
                        } else if side == PaneSide::Local {
                            "Reveal in Finder".into()
                        } else {
                            "Download to Mac".into()
                        },
                        true,
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        this.open_entry(side, &target_open, cx);
                    })),
                )
                .child(
                    item_row("ctx-transfer", transfer_label, has_device, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            if has_device {
                                this.transfer_selected_from(side, cx);
                            }
                        }),
                    ),
                )
                .when(target.is_folder, |el| {
                    el.child(
                        item_row(
                            "ctx-sync-folder",
                            "Sync Folder (Skip Same Size)".into(),
                            has_device,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            if has_device {
                                this.sync_selected_or_current(side, cx);
                            }
                        })),
                    )
                })
                .child(div().my_1().h(px(1.0)).w_full().bg(theme.border))
                .child(
                    item_row("ctx-rename", "Rename…".into(), can_mutate, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            if can_mutate {
                                this.start_rename(side, cx);
                            }
                        }),
                    ),
                )
                .child(
                    item_row(
                        "ctx-delete",
                        format!("Delete ({sel_count})…"),
                        can_mutate,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        if can_mutate {
                            this.start_delete(side, cx);
                        }
                    })),
                )
                .child(div().my_1().h(px(1.0)).w_full().bg(theme.border))
                .child(
                    item_row("ctx-copy-name", "Copy Name".into(), true, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            cx.write_to_clipboard(ClipboardItem::new_string(target_name.clone()));
                            this.status_message = Some(format!("Copied '{}'", target_name));
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    item_row("ctx-copy-path", "Copy Path".into(), true, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            cx.write_to_clipboard(ClipboardItem::new_string(target_path.clone()));
                            this.status_message = Some("Copied path".into());
                            cx.notify();
                        }),
                    ),
                )
                .when(side == PaneSide::Local, |el| {
                    el.child(
                        item_row("ctx-reveal-finder", "Reveal in Finder".into(), true, false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.context_menu = None;
                                reveal_in_file_manager(&reveal_path);
                                cx.notify();
                            })),
                    )
                });
        } else {
            let local_dir = self.local_pane.local_path.clone();
            container = container
                .child(
                    item_row("ctx-new-folder", "New Folder…".into(), can_mutate, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            if can_mutate {
                                this.start_new_folder(side, cx);
                            }
                        }),
                    ),
                )
                .child(
                    item_row("ctx-refresh", "Refresh".into(), true, false).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.context_menu = None;
                            this.refresh_pane(side, cx);
                        },
                    )),
                )
                .child(
                    item_row("ctx-select-all", "Select All".into(), true, false).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.context_menu = None;
                            this.pane_mut(side).select_all();
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    item_row(
                        "ctx-toggle-hidden",
                        if self.config.show_hidden {
                            "Hide Dotfiles".into()
                        } else {
                            "Show Hidden Files".into()
                        },
                        true,
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.context_menu = None;
                        this.toggle_show_hidden(cx);
                    })),
                )
                .child(
                    item_row(
                        "ctx-sync-pane",
                        "Sync Current Folder (Skip Same Size)".into(),
                        has_device,
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.context_menu = None;
                        if has_device {
                            this.sync_selected_or_current(side, cx);
                        }
                    })),
                )
                .when(side == PaneSide::Local, |el| {
                    el.child(div().my_1().h(px(1.0)).w_full().bg(theme.border)).child(
                        item_row("ctx-open-finder", "Reveal Folder in Finder".into(), true, false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.context_menu = None;
                                reveal_in_file_manager(&local_dir);
                                cx.notify();
                            })),
                    )
                });
        }

        container.into_any_element()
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
        let theme = ThemeColors::for_mode_and_appearance(self.config.theme, window.appearance());
        let viewport = window.viewport_size();
        self.config.window_width = f32::from(viewport.width);
        self.config.window_height = f32::from(viewport.height);
        self.config.clamp();
        let grid_cols = compute_grid_columns(&self.config, viewport);

        let workspace: AnyElement = match self.config.pane_layout {
            PaneLayout::LocalOnly => self.render_pane(PaneSide::Local, grid_cols, &theme, cx),
            PaneLayout::DeviceOnly => self.render_pane(PaneSide::Device, grid_cols, &theme, cx),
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
                            .child(self.render_pane(left_side, grid_cols, &theme, cx)),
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
                            .child(self.render_pane(right_side, grid_cols, &theme, cx)),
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
            .on_action(cx.listener(|_, _: &CloseWindowAction, window, _| {
                window.remove_window();
            }))
            .on_action(cx.listener(|_, _: &MinimizeWindowAction, window, _| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|this, _: &NewFolderAction, _, cx| {
                this.start_new_folder(this.active_pane, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameAction, _, cx| {
                this.start_rename(this.active_pane, cx);
            }))
            .on_action(cx.listener(Self::handle_delete_action))
            .on_action(cx.listener(|this, _: &TransferSelectedAction, _, cx| {
                this.transfer_selected_from(this.active_pane, cx);
            }))
            .on_action(cx.listener(|this, _: &SyncSelectedAction, _, cx| {
                this.sync_selected_or_current(this.active_pane, cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshAction, _, cx| {
                this.refresh_pane(this.active_pane, cx);
            }))
            .on_action(cx.listener(|this, _: &FilterAction, _, cx| {
                let pane = this.pane_mut(this.active_pane);
                pane.filter_active = true;
                pane.path_edit_active = false;
                cx.notify();
            }))
            .on_action(cx.listener(Self::handle_select_all_action))
            .on_action(cx.listener(Self::handle_copy_action))
            .on_action(cx.listener(Self::handle_cut_action))
            .on_action(cx.listener(Self::handle_paste_action))
            .on_action(cx.listener(|this, _: &ToggleHiddenAction, _, cx| {
                this.toggle_show_hidden(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebarAction, _, cx| {
                this.toggle_sidebar(cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTransfersAction, _, cx| {
                this.transfer_drawer_open = !this.transfer_drawer_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleAppearanceAction, _, cx| {
                this.column_menu_pos = None;
                this.context_menu = None;
                this.appearance_open = !this.appearance_open;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleThemeAction, _, cx| {
                this.toggle_theme(cx);
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdatesAction, _, cx| {
                this.column_menu_pos = None;
                this.context_menu = None;
                this.appearance_open = true;
                this.start_update_check(true);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomInAction, _, cx| {
                this.config.zoom_in();
                this.save_config();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomOutAction, _, cx| {
                this.config.zoom_out();
                this.save_config();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ResetScaleAction, _, cx| {
                this.config.reset_scale();
                this.save_config();
                cx.notify();
            }))
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.appearance_open
                        || this.column_menu_pos.is_some()
                        || this.context_menu.is_some()
                    {
                        this.appearance_open = false;
                        this.column_menu_pos = None;
                        this.context_menu = None;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if this.dragging_split {
                    let win_w = f32::from(window.viewport_size().width).max(320.0);
                    let sidebar_w = if this.config.show_sidebar { 164.0 } else { 0.0 };
                    let avail = (win_w - sidebar_w).max(320.0);
                    let x = (f32::from(ev.position.x) - sidebar_w).max(0.0);
                    this.config.split_ratio = (x / avail).clamp(0.2, 0.8);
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
            .when_some(
                match &self.update_status {
                    UpdateStatus::Available { latest, .. } if !self.update_banner_dismissed => {
                        Some(latest.clone())
                    }
                    _ => None,
                },
                |el, latest| {
                    el.child(
                        div()
                            .w_full()
                            .px_3()
                            .py_1()
                            .bg(theme.bg_pane_header)
                            .border_b_1()
                            .border_color(theme.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_primary)
                                    .child(format!(
                                        "Update available: rustyMTP {latest} (current: v{CURRENT_VERSION})"
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .id("banner-download-update")
                                            .px_2()
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(theme.accent)
                                            .text_color(theme.accent_text)
                                            .text_size(px(11.0))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.accent_hover))
                                            .on_click(cx.listener(|this, _, _, _| {
                                                this.open_available_update();
                                            }))
                                            .child("Download ↗"),
                                    )
                                    .child(
                                        div()
                                            .id("banner-dismiss-update")
                                            .px_1p5()
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .text_size(px(11.0))
                                            .text_color(theme.text_secondary)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.bg_row_hover))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.update_banner_dismissed = true;
                                                cx.notify();
                                            }))
                                            .child("✕"),
                                    ),
                            ),
                    )
                },
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_1p5()
                    .flex()
                    .gap_1p5()
                    .when(self.config.show_sidebar, |el| {
                        el.child(render_sidebar(self, &theme, cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .child(workspace),
                    ),
            )
            .when(self.transfer_drawer_open, |el| {
                el.child(render_transfer_drawer(self, &theme, cx))
            })
            .child(self.render_status_bar(&theme, cx))
            .when(self.appearance_open, |el| {
                let max_h = (f32::from(viewport.height) - 56.0).max(260.0);
                el.child(
                    div()
                        .absolute()
                        .top(px(40.0))
                        .right(px(10.0))
                        .child(render_settings_popover(self, max_h, &theme, cx)),
                )
            })
            .when_some(self.column_menu_pos, |el, pos| {
                el.child(self.render_column_menu(pos, viewport, &theme, cx))
            })
            .when_some(self.context_menu.as_ref(), |el, menu| {
                el.child(self.render_context_menu(menu, viewport, &theme, cx))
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
    let entry_for_menu = entry.clone();
    let folder_id_drop = entry.id.clone();
    let folder_handle_drop = entry.handle;
    let is_folder = entry.is_folder;
    let tip_name: SharedString = entry.name.clone().into();
    let tip_detail: Option<SharedString> = Some(
        if entry.is_folder {
            format!("Folder · {}", entry.modified_display)
        } else {
            format!(
                "{} · {} · {}",
                size_text, entry.modified_display, entry.kind_label
            )
        }
        .into(),
    );
    let tip_theme = *theme;
    let drop_accent = theme.accent;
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
        .tooltip(move |_, cx| {
            let detail = tip_detail.clone();
            let text = tip_name.clone();
            cx.new(|_| TextTooltip {
                text,
                detail,
                theme: tip_theme,
            })
            .into()
        })
        .on_drag(drag_payload, |payload: &DragPayload, position, _, cx| {
            let p = payload.clone().with_position(position);
            cx.new(|_| p)
        })
        .when(is_folder, |el| {
            el.drag_over::<DragPayload>(move |style, payload: &DragPayload, _, _| {
                if payload.source_side != side {
                    style.bg(drop_accent.alpha(0.18))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, payload: &DragPayload, _, cx| {
                if payload.source_side != side {
                    cx.stop_propagation();
                    match side {
                        PaneSide::Local => {
                            this.enqueue_transfers_with_options(
                                payload.source_side,
                                payload.items.clone(),
                                Some(PathBuf::from(&folder_id_drop)),
                                None,
                                this.config.conflict_policy,
                                cx,
                            );
                        }
                        PaneSide::Device => {
                            this.enqueue_transfers_with_options(
                                payload.source_side,
                                payload.items.clone(),
                                None,
                                Some(folder_handle_drop),
                                this.config.conflict_policy,
                                cx,
                            );
                        }
                    }
                }
            }))
        })
        .when(is_folder && side == PaneSide::Device, |el| {
            el.drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.bg(drop_accent.alpha(0.18))
            })
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                this.enqueue_external_uploads(&paths.0, Some(folder_handle_drop), cx);
            }))
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                this.active_pane = side;
                this.appearance_open = false;
                this.column_menu_pos = None;
                this.context_menu = None;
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
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.active_pane = side;
                this.appearance_open = false;
                this.column_menu_pos = None;
                if !this.pane(side).selected_ids.contains(&entry_for_menu.id) {
                    this.pane_mut(side).select_single(idx);
                }
                this.context_menu = Some(ContextMenuState {
                    pos: ev.position,
                    side,
                    target: Some(entry_for_menu.clone()),
                });
                window.focus(&this.focus_handle, cx);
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
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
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
    grid_cols: usize,
    pane_active: bool,
    theme: &ThemeColors,
    cx: &mut Context<RustyMtpApp>,
) -> AnyElement {
    let cols = grid_cols.max(1);
    let pane = app.pane(side);
    let cfg = &app.config;
    let start = row_idx * cols;
    let icon_px = cfg.grid_icon_size;
    let font_px = cfg.font_size;
    let tile_h = (icon_px + font_px * 2.4 + 24.0).round();

    let mut tiles = Vec::with_capacity(cols);
    for col in 0..cols {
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
            let entry_for_menu = entry.clone();
            let tip_name: SharedString = entry.name.clone().into();
            let tip_detail: Option<SharedString> = Some(
                if entry.is_folder {
                    "Folder".to_owned()
                } else {
                    format!("{} · {}", format_size(entry.size), entry.kind_label)
                }
                .into(),
            );
            let tip_theme = *theme;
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
                    .tooltip(move |_, cx| {
                        let detail = tip_detail.clone();
                        let text = tip_name.clone();
                        cx.new(|_| TextTooltip {
                            text,
                            detail,
                            theme: tip_theme,
                        })
                        .into()
                    })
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
                            this.context_menu = None;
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
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.active_pane = side;
                            this.appearance_open = false;
                            this.column_menu_pos = None;
                            if !this.pane(side).selected_ids.contains(&entry_for_menu.id) {
                                this.pane_mut(side).select_single(idx);
                            }
                            this.context_menu = Some(ContextMenuState {
                                pos: ev.position,
                                side,
                                target: Some(entry_for_menu.clone()),
                            });
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        }),
                    )
                    .child(render_file_icon(entry.kind, icon_px, theme))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_middle()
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
