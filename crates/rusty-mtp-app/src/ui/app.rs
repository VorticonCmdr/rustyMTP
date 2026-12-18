use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use rune::{
    Align, ColorScheme, Cursor, Cx, DragPayload, El, GrowthSpec, Key, KeyEvent, MenuItem, Phase,
    PointerPress, PopupItem, PopupMenu, ScrollSpec, Shortcut, TextStyle, Tx, Waker, col, el, row,
    text,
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
use crate::fs_source::{FileEntry, FileKind, SortKey, SortOrder, format_size};
use crate::theme::ThemeColors;
use crate::transfer::{TransferDirection, TransferJob, TransferRequest, TransferStatus};
use crate::ui::drag::{DragItem, PaneDragData};
use crate::ui::icons::render_file_icon;
use crate::ui::pane::{DeviceCrumb, FilePaneState, InlinePrompt, PaneSide};
use crate::ui::sidebar::render_sidebar;
use crate::ui::text_input::{
    edit_with_filename_stem_selected, edit_with_text, single_line_field,
};
use crate::ui::toolbar::{render_settings_popover, render_toolbar};
use crate::ui::transfer_drawer::render_transfer_drawer;
use crate::updater::{
    CURRENT_VERSION, UpdateStatus, check_latest_release_with_wake, open_release_url,
};
use crate::worker::{DiscoveredDevice, MtpWorkerHandle, WorkerCommand, WorkerEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeCol {
    Size,
    Modified,
    Kind,
}

fn compute_grid_columns(cfg: &AppConfig, window_width: f32, pane_fraction: f32) -> usize {
    let mut avail = window_width - 24.0;
    if cfg.show_sidebar {
        avail -= 164.0;
    }
    if cfg.pane_layout == PaneLayout::Dual {
        avail *= pane_fraction.clamp(0.2, 1.0);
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

fn with_shortcut(item: MenuItem<RustyMtpApp>, accel: &str) -> MenuItem<RustyMtpApp> {
    match accel.parse::<Shortcut>() {
        Ok(shortcut) => item.key_equivalent(shortcut).keys_first(),
        Err(_) => item,
    }
}

/// Root Rune application state for `rustyMTP`.
pub struct RustyMtpApp {
    pub config: AppConfig,
    persist_config: bool,
    pub active_pane: PaneSide,
    pub local_pane: FilePaneState,
    pub device_pane: FilePaneState,

    pub worker: MtpWorkerHandle,
    waker: Option<Waker>,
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
    pub pane_drop_hover: Option<PaneSide>,
    pub folder_drop_hover: Option<(PaneSide, String)>,
    pub split_drag_start_ratio: f32,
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
    #[allow(clippy::type_complexity)]
    pub const SCENES: &'static [(&'static str, fn(&mut Self))] = &[
        ("default", |_| {}),
        ("mock-device", Self::apply_mock_scene),
        ("mock-device-light", Self::apply_mock_light_scene),
        ("mock-settings", Self::apply_mock_settings_scene),
    ];

    pub fn new(start_mock: bool, device_only: bool) -> Self {
        let mut config = AppConfig::load();
        if device_only {
            config.pane_layout = PaneLayout::DeviceOnly;
            config.show_sidebar = true;
        }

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

        let mut app = Self {
            config,
            persist_config: !device_only,
            active_pane: if device_only {
                PaneSide::Device
            } else {
                PaneSide::Local
            },
            local_pane,
            device_pane,
            worker,
            waker: None,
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
            pane_drop_hover: None,
            folder_drop_hover: None,
            split_drag_start_ratio: 0.5,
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

    pub fn setup(s: &mut Self, waker: Waker) {
        let worker_wake = Arc::clone(&waker);
        s.worker.set_waker(move || worker_wake());
        s.waker = Some(waker);
    }

    pub fn poll(s: &mut Self, _t: f64, _tx: &mut Tx) -> bool {
        s.drain_worker_events()
    }

    pub fn on_placement(s: &mut Self, placement: rune::WindowPlacement, _tx: &mut Tx) -> bool {
        let scale = (placement.scale as f32).max(1.0);
        let w = (placement.content_size.0 as f32 / scale).clamp(680.0, 3840.0);
        let h = (placement.content_size.1 as f32 / scale).clamp(440.0, 2160.0);
        if (s.config.window_width - w).abs() > 1.0 || (s.config.window_height - h).abs() > 1.0 {
            s.config.window_width = w;
            s.config.window_height = h;
            s.save_config();
        }
        false
    }

    pub fn on_quit(s: &mut Self, _tx: &mut Tx) {
        s.save_config();
    }

    pub fn native_menu_items() -> Vec<MenuItem<Self>> {
        vec![
            with_shortcut(
                MenuItem::new("Settings…", |s: &mut Self, _: &mut Tx| {
                    s.appearance_open = !s.appearance_open;
                })
                .id("app-settings"),
                "mod+,",
            ),
            MenuItem::new("Check for Updates…", |s: &mut Self, _: &mut Tx| {
                s.appearance_open = true;
                s.start_update_check(true);
            })
            .id("app-check-updates"),
            with_shortcut(
                MenuItem::new("Cycle Theme (Auto/Dark/Light)", |s: &mut Self, tx: &mut Tx| {
                    s.toggle_theme(Some(tx));
                })
                .id("app-cycle-theme"),
                "mod+shift+t",
            ),
            with_shortcut(
                MenuItem::new("New Folder", |s: &mut Self, tx: &mut Tx| {
                    s.start_new_folder(s.active_pane, Some(tx));
                })
                .id("file-new-folder")
                .menu("File"),
                "mod+n",
            ),
            with_shortcut(
                MenuItem::new("Rename", |s: &mut Self, tx: &mut Tx| {
                    if tx.text_focused() {
                        return;
                    }
                    s.start_rename(s.active_pane, Some(tx));
                })
                .id("file-rename")
                .menu("File"),
                "f2",
            ),
            with_shortcut(
                MenuItem::new("Delete", |s: &mut Self, tx: &mut Tx| {
                    if tx.text_focused() {
                        return;
                    }
                    s.start_delete(s.active_pane);
                })
                .id("file-delete")
                .menu("File"),
                "mod+backspace",
            ),
            MenuItem::separator().menu("File"),
            with_shortcut(
                MenuItem::new("Transfer Selected", |s: &mut Self, _: &mut Tx| {
                    s.transfer_selected_from(s.active_pane);
                })
                .id("file-transfer")
                .menu("File"),
                "f5",
            ),
            with_shortcut(
                MenuItem::new(
                    "Sync Folder (Skip Same Size)",
                    |s: &mut Self, _: &mut Tx| {
                        s.sync_selected_or_current(s.active_pane);
                    },
                )
                .id("file-sync")
                .menu("File"),
                "mod+shift+s",
            ),
            MenuItem::separator().menu("File"),
            with_shortcut(
                MenuItem::new("Refresh", |s: &mut Self, _: &mut Tx| {
                    s.refresh_pane(s.active_pane);
                })
                .id("file-refresh")
                .menu("File"),
                "mod+r",
            ),
            with_shortcut(
                MenuItem::new("Filter Current Pane", |s: &mut Self, tx: &mut Tx| {
                    s.open_filter(s.active_pane, Some(tx));
                })
                .id("edit-filter")
                .menu("Edit"),
                "mod+f",
            ),
            with_shortcut(
                MenuItem::new("Toggle Places Sidebar", |s: &mut Self, _: &mut Tx| {
                    s.toggle_sidebar();
                })
                .id("view-sidebar")
                .menu("View"),
                "mod+b",
            ),
            with_shortcut(
                MenuItem::new("Toggle Hidden Files", |s: &mut Self, _: &mut Tx| {
                    s.toggle_show_hidden();
                })
                .id("view-hidden")
                .menu("View"),
                "mod+.",
            ),
            with_shortcut(
                MenuItem::new("Toggle Transfer Queue", |s: &mut Self, _: &mut Tx| {
                    s.transfer_drawer_open = !s.transfer_drawer_open;
                })
                .id("view-transfers")
                .menu("View"),
                "mod+t",
            ),
            MenuItem::separator().menu("View"),
            with_shortcut(
                MenuItem::new("Zoom In", |s: &mut Self, _: &mut Tx| {
                    s.config.zoom_in();
                    s.save_config();
                })
                .id("view-zoom-in")
                .menu("View"),
                "mod+=",
            ),
            with_shortcut(
                MenuItem::new("Zoom Out", |s: &mut Self, _: &mut Tx| {
                    s.config.zoom_out();
                    s.save_config();
                })
                .id("view-zoom-out")
                .menu("View"),
                "mod+-",
            ),
            with_shortcut(
                MenuItem::new("Reset Scale", |s: &mut Self, _: &mut Tx| {
                    s.reset_scale();
                })
                .id("view-reset-scale")
                .menu("View"),
                "mod+0",
            ),
        ]
    }

    pub fn apply_mock_scene(s: &mut Self) {
        s.persist_config = false;
        s.config.theme = ThemeMode::Dark;
        s.config.pane_layout = PaneLayout::Dual;
        s.config.show_sidebar = true;
        s.config.show_mock_device = true;
        s.connected_device_label = Some("Mock Pixel 9 Pro (MTP)".into());
        s.is_mock_mode = true;
        s.connection_busy = false;
        s.connection_error = None;
        s.device_pane.storages = vec![rusty_mtp::StorageInfo {
            storage_id: 0x0001_0001,
            storage_type: 3,
            filesystem_type: 2,
            access_capability: 0,
            max_capacity: 128_000_000_000,
            free_space_bytes: 54_200_000_000,
            free_space_objects: 0,
            description: "Internal shared storage".into(),
            volume_label: "Internal".into(),
        }];
        s.device_pane.active_storage_id = Some(0x0001_0001);
        s.device_pane.device_path.clear();
        s.device_pane.loading = false;
        s.device_pane.loading_progress = None;
        s.device_pane.raw_entries = vec![
            FileEntry {
                id: "100".into(),
                handle: Some(100),
                name: "DCIM".into(),
                is_folder: true,
                is_hidden: false,
                size: 0,
                modified: Some(1_760_000_000),
                modified_display: "2026-10-12 09:30".into(),
                kind: FileKind::Folder,
                kind_label: "Folder".into(),
            },
            FileEntry {
                id: "101".into(),
                handle: Some(101),
                name: "Download".into(),
                is_folder: true,
                is_hidden: false,
                size: 0,
                modified: Some(1_760_100_000),
                modified_display: "2026-10-14 18:12".into(),
                kind: FileKind::Folder,
                kind_label: "Folder".into(),
            },
            FileEntry {
                id: "102".into(),
                handle: Some(102),
                name: "Pictures".into(),
                is_folder: true,
                is_hidden: false,
                size: 0,
                modified: Some(1_760_200_000),
                modified_display: "2026-10-15 11:04".into(),
                kind: FileKind::Folder,
                kind_label: "Folder".into(),
            },
            FileEntry {
                id: "103".into(),
                handle: Some(103),
                name: "Documents".into(),
                is_folder: true,
                is_hidden: false,
                size: 0,
                modified: Some(1_760_250_000),
                modified_display: "2026-10-16 08:45".into(),
                kind: FileKind::Folder,
                kind_label: "Folder".into(),
            },
            FileEntry {
                id: "200".into(),
                handle: Some(200),
                name: "PXL_20261218_mountain_sunrise_panorama_ultra_wide_hdr_edition.jpg".into(),
                is_folder: false,
                is_hidden: false,
                size: 8_420_112,
                modified: Some(1_765_900_000),
                modified_display: "2026-12-17 07:15".into(),
                kind: FileKind::Image,
                kind_label: "JPEG Image".into(),
            },
            FileEntry {
                id: "201".into(),
                handle: Some(201),
                name: "field_recording_studio_session.flac".into(),
                is_folder: false,
                is_hidden: false,
                size: 32_514_000,
                modified: Some(1_765_910_000),
                modified_display: "2026-12-17 10:02".into(),
                kind: FileKind::Audio,
                kind_label: "FLAC Audio".into(),
            },
            FileEntry {
                id: "202".into(),
                handle: Some(202),
                name: "backup_archive_2026.zip".into(),
                is_folder: false,
                is_hidden: false,
                size: 145_800_000,
                modified: Some(1_765_920_000),
                modified_display: "2026-12-17 14:20".into(),
                kind: FileKind::Archive,
                kind_label: "ZIP Archive".into(),
            },
        ];
        s.device_pane.recompute_visible(&s.config);

        s.local_pane.local_path = PathBuf::from("/Users/demo/Transfer");
        s.local_pane.error = None;
        s.local_pane.raw_entries = vec![
            FileEntry {
                id: "/Users/demo/Transfer/CameraBackups".into(),
                handle: None,
                name: "CameraBackups".into(),
                is_folder: true,
                is_hidden: false,
                size: 0,
                modified: Some(1_765_800_000),
                modified_display: "2026-12-16 19:00".into(),
                kind: FileKind::Folder,
                kind_label: "Folder".into(),
            },
            FileEntry {
                id: "/Users/demo/Transfer/TripPhotos".into(),
                handle: None,
                name: "TripPhotos".into(),
                is_folder: true,
                is_hidden: false,
                size: 0,
                modified: Some(1_765_850_000),
                modified_display: "2026-12-17 08:30".into(),
                kind: FileKind::Folder,
                kind_label: "Folder".into(),
            },
            FileEntry {
                id: "/Users/demo/Transfer/notes.md".into(),
                handle: None,
                name: "notes.md".into(),
                is_folder: false,
                is_hidden: false,
                size: 4_820,
                modified: Some(1_765_930_000),
                modified_display: "2026-12-18 09:10".into(),
                kind: FileKind::Document,
                kind_label: "Markdown".into(),
            },
            FileEntry {
                id: "/Users/demo/Transfer/podcast_episode_12.mp3".into(),
                handle: None,
                name: "podcast_episode_12.mp3".into(),
                is_folder: false,
                is_hidden: false,
                size: 48_240_000,
                modified: Some(1_765_932_000),
                modified_display: "2026-12-18 09:45".into(),
                kind: FileKind::Audio,
                kind_label: "MP3 Audio".into(),
            },
            FileEntry {
                id: "/Users/demo/Transfer/presentation_slides.pdf".into(),
                handle: None,
                name: "presentation_slides.pdf".into(),
                is_folder: false,
                is_hidden: false,
                size: 12_450_000,
                modified: Some(1_765_935_000),
                modified_display: "2026-12-18 10:15".into(),
                kind: FileKind::Document,
                kind_label: "PDF Document".into(),
            },
            FileEntry {
                id: "/Users/demo/Transfer/trip_highlights_4k.mp4".into(),
                handle: None,
                name: "trip_highlights_4k.mp4".into(),
                is_folder: false,
                is_hidden: false,
                size: 412_300_000,
                modified: Some(1_765_940_000),
                modified_display: "2026-12-18 11:40".into(),
                kind: FileKind::Video,
                kind_label: "MP4 Video".into(),
            },
        ];
        s.local_pane.recompute_visible(&s.config);
        s.local_pane.select_single(0);
        s.status_message = Some("Connected: Mock Pixel 9 Pro (MTP)".into());
    }

    pub fn apply_mock_light_scene(s: &mut Self) {
        Self::apply_mock_scene(s);
        s.config.theme = ThemeMode::Light;
    }

    pub fn apply_mock_settings_scene(s: &mut Self) {
        Self::apply_mock_scene(s);
        s.appearance_open = true;
    }

    fn drain_worker_events(&mut self) -> bool {
        let mut changed = false;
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
                    changed = true;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.update_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let events = self.worker.try_recv_all();
        if events.is_empty() {
            return changed;
        }
        changed = true;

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
                    let upload_target =
                        if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id) {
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
            if self.batch_completed_count >= 3 || self.batch_completed_bytes >= 1024 * 1024 {
                trigger_batch_notification(format!(
                    "Finished {} transfer(s) ({})",
                    self.batch_completed_count,
                    format_size(self.batch_completed_bytes)
                ));
            }
            self.batch_completed_count = 0;
            self.batch_completed_bytes = 0;
        }
        changed
    }

    pub fn save_config(&self) {
        if self.persist_config {
            self.config.save();
        }
    }

    pub fn pane(&self, side: PaneSide) -> &FilePaneState {
        match side {
            PaneSide::Local => &self.local_pane,
            PaneSide::Device => &self.device_pane,
        }
    }

    pub fn pane_mut(&mut self, side: PaneSide) -> &mut FilePaneState {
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

    pub fn refresh_pane(&mut self, side: PaneSide) {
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
    }

    pub fn refresh_both_panes(&mut self) {
        self.load_local_dir(false);
        if self.connected_device_label.is_some() {
            self.request_device_dir(true);
        } else {
            self.worker
                .send(WorkerCommand::ScanDevices { auto_connect: true });
        }
        self.status_message = Some("Refreshed".into());
    }

    pub fn navigate_local(&mut self, target: PathBuf, push_back: bool, tx: &mut Tx) {
        if target == self.local_pane.local_path {
            return;
        }
        self.active_pane = PaneSide::Local;
        self.local_pane.path_edit_active = false;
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
        let _ = tx;
    }

    pub fn navigate_device_shortcut(&mut self, segments: Vec<String>) {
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
    }

    fn navigate_device(&mut self, new_path: Vec<DeviceCrumb>, push_back: bool) {
        self.active_pane = PaneSide::Device;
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
    }

    fn select_storage(&mut self, storage_id: u32) {
        if self.device_pane.active_storage_id == Some(storage_id) {
            return;
        }
        self.device_pane.active_storage_id = Some(storage_id);
        self.device_pane.device_path.clear();
        self.device_pane.device_back.clear();
        self.device_pane.device_forward.clear();
        self.device_pane.selected_ids.clear();
        self.request_device_dir(false);
    }

    fn go_back(&mut self, side: PaneSide, tx: &mut Tx) {
        match side {
            PaneSide::Local => {
                if let Some(prev) = self.local_pane.local_back.pop() {
                    let cur = self.local_pane.local_path.clone();
                    self.local_pane.local_forward.push(cur);
                    self.navigate_local(prev, false, tx);
                }
            }
            PaneSide::Device => {
                if let Some(prev) = self.device_pane.device_back.pop() {
                    let cur = self.device_pane.device_path.clone();
                    self.device_pane.device_forward.push(cur);
                    self.navigate_device(prev, false);
                }
            }
        }
    }

    fn go_forward(&mut self, side: PaneSide, tx: &mut Tx) {
        match side {
            PaneSide::Local => {
                if let Some(next) = self.local_pane.local_forward.pop() {
                    let cur = self.local_pane.local_path.clone();
                    self.local_pane.local_back.push(cur);
                    self.navigate_local(next, false, tx);
                }
            }
            PaneSide::Device => {
                if let Some(next) = self.device_pane.device_forward.pop() {
                    let cur = self.device_pane.device_path.clone();
                    self.device_pane.device_back.push(cur);
                    self.navigate_device(next, false);
                }
            }
        }
    }

    fn go_up(&mut self, side: PaneSide, tx: &mut Tx) {
        match side {
            PaneSide::Local => {
                if let Some(parent) = self.local_pane.local_path.parent().map(PathBuf::from) {
                    self.navigate_local(parent, true, tx);
                }
            }
            PaneSide::Device => {
                if !self.device_pane.device_path.is_empty() {
                    let mut next = self.device_pane.device_path.clone();
                    next.pop();
                    self.navigate_device(next, true);
                }
            }
        }
    }

    fn open_entry(&mut self, side: PaneSide, entry: &FileEntry, tx: &mut Tx) {
        match side {
            PaneSide::Local => {
                let path = PathBuf::from(&entry.id);
                if entry.is_folder {
                    self.navigate_local(path, true, tx);
                } else {
                    if tx.reveal_path(&path).is_err() {
                        reveal_in_file_manager(&path);
                    }
                    self.status_message = Some(format!("Revealed '{}' in Finder", entry.name));
                }
            }
            PaneSide::Device => {
                if entry.is_folder {
                    let mut next = self.device_pane.device_path.clone();
                    next.push(DeviceCrumb {
                        name: entry.name.clone(),
                        handle: entry.handle,
                    });
                    self.navigate_device(next, true);
                } else {
                    let item = DragItem {
                        id: entry.id.clone(),
                        handle: entry.handle,
                        name: entry.name.clone(),
                        is_folder: entry.is_folder,
                        size: entry.size,
                    };
                    self.enqueue_transfers(PaneSide::Device, vec![item]);
                }
            }
        }
    }

    fn open_entry_by_id(&mut self, side: PaneSide, id: &str, tx: &mut Tx) {
        let entry = self
            .pane(side)
            .visible_entries
            .iter()
            .find(|e| e.id == id)
            .cloned();
        if let Some(entry) = entry {
            self.open_entry(side, &entry, tx);
        }
    }

    fn open_cursor_entry(&mut self, side: PaneSide, tx: &mut Tx) {
        let entry = {
            let pane = self.pane(side);
            pane.cursor_index
                .and_then(|idx| pane.visible_entries.get(idx))
                .cloned()
        };
        if let Some(entry) = entry {
            self.open_entry(side, &entry, tx);
        }
    }

    fn set_sort(&mut self, side: PaneSide, key: SortKey) {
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

    pub fn drag_payload_for(&self, side: PaneSide, id: &str) -> Option<DragPayload> {
        let pane = self.pane(side);
        let clicked = pane.visible_entries.iter().find(|e| e.id == id)?;
        let items = if pane.selected_ids.contains(&clicked.id) {
            self.selected_drag_items(side)
        } else {
            vec![DragItem {
                id: clicked.id.clone(),
                handle: clicked.handle,
                name: clicked.name.clone(),
                is_folder: clicked.is_folder,
                size: clicked.size,
            }]
        };
        if items.is_empty() {
            return None;
        }
        Some(DragPayload::new(PaneDragData {
            source_side: side,
            items,
        }))
    }

    pub fn transfer_selected_from(&mut self, from_side: PaneSide) {
        let items = self.selected_drag_items(from_side);
        if !items.is_empty() {
            self.enqueue_transfers(from_side, items);
        }
    }

    fn enqueue_transfers(&mut self, from_side: PaneSide, items: Vec<DragItem>) {
        self.enqueue_transfers_with_options(
            from_side,
            items,
            None,
            None,
            self.config.conflict_policy,
        );
    }

    fn enqueue_transfers_with_options(
        &mut self,
        from_side: PaneSide,
        items: Vec<DragItem>,
        target_local_override: Option<PathBuf>,
        target_device_override: Option<Option<u32>>,
        policy: ConflictPolicy,
    ) {
        if items.is_empty() {
            return;
        }
        let Some(storage_id) = self.device_pane.active_storage_id else {
            self.status_message = Some("Connect an MTP device first to transfer files".into());
            return;
        };

        let device_parent =
            target_device_override.unwrap_or_else(|| self.device_pane.current_device_parent());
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
        let local_dest_dir =
            target_local_override.unwrap_or_else(|| self.local_pane.local_path.clone());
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
    }

    fn enqueue_external_uploads(
        &mut self,
        paths: &[PathBuf],
        target_parent: Option<Option<u32>>,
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
        );
    }

    pub fn sync_selected_or_current(&mut self, side: PaneSide) {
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
        );
    }

    pub fn toggle_queue_paused(&mut self) {
        self.queue_paused = !self.queue_paused;
        self.worker.set_queue_paused(self.queue_paused);
        self.status_message = Some(if self.queue_paused {
            "Transfer queue paused".into()
        } else {
            "Transfer queue resumed".into()
        });
    }

    pub fn retry_transfer(&mut self, job_id: u64) {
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
    }

    pub fn retry_failed_transfers(&mut self) {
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
        for id in ids {
            self.retry_transfer(id);
        }
    }

    pub fn toggle_sidebar(&mut self) {
        self.config.show_sidebar = !self.config.show_sidebar;
        self.save_config();
    }

    pub fn cancel_transfer(&mut self, job_id: u64) {
        if let Some(job) = self.transfers.iter_mut().find(|j| j.id == job_id) {
            job.cancel_token.cancel();
            if matches!(job.status, TransferStatus::Queued) {
                job.status = TransferStatus::Cancelled;
            }
        }
    }

    pub fn clear_finished_transfers(&mut self) {
        self.transfers.retain(|j| j.status.is_active());
    }

    pub fn set_conflict_policy(&mut self, policy: ConflictPolicy) {
        self.config.conflict_policy = policy;
        self.save_config();
    }

    // --- Toolbar & settings actions ---

    pub fn set_pane_layout(&mut self, layout: PaneLayout) {
        self.config.pane_layout = layout;
        match layout {
            PaneLayout::LocalOnly => self.active_pane = PaneSide::Local,
            PaneLayout::DeviceOnly => self.active_pane = PaneSide::Device,
            PaneLayout::Dual => {}
        }
        self.save_config();
    }

    pub fn toggle_swap_panes(&mut self) {
        self.config.swapped = !self.config.swapped;
        self.save_config();
    }

    pub fn set_view_mode(&mut self, mode: ViewMode) {
        self.config.view_mode = mode;
        self.save_config();
    }

    pub fn toggle_show_hidden(&mut self) {
        self.config.show_hidden = !self.config.show_hidden;
        let cfg = self.config.clone();
        self.local_pane.recompute_visible(&cfg);
        self.device_pane.recompute_visible(&cfg);
        self.save_config();
    }

    pub fn toggle_theme(&mut self, tx: Option<&mut Tx>) {
        let next = match self.config.theme {
            ThemeMode::System => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::System,
        };
        self.set_theme_mode(next);
        if let Some(tx) = tx {
            tx.set_color_scheme(match next {
                ThemeMode::System => ColorScheme::System,
                ThemeMode::Dark => ColorScheme::Dark,
                ThemeMode::Light => ColorScheme::Light,
            });
        }
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.config.theme = mode;
        self.save_config();
    }

    pub fn toggle_show_mock_device(&mut self) {
        self.config.show_mock_device = !self.config.show_mock_device;
        self.save_config();
    }

    pub fn toggle_check_updates_on_startup(&mut self) {
        self.config.check_updates_on_startup = !self.config.check_updates_on_startup;
        self.save_config();
    }

    pub fn start_update_check(&mut self, manual: bool) {
        if matches!(self.update_status, UpdateStatus::Checking) {
            return;
        }
        self.update_status = UpdateStatus::Checking;
        self.update_check_manual = manual;
        self.update_rx = Some(check_latest_release_with_wake(self.waker.clone()));
    }

    pub fn open_available_update(&self, tx: &mut Tx) {
        if let UpdateStatus::Available { url, .. } = &self.update_status {
            if tx.open_url(url).is_err() {
                open_release_url(url);
            }
        }
    }

    pub fn apply_density_preset(&mut self, preset: DensityPreset) {
        self.config.apply_preset(preset);
        self.save_config();
    }

    pub fn adjust_font_size(&mut self, delta: f32) {
        self.config.font_size += delta;
        self.config.clamp();
        self.save_config();
    }

    pub fn adjust_list_icon_size(&mut self, delta: f32) {
        self.config.list_icon_size += delta;
        self.config.clamp();
        self.save_config();
    }

    pub fn adjust_grid_icon_size(&mut self, delta: f32) {
        self.config.grid_icon_size += delta;
        self.config.clamp();
        self.save_config();
    }

    pub fn reset_scale(&mut self) {
        self.config.reset_scale();
        self.save_config();
    }

    pub fn toggle_col_size(&mut self) {
        self.config.columns.size = !self.config.columns.size;
        self.save_config();
    }

    pub fn toggle_col_modified(&mut self) {
        self.config.columns.modified = !self.config.columns.modified;
        self.save_config();
    }

    pub fn toggle_col_kind(&mut self) {
        self.config.columns.kind = !self.config.columns.kind;
        self.save_config();
    }

    pub fn reset_column_widths(&mut self) {
        self.config.column_widths = ColumnWidths::default();
        self.save_config();
    }

    pub fn toggle_folders_first(&mut self) {
        self.config.folders_first = !self.config.folders_first;
        let cfg = self.config.clone();
        self.local_pane.recompute_visible(&cfg);
        self.device_pane.recompute_visible(&cfg);
        self.save_config();
    }

    pub fn toggle_mono_numbers(&mut self) {
        self.config.mono_numbers = !self.config.mono_numbers;
        self.save_config();
    }

    // --- Inline prompts & mutations ---

    fn input_key(side: PaneSide, suffix: &'static str) -> &'static str {
        match (side, suffix) {
            (PaneSide::Local, "filter") => "loc-filter-input",
            (PaneSide::Device, "filter") => "dev-filter-input",
            (PaneSide::Local, "path") => "loc-path-input",
            (PaneSide::Local, "mkdir") => "loc-mkdir-input",
            (PaneSide::Device, "mkdir") => "dev-mkdir-input",
            (PaneSide::Local, "rename") => "loc-rename-input",
            (PaneSide::Device, "rename") => "dev-rename-input",
            _ => "path-input",
        }
    }

    fn open_filter(&mut self, side: PaneSide, tx: Option<&mut Tx>) {
        self.active_pane = side;
        let pane = self.pane_mut(side);
        pane.filter_active = true;
        pane.path_edit_active = false;
        if let Some(tx) = tx {
            tx.focus_when_shown(Self::input_key(side, "filter"), true);
        }
    }

    fn start_new_folder(&mut self, side: PaneSide, tx: Option<&mut Tx>) {
        self.active_pane = side;
        if side == PaneSide::Device && self.connected_device_label.is_none() {
            return;
        }
        let pane = self.pane_mut(side);
        pane.filter_active = false;
        pane.path_edit_active = false;
        pane.inline_prompt = InlinePrompt::NewFolder {
            input: edit_with_text("", false),
        };
        if let Some(tx) = tx {
            tx.focus_when_shown(Self::input_key(side, "mkdir"), true);
        }
    }

    fn start_rename(&mut self, side: PaneSide, tx: Option<&mut Tx>) {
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
            input: edit_with_filename_stem_selected(entry.name),
        };
        if let Some(tx) = tx {
            tx.focus_when_shown(Self::input_key(side, "rename"), true);
        }
    }

    fn start_delete(&mut self, side: PaneSide) {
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
    }

    fn confirm_inline_prompt(&mut self, side: PaneSide, tx: Option<&mut Tx>) {
        let prompt = std::mem::take(&mut self.pane_mut(side).inline_prompt);
        if let Some(tx) = tx {
            tx.blur();
        }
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
                    PaneSide::Local => match rename_local_entry(&PathBuf::from(&target_id), &new_name) {
                        Ok(_) => {
                            self.status_message = Some(format!("Renamed to '{new_name}'"));
                            self.load_local_dir(false);
                        }
                        Err(err) => self.local_pane.error = Some(err),
                    },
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
                }
            },
        }
    }

    fn cancel_inline_prompt(&mut self, side: PaneSide, tx: Option<&mut Tx>) {
        self.pane_mut(side).inline_prompt = InlinePrompt::None;
        if let Some(tx) = tx {
            tx.blur();
        }
    }

    fn submit_local_path_edit(&mut self, tx: &mut Tx) {
        let raw = self.local_pane.path_edit_input.text.trim().to_owned();
        self.local_pane.path_edit_active = false;
        tx.blur();
        if raw.is_empty() {
            return;
        }
        let target = PathBuf::from(&raw);
        if target.is_dir() {
            self.navigate_local(target, true, tx);
        } else {
            self.local_pane.error = Some(format!("Directory not found: {raw}"));
        }
    }

    fn cancel_active_text_inputs(&mut self, side: PaneSide, tx: &mut Tx) {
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
        tx.blur();
    }

    pub fn pane_width_fraction(&self, side: PaneSide) -> f32 {
        match self.config.pane_layout {
            PaneLayout::LocalOnly | PaneLayout::DeviceOnly => 1.0,
            PaneLayout::Dual => {
                let left_ratio = self.config.split_ratio.clamp(0.2, 0.8);
                let is_left = (side == PaneSide::Local && !self.config.swapped)
                    || (side == PaneSide::Device && self.config.swapped);
                if is_left {
                    left_ratio
                } else {
                    (1.0 - left_ratio).max(0.2)
                }
            }
        }
    }

    pub fn on_key(s: &mut Self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let side = s.active_pane;
        let cmd = ev.mods.cmd;
        let shift = ev.mods.shift;
        let alt = ev.mods.alt;

        if ev.key == Key::Escape
            && (s.local_pane.has_active_text_input() || s.device_pane.has_active_text_input())
        {
            if s.local_pane.has_active_text_input() {
                s.cancel_active_text_inputs(PaneSide::Local, tx);
            }
            if s.device_pane.has_active_text_input() {
                s.cancel_active_text_inputs(PaneSide::Device, tx);
            }
            return true;
        }

        if tx.text_focused() {
            return false;
        }

        if matches!(s.pane(side).inline_prompt, InlinePrompt::ConfirmDelete { .. }) {
            match ev.key {
                Key::Enter => {
                    s.confirm_inline_prompt(side, Some(tx));
                    return true;
                }
                Key::Escape => {
                    s.cancel_inline_prompt(side, Some(tx));
                    return true;
                }
                _ => return false,
            }
        }

        match &ev.key {
            Key::Command('q') => {
                tx.quit();
                true
            }
            Key::Command('w') => {
                tx.close_window();
                true
            }
            Key::Escape => {
                if s.appearance_open {
                    s.appearance_open = false;
                } else {
                    let cfg = s.config.clone();
                    let pane = s.pane_mut(side);
                    if !pane.filter_input.text.is_empty() {
                        pane.filter_input.clear();
                        pane.recompute_visible(&cfg);
                    } else {
                        pane.clear_selection();
                    }
                }
                true
            }
            Key::Tab => {
                if s.config.pane_layout == PaneLayout::Dual {
                    s.active_pane = match s.active_pane {
                        PaneSide::Local => PaneSide::Device,
                        PaneSide::Device => PaneSide::Local,
                    };
                    true
                } else {
                    false
                }
            }
            Key::Function(5) => {
                s.transfer_selected_from(side);
                true
            }
            Key::Function(2) => {
                s.start_rename(side, Some(tx));
                true
            }
            Key::Up if cmd => {
                s.go_up(side, tx);
                true
            }
            Key::Left if s.config.view_mode == ViewMode::Grid => {
                if let Some(row_key) = s.pane_mut(side).move_cursor(-1, shift) {
                    tx.scroll_into_view(row_key);
                }
                true
            }
            Key::Right if s.config.view_mode == ViewMode::Grid => {
                if let Some(row_key) = s.pane_mut(side).move_cursor(1, shift) {
                    tx.scroll_into_view(row_key);
                }
                true
            }
            Key::Up => {
                let step = match s.config.view_mode {
                    ViewMode::List => -1,
                    ViewMode::Grid => -(compute_grid_columns(
                        &s.config,
                        s.config.window_width,
                        s.pane_width_fraction(side),
                    ) as isize),
                };
                if let Some(row_key) = s.pane_mut(side).move_cursor(step, shift) {
                    tx.scroll_into_view(row_key);
                }
                true
            }
            Key::Down => {
                let step = match s.config.view_mode {
                    ViewMode::List => 1,
                    ViewMode::Grid => compute_grid_columns(
                        &s.config,
                        s.config.window_width,
                        s.pane_width_fraction(side),
                    ) as isize,
                };
                if let Some(row_key) = s.pane_mut(side).move_cursor(step, shift) {
                    tx.scroll_into_view(row_key);
                }
                true
            }
            Key::Enter => {
                s.open_cursor_entry(side, tx);
                true
            }
            Key::Backspace if cmd => {
                s.start_delete(side);
                true
            }
            Key::Backspace => {
                s.go_up(side, tx);
                true
            }
            Key::Command('[') => {
                s.go_back(side, tx);
                true
            }
            Key::Command(']') => {
                s.go_forward(side, tx);
                true
            }
            Key::Command('l') if side == PaneSide::Local => {
                let current = s.local_pane.local_path.to_string_lossy().into_owned();
                s.local_pane.path_edit_input = edit_with_text(current, true);
                s.local_pane.path_edit_active = true;
                s.local_pane.filter_active = false;
                tx.focus_when_shown(Self::input_key(PaneSide::Local, "path"), true);
                true
            }
            Key::Command('f') => {
                s.open_filter(side, Some(tx));
                true
            }
            Key::Command('n') => {
                s.start_new_folder(side, Some(tx));
                true
            }
            Key::Command('c') if shift => {
                s.transfer_selected_from(side);
                true
            }
            Key::Command('s') if shift => {
                s.sync_selected_or_current(side);
                true
            }
            Key::Command('c') => {
                let names: Vec<String> = s
                    .pane(side)
                    .selected_entries()
                    .into_iter()
                    .map(|e| e.name.clone())
                    .collect();
                if !names.is_empty() {
                    tx.copy(names.join("\n"));
                    s.status_message = Some(format!("Copied {} filename(s)", names.len()));
                    true
                } else {
                    false
                }
            }
            Key::Command('a') => {
                s.pane_mut(side).select_all();
                true
            }
            Key::Command('r') => {
                s.refresh_pane(side);
                true
            }
            Key::Command('.') => {
                s.toggle_show_hidden();
                true
            }
            Key::Command('b') => {
                s.toggle_sidebar();
                true
            }
            Key::Command('s') if alt => {
                s.toggle_sidebar();
                true
            }
            Key::Command('t') if shift => {
                s.toggle_theme(Some(tx));
                true
            }
            Key::Command('t') => {
                s.transfer_drawer_open = !s.transfer_drawer_open;
                true
            }
            Key::Command(',') => {
                s.appearance_open = !s.appearance_open;
                true
            }
            Key::Command('=' | '+') => {
                s.config.zoom_in();
                s.save_config();
                true
            }
            Key::Command('-') => {
                s.config.zoom_out();
                s.save_config();
                true
            }
            Key::Command('0') => {
                s.reset_scale();
                true
            }
            _ => false,
        }
    }

    // --- Context Menu Builders ---

    fn open_column_menu(&self, press: PointerPress, tx: &mut Tx) {
        let cols = self.config.columns;
        let menu = PopupMenu::new()
            .item(PopupItem::new("col-name", "Name").checked(true).enabled(false))
            .item(PopupItem::new("col-size", "Size").checked(cols.size))
            .item(PopupItem::new("col-modified", "Date Modified").checked(cols.modified))
            .item(PopupItem::new("col-kind", "Kind").checked(cols.kind))
            .separator()
            .item(PopupItem::new("col-reset", "Reset Column Widths"));

        tx.popup_menu(menu, press, |this: &mut Self, picked, _| {
            match picked {
                Some("col-size") => this.toggle_col_size(),
                Some("col-modified") => this.toggle_col_modified(),
                Some("col-kind") => this.toggle_col_kind(),
                Some("col-reset") => this.reset_column_widths(),
                _ => {}
            }
        });
    }

    fn open_entry_context_menu(
        &mut self,
        side: PaneSide,
        entry_id: String,
        press: PointerPress,
        tx: &mut Tx,
    ) {
        self.active_pane = side;
        self.appearance_open = false;
        if !self.pane(side).selected_ids.contains(&entry_id) {
            self.pane_mut(side).select_by_id(&entry_id, false, false);
        }
        let Some(target) = self
            .pane(side)
            .visible_entries
            .iter()
            .find(|e| e.id == entry_id)
            .cloned()
        else {
            return;
        };

        let has_device = self.connected_device_label.is_some();
        let can_mutate = side == PaneSide::Local || has_device;
        let sel_count = self.pane(side).selected_ids.len().max(1);

        let open_label = if target.is_folder {
            "Open Folder"
        } else if side == PaneSide::Local {
            "Reveal in Finder"
        } else {
            "Download to Mac"
        };
        let transfer_label = match side {
            PaneSide::Local => format!("Send to Device ({sel_count}) →"),
            PaneSide::Device => format!("← Copy to Mac ({sel_count})"),
        };

        let mut menu = PopupMenu::new()
            .item(PopupItem::new("open", open_label))
            .item(PopupItem::new("transfer", transfer_label).enabled(has_device));
        if target.is_folder {
            menu = menu.item(
                PopupItem::new("sync", "Sync Folder (Skip Same Size)").enabled(has_device),
            );
        }
        menu = menu
            .separator()
            .item(PopupItem::new("rename", "Rename…").enabled(can_mutate))
            .item(
                PopupItem::new("delete", format!("Delete ({sel_count})…"))
                    .enabled(can_mutate)
                    .destructive(true),
            )
            .separator()
            .item(PopupItem::new("copy-name", "Copy Name"))
            .item(PopupItem::new("copy-path", "Copy Path"));
        if side == PaneSide::Local {
            menu = menu.item(PopupItem::new("reveal", "Reveal in Finder"));
        }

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

        tx.popup_menu(menu, press, move |this: &mut Self, picked, tx| {
            match picked {
                Some("open") => this.open_entry(side, &target, tx),
                Some("transfer") if has_device => this.transfer_selected_from(side),
                Some("sync") if has_device => this.sync_selected_or_current(side),
                Some("rename") if can_mutate => this.start_rename(side, Some(tx)),
                Some("delete") if can_mutate => this.start_delete(side),
                Some("copy-name") => {
                    tx.copy(target.name.clone());
                    this.status_message = Some(format!("Copied '{}'", target.name));
                }
                Some("copy-path") => {
                    tx.copy(target_path.clone());
                    this.status_message = Some("Copied path".into());
                }
                Some("reveal") if side == PaneSide::Local => {
                    let p = PathBuf::from(&target.id);
                    if tx.reveal_path(&p).is_err() {
                        reveal_in_file_manager(&p);
                    }
                }
                _ => {}
            }
        });
    }

    fn open_empty_context_menu(&mut self, side: PaneSide, press: PointerPress, tx: &mut Tx) {
        self.active_pane = side;
        self.appearance_open = false;
        let has_device = self.connected_device_label.is_some();
        let can_mutate = side == PaneSide::Local || has_device;
        let hidden_label = if self.config.show_hidden {
            "Hide Dotfiles"
        } else {
            "Show Hidden Files"
        };

        let mut menu = PopupMenu::new()
            .item(PopupItem::new("new-folder", "New Folder…").enabled(can_mutate))
            .item(PopupItem::new("refresh", "Refresh"))
            .item(PopupItem::new("select-all", "Select All"))
            .item(PopupItem::new("toggle-hidden", hidden_label))
            .item(PopupItem::new("sync", "Sync Current Folder (Skip Same Size)").enabled(has_device));
        if side == PaneSide::Local {
            menu = menu
                .separator()
                .item(PopupItem::new("reveal-dir", "Reveal Folder in Finder"));
        }

        let local_dir = self.local_pane.local_path.clone();
        tx.popup_menu(menu, press, move |this: &mut Self, picked, tx| {
            match picked {
                Some("new-folder") if can_mutate => this.start_new_folder(side, Some(tx)),
                Some("refresh") => this.refresh_pane(side),
                Some("select-all") => this.pane_mut(side).select_all(),
                Some("toggle-hidden") => this.toggle_show_hidden(),
                Some("sync") if has_device => this.sync_selected_or_current(side),
                Some("reveal-dir")
                    if side == PaneSide::Local && tx.reveal_path(&local_dir).is_err() =>
                {
                    reveal_in_file_manager(&local_dir);
                }
                _ => {}
            }
        });
    }

    // --- View Helpers ---

    pub fn view(s: &Self, cx: &mut Cx<Self>) -> El {
        let dark = cx.system_dark();
        let theme = ThemeColors::for_mode(s.config.theme, dark);
        let chrome = cx.chrome_insets();
        let (vw, vh) = cx.window_size();
        let local_cols =
            compute_grid_columns(&s.config, vw, s.pane_width_fraction(PaneSide::Local));
        let device_cols =
            compute_grid_columns(&s.config, vw, s.pane_width_fraction(PaneSide::Device));

        let cols_for = |side: PaneSide| match side {
            PaneSide::Local => local_cols,
            PaneSide::Device => device_cols,
        };

        let workspace = match s.config.pane_layout {
            PaneLayout::LocalOnly => s.render_pane(PaneSide::Local, local_cols, &theme),
            PaneLayout::DeviceOnly => s.render_pane(PaneSide::Device, device_cols, &theme),
            PaneLayout::Dual => {
                let (left_side, right_side) = if s.config.swapped {
                    (PaneSide::Device, PaneSide::Local)
                } else {
                    (PaneSide::Local, PaneSide::Device)
                };
                let left_ratio = s.config.split_ratio.clamp(0.2, 0.8);
                let right_ratio = (1.0 - left_ratio).max(0.2);

                row()
                    .key("dual-split")
                    .w_full()
                    .h_full()
                    .min_w(0.0)
                    .min_h(0.0)
                    .child(
                        col()
                            .grow(left_ratio)
                            .min_w(0.0)
                            .h_full()
                            .min_h(0.0)
                            .child(s.render_pane(left_side, cols_for(left_side), &theme)),
                    )
                    .child(
                        row()
                            .key("split-sash")
                            .w(6.0)
                            .h_full()
                            .center()
                            .hover_fill(theme.bg_row_hover)
                            .cursor(Cursor::ResizeColumn)
                            .on_drag(move |this: &mut Self, drag, _| match drag.phase {
                                Phase::Down => {
                                    this.split_drag_start_ratio = this.config.split_ratio;
                                }
                                Phase::Move | Phase::Up => {
                                    let win_w = vw.max(320.0);
                                    let sidebar_w =
                                        if this.config.show_sidebar { 164.0 } else { 0.0 };
                                    let avail = (win_w - sidebar_w).max(320.0);
                                    let next = this.split_drag_start_ratio + (drag.dx / avail);
                                    this.config.split_ratio = next.clamp(0.2, 0.8);
                                    if drag.phase == Phase::Up {
                                        this.save_config();
                                    }
                                }
                            })
                            .child(
                                el().w(1.5)
                                    .h(32.0)
                                    .radius(1.0)
                                    .fill(theme.divider),
                            ),
                    )
                    .child(
                        col()
                            .grow(right_ratio)
                            .min_w(0.0)
                            .h_full()
                            .min_h(0.0)
                            .child(s.render_pane(right_side, cols_for(right_side), &theme)),
                    )
            }
        };

        let mut root = col()
            .key("root-window")
            .w_full()
            .h_full()
            .fill(theme.bg_window)
            .child(render_toolbar(s, chrome, &theme));

        if let UpdateStatus::Available { latest, .. } = &s.update_status {
            if !s.update_banner_dismissed {
                root = root.child(
                    row()
                        .key("update-banner")
                        .w_full()
                        .px(12.0)
                        .py(4.0)
                        .fill(theme.bg_pane_header)
                        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
                        .center_y()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(format!(
                                "Update available: rustyMTP {latest} (current: v{CURRENT_VERSION})"
                            ))
                            .font(TextStyle::new(11.5, 400.0))
                            .color(theme.text_primary),
                        )
                        .child(
                            row()
                                .center_y()
                                .gap(6.0)
                                .child(
                                    row()
                                        .key("banner-download-update")
                                        .label("Download update")
                                        .px(8.0)
                                        .py(2.0)
                                        .radius(4.0)
                                        .fill(theme.accent)
                                        .hover_fill(theme.accent_hover)
                                        .cursor(Cursor::Pointer)
                                        .on_press(|this: &mut Self, tx: &mut Tx| {
                                            this.open_available_update(tx);
                                        })
                                        .child(
                                            text("Download ↗")
                                                .font(TextStyle::new(11.0, 400.0))
                                                .color(theme.accent_text)
                                                .a11y_hidden(),
                                        ),
                                )
                                .child(
                                    row()
                                        .key("banner-dismiss-update")
                                        .label("Dismiss update banner")
                                        .px(6.0)
                                        .py(2.0)
                                        .radius(4.0)
                                        .hover_fill(theme.bg_row_hover)
                                        .cursor(Cursor::Pointer)
                                        .on_press(|this: &mut Self| {
                                            this.update_banner_dismissed = true;
                                        })
                                        .child(
                                            text("✕")
                                                .font(TextStyle::new(11.0, 400.0))
                                                .color(theme.text_secondary)
                                                .a11y_hidden(),
                                        ),
                                ),
                        ),
                );
            }
        }

        let mut body_row = row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(6.0)
            .gap(6.0);
        if s.config.show_sidebar {
            body_row = body_row.child(render_sidebar(s, &theme));
        }
        body_row = body_row.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .h_full()
                .child(workspace),
        );
        root = root.child(body_row);

        if s.transfer_drawer_open {
            root = root.child(render_transfer_drawer(s, &theme));
        }

        root = root.child(s.render_status_bar(&theme));

        if s.appearance_open {
            let popover_top = chrome.height.max(38.0) + chrome.top + 4.0;
            let max_h = (vh - popover_top - 16.0).max(260.0);
            root = root
                .child(
                    el().key("settings-backdrop")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .on_background_press(|this: &mut Self| {
                            this.appearance_open = false;
                        }),
                )
                .child(
                    col()
                        .pin(None, Some(popover_top), Some(10.0), None)
                        .child(render_settings_popover(s, max_h, &theme)),
                );
        }

        root
    }

    fn render_pane(&self, side: PaneSide, grid_cols: usize, theme: &ThemeColors) -> El {
        let pane = self.pane(side);
        let is_active = self.active_pane == side;
        let is_drop_hover = self.pane_drop_hover == Some(side);
        let border_col = if is_drop_hover {
            theme.accent
        } else if is_active {
            theme.border_focus
        } else {
            theme.border
        };
        let border_w = if is_drop_hover { 2.0 } else { 1.0 };

        let mut container = col()
            .key(match side {
                PaneSide::Local => "pane-local",
                PaneSide::Device => "pane-device",
            })
            .w_full()
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .fill(theme.bg_surface)
            .border(border_w, border_col)
            .border_layout()
            .radius(6.0)
            .clip_soft(0.0)
            .on_background_press(move |this: &mut Self, _: &mut Tx| {
                this.active_pane = side;
                this.appearance_open = false;
            })
            .accepts_payload(move |_: &Self, payload| {
                payload
                    .downcast_ref::<PaneDragData>()
                    .is_some_and(|p| p.source_side != side)
            })
            .on_payload_hover(move |this: &mut Self, hover, _| {
                let is_over = !matches!(hover.phase(), rune::PayloadHoverPhase::Leave);
                this.pane_drop_hover = is_over.then_some(side);
            })
            .on_payload_drop_as(move |this: &mut Self, data: &PaneDragData, _, _| {
                this.pane_drop_hover = None;
                this.folder_drop_hover = None;
                if data.source_side != side {
                    this.enqueue_transfers(data.source_side, data.items.clone());
                }
            });

        if side == PaneSide::Device {
            container = container
                .on_drop_hover(|this: &mut Self, over, _| {
                    this.pane_drop_hover = over.then_some(PaneSide::Device);
                })
                .on_drop_files(|this: &mut Self, files, _| {
                    this.pane_drop_hover = None;
                    this.folder_drop_hover = None;
                    this.enqueue_external_uploads(files, None);
                });
        }

        container = container.child(self.render_pane_header(side, is_active, theme));

        if side == PaneSide::Device {
            container = container.child(self.render_device_bar(theme));
            if self.connection_busy {
                container = container.child(self.render_busy_banner(theme));
            } else if let Some(err) = self.connection_error.as_ref() {
                container = container.child(self.render_connection_error_banner(err, theme));
            }
            if self.connected_device_label.is_some() && self.device_pane.storages.is_empty() {
                container = container.child(self.render_lock_screen_banner(theme));
            }
        }

        if pane.filter_active || !pane.filter_input.text.is_empty() {
            container = container.child(self.render_filter_bar(side, theme));
        }

        if !matches!(pane.inline_prompt, InlinePrompt::None) {
            container = container.child(self.render_inline_prompt(side, theme));
        }

        if let Some(err) = pane.error.as_ref() {
            container = container.child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(4.0)
                    .fill(theme.bg_pane_header)
                    .border_sides([0.0, 0.0, 1.0, 0.0], theme.danger)
                    .child(
                        text(err.clone())
                            .font(TextStyle::new(11.5, 400.0))
                            .color(theme.danger)
                            .truncate()
                            .w_full(),
                    ),
            );
        }

        if self.config.view_mode == ViewMode::List
            && (side == PaneSide::Local || self.connected_device_label.is_some())
        {
            container = container.child(self.render_list_header(side, theme));
        }

        container.child(self.render_pane_body(side, is_active, grid_cols, theme))
    }

    fn render_pane_header(&self, side: PaneSide, is_active: bool, theme: &ThemeColors) -> El {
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

        let has_one_selected = pane.selected_ids.len() == 1;
        let has_any_selected = !pane.selected_ids.is_empty();
        let can_transfer = has_any_selected && self.connected_device_label.is_some();
        let transfer_label = match side {
            PaneSide::Local => "Send →",
            PaneSide::Device => "← Copy",
        };
        let can_mutate = side == PaneSide::Local || self.connected_device_label.is_some();

        let top_row = row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(4.0)
            .child(
                row()
                    .center_y()
                    .gap(6.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        row()
                            .px(6.0)
                            .py(1.5)
                            .radius(4.0)
                            .fill(if is_active {
                                theme.accent
                            } else {
                                theme.bg_badge
                            })
                            .shrink()
                            .min_w(0.0)
                            .child(
                                text(title_label)
                                    .font(TextStyle::new(11.0, 600.0))
                                    .color(if is_active {
                                        theme.accent_text
                                    } else {
                                        theme.text_secondary
                                    })
                                    .truncate(),
                            ),
                    )
                    .child(
                        nav_icon_btn(
                            format!("{id_prefix}-back"),
                            "←",
                            pane.can_go_back(),
                            theme,
                            move |this, tx| this.go_back(side, tx),
                        )
                        .help("Back (⌘[)"),
                    )
                    .child(
                        nav_icon_btn(
                            format!("{id_prefix}-fwd"),
                            "→",
                            pane.can_go_forward(),
                            theme,
                            move |this, tx| this.go_forward(side, tx),
                        )
                        .help("Forward (⌘])"),
                    )
                    .child(
                        nav_icon_btn(
                            format!("{id_prefix}-up"),
                            "↑",
                            pane.can_go_up(),
                            theme,
                            move |this, tx| this.go_up(side, tx),
                        )
                        .help("Enclosing folder (⌘↑)"),
                    ),
            )
            .child(
                row()
                    .center_y()
                    .gap(4.0)
                    .child(small_action_btn(
                        format!("{id_prefix}-xfer"),
                        transfer_label,
                        can_transfer,
                        theme,
                        move |this, _| {
                            if can_transfer {
                                this.transfer_selected_from(side);
                            }
                        },
                    ))
                    .child(
                        small_action_btn(
                            format!("{id_prefix}-filter"),
                            "Filter",
                            true,
                            theme,
                            move |this, tx| {
                                let is_open = this.pane(side).filter_active
                                    || !this.pane(side).filter_input.text.is_empty();
                                if is_open {
                                    let cfg = this.config.clone();
                                    let p = this.pane_mut(side);
                                    p.filter_active = false;
                                    p.filter_input.clear();
                                    p.recompute_visible(&cfg);
                                    tx.blur();
                                } else {
                                    this.open_filter(side, Some(tx));
                                }
                            },
                        )
                        .help("Filter items (⌘F)"),
                    )
                    .child(
                        small_action_btn(
                            format!("{id_prefix}-mkdir"),
                            "+ Folder",
                            can_mutate,
                            theme,
                            move |this, tx| {
                                if can_mutate {
                                    this.start_new_folder(side, Some(tx));
                                }
                            },
                        )
                        .help("New folder (⌘N)"),
                    )
                    .child(
                        small_action_btn(
                            format!("{id_prefix}-ren"),
                            "Rename",
                            has_one_selected && can_mutate,
                            theme,
                            move |this, tx| {
                                if has_one_selected && can_mutate {
                                    this.start_rename(side, Some(tx));
                                }
                            },
                        )
                        .help("Rename selected (F2)"),
                    )
                    .child(
                        small_action_btn(
                            format!("{id_prefix}-del"),
                            "Delete",
                            has_any_selected && can_mutate,
                            theme,
                            move |this, _| {
                                if has_any_selected && can_mutate {
                                    this.start_delete(side);
                                }
                            },
                        )
                        .help("Delete selected (⌘⌫)"),
                    ),
            );

        let path_widget = if pane.path_edit_active && side == PaneSide::Local {
            row()
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(3.0)
                .radius(4.0)
                .fill(theme.bg_input)
                .border(1.0, theme.border_focus)
                .center_y()
                .child(
                    single_line_field(
                        Self::input_key(PaneSide::Local, "path"),
                        &pane.path_edit_input,
                        "/path/to/folder",
                        11.5,
                        theme,
                        |this: &mut Self| &mut this.local_pane.path_edit_input,
                    )
                    .w_full()
                    .grow(1.0)
                    .min_w(0.0)
                    .on_submit(|this: &mut Self, tx: &mut Tx| this.submit_local_path_edit(tx)),
                )
        } else {
            self.render_breadcrumbs(side, theme)
        };

        let mut bottom_row = row()
            .w_full()
            .center_y()
            .gap(4.0)
            .min_w(0.0)
            .child(path_widget);

        if side == PaneSide::Local {
            bottom_row = bottom_row.child(
                small_action_btn(
                    format!("{id_prefix}-edit-path"),
                    if pane.path_edit_active { "Done" } else { "✎" },
                    true,
                    theme,
                    |this, tx| {
                        if this.local_pane.path_edit_active {
                            this.submit_local_path_edit(tx);
                        } else {
                            let current = this.local_pane.local_path.to_string_lossy().into_owned();
                            this.local_pane.path_edit_input = edit_with_text(current, true);
                            this.local_pane.path_edit_active = true;
                            this.local_pane.filter_active = false;
                            tx.focus_when_shown(Self::input_key(PaneSide::Local, "path"), true);
                        }
                    },
                )
                .help("Edit path (⌘L)"),
            );
        }

        col()
            .w_full()
            .gap(4.0)
            .px(8.0)
            .py(6.0)
            .fill(theme.bg_pane_header)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
            .child(top_row)
            .child(bottom_row)
    }

    fn render_device_bar(&self, theme: &ThemeColors) -> El {
        if self.connected_device_label.is_none() {
            let mut left = row()
                .center_y()
                .gap(4.0)
                .grow(1.0)
                .min_w(0.0)
                .clip_x()
                .child(small_action_btn(
                    "scan-usb-btn".to_owned(),
                    "Scan USB",
                    true,
                    theme,
                    |this, _| {
                        this.connection_error = None;
                        this.connection_busy = false;
                        this.status_message = Some("Scanning USB bus...".into());
                        this.worker
                            .send(WorkerCommand::ScanDevices { auto_connect: true });
                    },
                ));

            if self.config.show_mock_device {
                left = left.child(small_action_btn(
                    "connect-mock-btn".to_owned(),
                    "Mock",
                    !self.is_mock_mode,
                    theme,
                    |this, _| {
                        this.worker.send(WorkerCommand::ConnectMock);
                    },
                ));
            }

            for dev in &self.discovered_devices {
                let idx = dev.index;
                let label = dev.label.clone();
                left = left.child(small_action_btn(
                    format!("usb-dev-{idx}"),
                    format!("Connect: {label}"),
                    true,
                    theme,
                    move |this, _| {
                        this.connection_error = None;
                        this.connection_busy = false;
                        this.worker
                            .send(WorkerCommand::ConnectLive { device_index: idx });
                    },
                ));
            }

            return row()
                .h(28.0)
                .w_full()
                .center_y()
                .justify_between()
                .px(8.0)
                .fill(theme.bg_pane_header)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
                .child(left);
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

        let mut storage_row = row().center_y().gap(4.0).grow(1.0).min_w(0.0).clip_x();
        for (idx, st) in self.device_pane.storages.iter().enumerate() {
            let sid = st.storage_id;
            let selected = active_id == Some(sid);
            storage_row = storage_row.child(
                row()
                    .key(format!("storage-{idx}"))
                    .label(st.description.clone())
                    .px(8.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(if selected {
                        theme.accent
                    } else {
                        theme.bg_badge
                    })
                    .hover_fill(if selected {
                        theme.accent_hover
                    } else {
                        theme.bg_row_hover
                    })
                    .cursor(Cursor::Pointer)
                    .on_press(move |this: &mut Self| this.select_storage(sid))
                    .child(
                        text(st.description.clone())
                            .font(TextStyle::new(11.0, 400.0))
                            .color(if selected {
                                theme.accent_text
                            } else {
                                theme.text_secondary
                            })
                            .nowrap()
                            .a11y_hidden(),
                    ),
            );
        }

        let mut right_row = row().center_y().gap(8.0);
        if active_info.is_some() {
            right_row = right_row.child(
                row()
                    .size(54.0, 5.0)
                    .radius(2.5)
                    .fill(theme.bg_input)
                    .clip_x()
                    .child(el().h_full().w_frac(used_frac).fill(theme.accent)),
            );
        }
        right_row = right_row
            .child(
                text(cap_label)
                    .font(TextStyle::new(10.5, 400.0))
                    .color(theme.text_muted)
                    .nowrap(),
            )
            .child(small_action_btn(
                "disconnect-dev-btn".to_owned(),
                "Disconnect",
                true,
                theme,
                |this, _| {
                    this.worker.send(WorkerCommand::Disconnect);
                },
            ));

        row()
            .h(28.0)
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .px(8.0)
            .fill(theme.bg_pane_header)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
            .child(storage_row)
            .child(right_row)
    }

    fn render_lock_screen_banner(&self, theme: &ThemeColors) -> El {
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .fill(theme.bg_pane_header)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.warning)
            .child(
                text("Device connected with no exposed storage — unlock your phone and pick File Transfer (MTP).")
                    .font(TextStyle::new(11.0, 400.0))
                    .color(theme.warning)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                row()
                    .key("refresh-storages-btn")
                    .label("Refresh Storages")
                    .px(8.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(theme.warning)
                    .cursor(Cursor::Pointer)
                    .on_press(|this: &mut Self| {
                        this.worker.send(WorkerCommand::RefreshStorages);
                    })
                    .child(
                        text("Refresh Storages")
                            .font(TextStyle::new(11.0, 400.0))
                            .color(theme.accent_text)
                            .nowrap()
                            .a11y_hidden(),
                    ),
            )
    }

    fn render_connection_error_banner(&self, err: &str, theme: &ThemeColors) -> El {
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .fill(theme.bg_pane_header)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.danger)
            .child(
                text(err.to_owned())
                    .font(TextStyle::new(11.0, 400.0))
                    .color(theme.danger)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                row()
                    .key("retry-conn-err")
                    .label("Retry")
                    .px(8.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(theme.bg_badge)
                    .hover_fill(theme.bg_row_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|this: &mut Self| {
                        this.connection_error = None;
                        this.worker
                            .send(WorkerCommand::ScanDevices { auto_connect: true });
                    })
                    .child(
                        text("Retry")
                            .font(TextStyle::new(11.0, 400.0))
                            .color(theme.text_primary)
                            .a11y_hidden(),
                    ),
            )
    }

    fn render_busy_banner(&self, theme: &ThemeColors) -> El {
        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .fill(theme.bg_pane_header)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.warning)
            .child(
                text("USB interface locked (on macOS, close Image Capture / Photos or run `killall ptpcamerad`, then Retry).")
                    .font(TextStyle::new(11.0, 400.0))
                    .color(theme.warning)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                row()
                    .center_y()
                    .gap(6.0)
                    .child(
                        row()
                            .key("kill-ptpcamerad-btn")
                            .label("Stop ptpcamerad & Retry")
                            .px(8.0)
                            .py(2.0)
                            .radius(4.0)
                            .fill(theme.warning)
                            .cursor(Cursor::Pointer)
                            .on_press(|this: &mut Self| {
                                this.connection_busy = false;
                                this.connection_error = None;
                                this.status_message =
                                    Some("Stopping ptpcamerad & reconnecting...".into());
                                this.worker.send(WorkerCommand::KillPtpCameraAndRetry);
                            })
                            .child(
                                text("Stop ptpcamerad & Retry")
                                    .font(TextStyle::new(11.0, 400.0))
                                    .color(theme.accent_text)
                                    .nowrap()
                                    .a11y_hidden(),
                            ),
                    )
                    .child(
                        row()
                            .key("retry-busy-usb")
                            .label("Retry")
                            .px(8.0)
                            .py(2.0)
                            .radius(4.0)
                            .fill(theme.bg_badge)
                            .hover_fill(theme.bg_row_hover)
                            .cursor(Cursor::Pointer)
                            .on_press(|this: &mut Self| {
                                this.connection_busy = false;
                                this.connection_error = None;
                                this.worker
                                    .send(WorkerCommand::ScanDevices { auto_connect: true });
                            })
                            .child(
                                text("Retry")
                                    .font(TextStyle::new(11.0, 400.0))
                                    .color(theme.text_primary)
                                    .nowrap()
                                    .a11y_hidden(),
                            ),
                    ),
            )
    }

    fn render_breadcrumbs(&self, side: PaneSide, theme: &ThemeColors) -> El {
        let id_prefix = match side {
            PaneSide::Local => "loc-bc",
            PaneSide::Device => "dev-bc",
        };
        let mut bar = row()
            .grow(1.0)
            .min_w(0.0)
            .center_y()
            .gap(2.0)
            .px(6.0)
            .py(2.0)
            .radius(4.0)
            .fill(theme.bg_input)
            .border(1.0, theme.border)
            .clip_x();

        match side {
            PaneSide::Local => {
                let crumbs = local_breadcrumbs(&self.local_pane.local_path);
                let len = crumbs.len();
                for (i, (label, path)) in crumbs.into_iter().enumerate() {
                    let is_last = i + 1 == len;
                    let target = path.clone();
                    bar = bar.child(
                        row()
                            .key(format!("{id_prefix}-{i}"))
                            .label(label.clone())
                            .px(4.0)
                            .py(1.0)
                            .radius(3.0)
                            .hover_fill(theme.bg_row_hover)
                            .cursor(Cursor::Pointer)
                            .on_press(move |this: &mut Self, tx: &mut Tx| {
                                this.navigate_local(target.clone(), true, tx);
                            })
                            .child(
                                text(label)
                                    .font(TextStyle::new(11.5, if is_last { 600.0 } else { 400.0 }))
                                    .color(if is_last {
                                        theme.text_primary
                                    } else {
                                        theme.text_secondary
                                    })
                                    .nowrap()
                                    .a11y_hidden(),
                            ),
                    );
                    if !is_last && i > 0 {
                        bar = bar.child(
                            text("/")
                                .font(TextStyle::new(11.0, 400.0))
                                .color(theme.text_muted),
                        );
                    }
                }
            }
            PaneSide::Device => {
                if self.connected_device_label.is_none() {
                    return bar.child(
                        row().px(4.0).child(
                            text("Not connected")
                                .font(TextStyle::new(11.5, 400.0))
                                .color(theme.text_muted),
                        ),
                    );
                }

                let crumbs = &self.device_pane.device_path;
                let storage_name = self
                    .device_pane
                    .active_storage()
                    .map(|s| s.volume_label.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Root".to_owned());

                bar = bar.child(
                    row()
                        .key("dev-bc-root")
                        .label(format!("{storage_name}:/"))
                        .px(4.0)
                        .py(1.0)
                        .radius(3.0)
                        .hover_fill(theme.bg_row_hover)
                        .cursor(Cursor::Pointer)
                        .on_press(|this: &mut Self| {
                            this.navigate_device(Vec::new(), true);
                        })
                        .child(
                            text(format!("{storage_name}:/"))
                                .font(TextStyle::new(
                                    11.5,
                                    if crumbs.is_empty() { 600.0 } else { 400.0 },
                                ))
                                .color(if crumbs.is_empty() {
                                    theme.text_primary
                                } else {
                                    theme.text_secondary
                                })
                                .nowrap()
                                .a11y_hidden(),
                        ),
                );

                for (i, crumb) in crumbs.iter().enumerate() {
                    let is_last = i + 1 == crumbs.len();
                    let target_path = crumbs[..=i].to_vec();
                    bar = bar
                        .child(
                            text("/")
                                .font(TextStyle::new(11.0, 400.0))
                                .color(theme.text_muted),
                        )
                        .child(
                            row()
                                .key(format!("dev-bc-{i}"))
                                .label(crumb.name.clone())
                                .px(4.0)
                                .py(1.0)
                                .radius(3.0)
                                .hover_fill(theme.bg_row_hover)
                                .cursor(Cursor::Pointer)
                                .on_press(move |this: &mut Self| {
                                    this.navigate_device(target_path.clone(), true);
                                })
                                .child(
                                    text(crumb.name.clone())
                                        .font(TextStyle::new(
                                            11.5,
                                            if is_last { 600.0 } else { 400.0 },
                                        ))
                                        .color(if is_last {
                                            theme.text_primary
                                        } else {
                                            theme.text_secondary
                                        })
                                        .nowrap()
                                        .a11y_hidden(),
                                ),
                        );
                }
            }
        }

        bar
    }

    fn render_filter_bar(&self, side: PaneSide, theme: &ThemeColors) -> El {
        let pane = self.pane(side);
        let clear_key = match side {
            PaneSide::Local => "loc-filter-clear",
            PaneSide::Device => "dev-filter-clear",
        };
        let input_key = Self::input_key(side, "filter");

        let field = single_line_field(
            input_key,
            &pane.filter_input,
            "Type to filter…",
            11.5,
            theme,
            move |this: &mut Self| &mut this.pane_mut(side).filter_input,
        )
        .grow(1.0)
        .min_w(0.0)
        .on_input_change(move |this: &mut Self, _: &mut Tx| {
            let cfg = this.config.clone();
            this.pane_mut(side).recompute_visible(&cfg);
        })
        .on_submit(move |this: &mut Self, tx: &mut Tx| {
            this.pane_mut(side).filter_active = false;
            tx.blur();
        });

        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .px(8.0)
            .py(4.0)
            .fill(theme.bg_input)
            .border_sides(
                [0.0, 0.0, 1.0, 0.0],
                if pane.filter_active {
                    theme.border_focus
                } else {
                    theme.border
                },
            )
            .child(
                row()
                    .center_y()
                    .gap(6.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text("Filter:")
                            .font(TextStyle::new(11.5, 400.0))
                            .color(theme.text_muted),
                    )
                    .child(field),
            )
            .child(
                row()
                    .key(clear_key)
                    .label("Clear filter")
                    .px(6.0)
                    .py(1.0)
                    .radius(3.0)
                    .hover_fill(theme.bg_row_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(move |this: &mut Self, tx: &mut Tx| {
                        let cfg = this.config.clone();
                        let p = this.pane_mut(side);
                        p.filter_active = false;
                        p.filter_input.clear();
                        p.recompute_visible(&cfg);
                        tx.blur();
                    })
                    .child(
                        text("Clear")
                            .font(TextStyle::new(11.0, 400.0))
                            .color(theme.text_secondary)
                            .a11y_hidden(),
                    ),
            )
    }

    fn render_inline_prompt(&self, side: PaneSide, theme: &ThemeColors) -> El {
        let pane = self.pane(side);
        let id_pfx = match side {
            PaneSide::Local => "loc-pr",
            PaneSide::Device => "dev-pr",
        };

        let mut is_danger = false;
        let prompt_content = match &pane.inline_prompt {
            InlinePrompt::None => return el(),
            InlinePrompt::NewFolder { input } => {
                let field = single_line_field(
                    Self::input_key(side, "mkdir"),
                    input,
                    "Folder name",
                    12.0,
                    theme,
                    move |this: &mut Self| {
                        let p = this.pane_mut(side);
                        match &mut p.inline_prompt {
                            InlinePrompt::NewFolder { input } => input,
                            _ => &mut p.path_edit_input,
                        }
                    },
                )
                .w_full()
                .on_submit(move |this: &mut Self, tx: &mut Tx| this.confirm_inline_prompt(side, Some(tx)));

                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .center_y()
                    .gap(8.0)
                    .child(
                        text("New folder:")
                            .font(TextStyle::new(12.0, 400.0))
                            .color(theme.text_secondary)
                            .nowrap(),
                    )
                    .child(
                        row()
                            .grow(1.0)
                            .max_w(340.0)
                            .px(8.0)
                            .py(2.5)
                            .radius(4.0)
                            .fill(theme.bg_input)
                            .border(1.0, theme.border_focus)
                            .child(field),
                    )
            }
            InlinePrompt::Rename { input, .. } => {
                let field = single_line_field(
                    Self::input_key(side, "rename"),
                    input,
                    "New name",
                    12.0,
                    theme,
                    move |this: &mut Self| {
                        let p = this.pane_mut(side);
                        match &mut p.inline_prompt {
                            InlinePrompt::Rename { input, .. } => input,
                            _ => &mut p.path_edit_input,
                        }
                    },
                )
                .w_full()
                .on_submit(move |this: &mut Self, tx: &mut Tx| this.confirm_inline_prompt(side, Some(tx)));

                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .center_y()
                    .gap(8.0)
                    .child(
                        text("Rename to:")
                            .font(TextStyle::new(12.0, 400.0))
                            .color(theme.text_secondary)
                            .nowrap(),
                    )
                    .child(
                        row()
                            .grow(1.0)
                            .max_w(340.0)
                            .px(8.0)
                            .py(2.5)
                            .radius(4.0)
                            .fill(theme.bg_input)
                            .border(1.0, theme.border_focus)
                            .child(field),
                    )
            }
            InlinePrompt::ConfirmDelete { targets } => {
                is_danger = true;
                let label = if targets.len() == 1 {
                    format!("Delete '{}'?", targets[0].2)
                } else {
                    format!("Delete {} selected items?", targets.len())
                };
                row().grow(1.0).min_w(0.0).child(
                    text(label)
                        .font(TextStyle::new(12.0, 400.0))
                        .color(theme.danger)
                        .truncate()
                        .w_full(),
                )
            }
        };

        row()
            .w_full()
            .center_y()
            .justify_between()
            .gap(8.0)
            .px(10.0)
            .py(5.0)
            .fill(theme.bg_pane_header)
            .border_sides(
                [0.0, 0.0, 1.0, 0.0],
                if is_danger {
                    theme.danger
                } else {
                    theme.border_focus
                },
            )
            .child(prompt_content)
            .child(
                row()
                    .center_y()
                    .gap(6.0)
                    .child(
                        row()
                            .key(format!("{id_pfx}-ok"))
                            .label("Confirm")
                            .px(8.0)
                            .py(2.0)
                            .radius(4.0)
                            .fill(if is_danger {
                                theme.danger
                            } else {
                                theme.accent
                            })
                            .cursor(Cursor::Pointer)
                            .on_press(move |this: &mut Self, tx: &mut Tx| {
                                this.confirm_inline_prompt(side, Some(tx));
                            })
                            .child(
                                text(if is_danger {
                                    "Delete (Enter)"
                                } else {
                                    "Confirm (Enter)"
                                })
                                .font(TextStyle::new(11.0, 400.0))
                                .color(theme.accent_text)
                                .nowrap()
                                .a11y_hidden(),
                            ),
                    )
                    .child(
                        row()
                            .key(format!("{id_pfx}-cancel"))
                            .label("Cancel")
                            .px(8.0)
                            .py(2.0)
                            .radius(4.0)
                            .fill(theme.bg_badge)
                            .hover_fill(theme.bg_row_hover)
                            .cursor(Cursor::Pointer)
                            .on_press(move |this: &mut Self, tx: &mut Tx| {
                                this.cancel_inline_prompt(side, Some(tx));
                            })
                            .child(
                                text("Cancel")
                                    .font(TextStyle::new(11.0, 400.0))
                                    .color(theme.text_secondary)
                                    .nowrap()
                                    .a11y_hidden(),
                            ),
                    ),
            )
    }

    fn render_list_header(&self, side: PaneSide, theme: &ThemeColors) -> El {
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

        let mut hdr = row()
            .h(24.0)
            .w_full()
            .center_y()
            .clip_x()
            .px(8.0)
            .gap(8.0)
            .fill(theme.bg_pane_header)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
            .on_secondary_press(|this: &mut Self, press, tx| {
                this.open_column_menu(press, tx);
            })
            .child(
                row()
                    .key(format!("{id_pfx}-name"))
                    .label("Sort by Name")
                    .grow(1.0)
                    .min_w(0.0)
                    .cursor(Cursor::Pointer)
                    .on_press(move |this: &mut Self| this.set_sort(side, SortKey::Name))
                    .child(
                        text(format!("Name {}", arrow_for(SortKey::Name)))
                            .font(TextStyle::new(11.0, 600.0))
                            .color(theme.text_secondary)
                            .truncate()
                            .w_full()
                            .a11y_hidden(),
                    ),
            );

        if cfg.columns.size {
            hdr = hdr.child(header_col_with_resizer(
                format!("{id_pfx}-size"),
                format!("{id_pfx}-rsz-size"),
                cfg.column_widths.size,
                format!("Size {}", arrow_for(SortKey::Size)),
                ResizeCol::Size,
                side,
                SortKey::Size,
                theme,
            ));
        }
        if cfg.columns.modified {
            hdr = hdr.child(header_col_with_resizer(
                format!("{id_pfx}-mod"),
                format!("{id_pfx}-rsz-mod"),
                cfg.column_widths.modified,
                format!("Modified {}", arrow_for(SortKey::Modified)),
                ResizeCol::Modified,
                side,
                SortKey::Modified,
                theme,
            ));
        }
        if cfg.columns.kind {
            hdr = hdr.child(header_col_with_resizer(
                format!("{id_pfx}-kind"),
                format!("{id_pfx}-rsz-kind"),
                cfg.column_widths.kind,
                format!("Kind {}", arrow_for(SortKey::Kind)),
                ResizeCol::Kind,
                side,
                SortKey::Kind,
                theme,
            ));
        }

        hdr.child(
            row()
                .key(format!("{id_pfx}-col-menu"))
                .label("Columns menu")
                .size(20.0, 18.0)
                .radius(4.0)
                .center()
                .hover_fill(theme.bg_row_hover)
                .cursor(Cursor::Pointer)
                .on_press(|this: &mut Self, tx: &mut Tx| {
                    let pt = tx.press_point().map_or_else(
                        || PointerPress { x: 200.0, y: 120.0 },
                        |p| p.window(),
                    );
                    this.open_column_menu(pt, tx);
                })
                .child(
                    text("⋯")
                        .font(TextStyle::new(11.0, 600.0))
                        .color(theme.text_secondary)
                        .a11y_hidden(),
                ),
        )
    }

    fn render_pane_body(&self, side: PaneSide, is_active: bool, grid_cols: usize, theme: &ThemeColors) -> El {
        if side == PaneSide::Device && self.connected_device_label.is_none() {
            let mut btns = row().center_y().gap(8.0).child(
                row()
                    .key("empty-scan-usb")
                    .label("Scan USB Devices")
                    .px(12.0)
                    .py(6.0)
                    .radius(5.0)
                    .fill(theme.accent)
                    .hover_fill(theme.accent_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|this: &mut Self| {
                        this.worker
                            .send(WorkerCommand::ScanDevices { auto_connect: true });
                    })
                    .child(
                        text("Scan USB Devices")
                            .font(TextStyle::new(12.0, 400.0))
                            .color(theme.accent_text)
                            .a11y_hidden(),
                    ),
            );
            if self.config.show_mock_device {
                btns = btns.child(
                    row()
                        .key("empty-open-mock")
                        .label("Use Mock Device")
                        .px(12.0)
                        .py(6.0)
                        .radius(5.0)
                        .fill(theme.bg_badge)
                        .hover_fill(theme.bg_row_hover)
                        .cursor(Cursor::Pointer)
                        .on_press(|this: &mut Self| {
                            this.worker.send(WorkerCommand::ConnectMock);
                        })
                        .child(
                            text("Use Mock Device")
                                .font(TextStyle::new(12.0, 400.0))
                                .color(theme.text_primary)
                                .a11y_hidden(),
                        ),
                );
            }

            return col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(12.0)
                .px(24.0)
                .child(
                    text("No MTP device connected")
                        .font(TextStyle::new(13.0, 500.0))
                        .color(theme.text_primary),
                )
                .child(
                    text(if self.config.show_mock_device {
                        "Plug in your Android device in File Transfer (MTP) mode, or test with the Mock device."
                    } else {
                        "Plug in your Android device in File Transfer (MTP) mode."
                    })
                    .font(TextStyle::new(11.5, 400.0))
                    .color(theme.text_muted),
                )
                .child(btns);
        }

        let pane = self.pane(side);
        if pane.loading && pane.visible_entries.is_empty() {
            let loading_msg = pane
                .loading_progress
                .map(|(loaded, total)| format!("Loading device directory ({loaded} / {total})..."))
                .unwrap_or_else(|| "Loading device directory...".into());
            return col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .on_secondary_press(move |this: &mut Self, press, tx| {
                    this.open_empty_context_menu(side, press, tx);
                })
                .child(
                    text(loading_msg)
                        .font(TextStyle::new(12.0, 400.0))
                        .color(theme.text_muted),
                );
        }

        if pane.visible_entries.is_empty() {
            return col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .on_secondary_press(move |this: &mut Self, press, tx| {
                    this.open_empty_context_menu(side, press, tx);
                })
                .child(
                    text(if pane.filter_input.text.is_empty() {
                        "Empty folder"
                    } else {
                        "No matching items"
                    })
                    .font(TextStyle::new(12.0, 400.0))
                    .color(theme.text_muted),
                );
        }

        let scroll_key = match (side, self.config.view_mode) {
            (PaneSide::Local, ViewMode::List) => "list-local",
            (PaneSide::Device, ViewMode::List) => "list-device",
            (PaneSide::Local, ViewMode::Grid) => "grid-local",
            (PaneSide::Device, ViewMode::Grid) => "grid-device",
        };
        let rows_key = match (side, self.config.view_mode) {
            (PaneSide::Local, ViewMode::List) => "list-rows-local",
            (PaneSide::Device, ViewMode::List) => "list-rows-device",
            (PaneSide::Local, ViewMode::Grid) => "grid-rows-local",
            (PaneSide::Device, ViewMode::Grid) => "grid-rows-device",
        };

        let theme_copy = *theme;
        let scroll_content = match self.config.view_mode {
            ViewMode::List => {
                let count = pane.visible_entries.len();
                let row_h = self.config.row_height();
                col()
                    .key(rows_key)
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        count,
                        row_h,
                        move |s: &Self, i| match s.pane(side).visible_entries.get(i) {
                            Some(e) => Cow::Owned(side.row_key(&e.id)),
                            None => Cow::Owned(format!("{}-{i}", side.row_key_prefix())),
                        },
                        move |s: &Self, i| {
                            if let Some(entry) = s.pane(side).visible_entries.get(i) {
                                render_list_row(s, side, i, entry, is_active, &theme_copy)
                            } else {
                                el().h(row_h)
                            }
                        },
                    )
            }
            ViewMode::Grid => {
                let cols = grid_cols.max(1);
                let row_count = pane.visible_entries.len().div_ceil(cols);
                let tile_h =
                    (self.config.grid_icon_size + self.config.font_size * 2.4 + 24.0).round();
                let est_row_h = tile_h + 8.0;
                col()
                    .key(rows_key)
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        row_count,
                        est_row_h,
                        move |_: &Self, r| Cow::Owned(format!("{}-grow-{r}-c{cols}", side.row_key_prefix())),
                        move |s: &Self, r| render_grid_row(s, side, r, cols, is_active, &theme_copy),
                    )
            }
        };

        let mut body = col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .on_secondary_press(move |this: &mut Self, press, tx| {
                this.open_empty_context_menu(side, press, tx);
            });

        if pane.loading {
            if let Some((loaded, total)) = pane.loading_progress {
                body = body.child(
                    row()
                        .h(20.0)
                        .w_full()
                        .px(10.0)
                        .center_y()
                        .fill(theme.bg_pane_header)
                        .border_sides([0.0, 0.0, 1.0, 0.0], theme.border)
                        .child(
                            text(format!("Streaming listing: {loaded} / {total} items…"))
                                .font(TextStyle::new(10.5, 400.0))
                                .color(theme.accent),
                        ),
                );
            }
        }

        body.child(
            col()
                .key(scroll_key)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(scroll_content),
        )
    }

    fn render_status_bar(&self, theme: &ThemeColors) -> El {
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

        let mut bar = row()
            .key("status-bar")
            .h(24.0)
            .w_full()
            .center_y()
            .justify_between()
            .gap(12.0)
            .px(10.0)
            .fill(theme.bg_toolbar)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.border)
            .child(
                text(left)
                    .font(TextStyle::new(11.0, 400.0))
                    .color(theme.text_secondary)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            );

        if active_jobs > 0 && !self.transfer_drawer_open {
            bar = bar.child(
                row()
                    .key("status-progress-pill")
                    .label("Show active transfers")
                    .center_y()
                    .gap(6.0)
                    .px(6.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(theme.bg_badge)
                    .hover_fill(theme.bg_row_hover)
                    .cursor(Cursor::Pointer)
                    .on_press(|this: &mut Self| {
                        this.transfer_drawer_open = true;
                    })
                    .child(
                        row()
                            .size(64.0, 5.0)
                            .radius(2.5)
                            .fill(theme.bg_input)
                            .clip_x()
                            .child(el().h_full().w_frac(progress_frac).fill(theme.accent)),
                    )
                    .child(
                        text(format!("{active_jobs} running · {progress_pct}%"))
                            .font(TextStyle::new(10.5, 400.0))
                            .color(theme.text_primary)
                            .nowrap()
                            .a11y_hidden(),
                    ),
            );
        }

        bar.child(
            text(right)
                .font(TextStyle::new(11.0, 400.0))
                .color(theme.text_muted)
                .truncate()
                .shrink()
                .min_w(0.0)
                .max_w(440.0)
                .align(Align::End),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn render_list_row(
    app: &RustyMtpApp,
    side: PaneSide,
    idx: usize,
    entry: &FileEntry,
    pane_active: bool,
    theme: &ThemeColors,
) -> El {
    let cfg = &app.config;
    let row_h = cfg.row_height();
    let font_px = cfg.font_size;
    let icon_px = cfg.list_icon_size;
    let meta_font = (font_px - 1.0).max(10.0);

    let selected = app.pane(side).selected_ids.contains(&entry.id);
    let is_folder_hover = app
        .folder_drop_hover
        .as_ref()
        .is_some_and(|(s, id)| *s == side && id == &entry.id);

    let bg = if is_folder_hover {
        theme.accent.alpha(0.18)
    } else if selected {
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
    let tip = if entry.is_folder {
        format!("{}\nFolder · {}", entry.name, entry.modified_display)
    } else {
        format!(
            "{}\n{} · {} · {}",
            entry.name, size_text, entry.modified_display, entry.kind_label
        )
    };

    let entry_id = entry.id.clone();
    let drag_id = entry.id.clone();
    let press_id = entry.id.clone();
    let open_id = entry.id.clone();
    let menu_id = entry.id.clone();
    let preview_label = if app.pane(side).selected_ids.contains(&entry.id)
        && app.pane(side).selected_ids.len() > 1
    {
        format!("Copy {} items", app.pane(side).selected_ids.len())
    } else {
        format!("Copy '{}'", entry.name)
    };

    let mut row_el = row()
        .key(side.row_key(&entry_id))
        .role("listitem")
        .label(entry.name.clone())
        .h(row_h)
        .w_full()
        .center_y()
        .clip_x()
        .px(8.0)
        .gap(8.0)
        .fill(bg)
        .cursor(Cursor::Pointer)
        .help(tip)
        .on_drag_payload(move |this: &RustyMtpApp| this.drag_payload_for(side, &drag_id))
        .drag_preview_label(preview_label)
        .on_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
            this.active_pane = side;
            this.appearance_open = false;
            let mods = tx.mods();
            this.pane_mut(side)
                .select_by_id(&press_id, mods.shift, mods.cmd || mods.ctrl);
        })
        .on_double_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
            this.active_pane = side;
            this.pane_mut(side).select_by_id(&open_id, false, false);
            this.open_entry_by_id(side, &open_id, tx);
        })
        .on_secondary_press(move |this: &mut RustyMtpApp, press, tx| {
            this.open_entry_context_menu(side, menu_id.clone(), press, tx);
        });

    if !selected {
        row_el = row_el.hover_fill(theme.bg_row_hover);
    }

    if entry.is_folder {
        let folder_id_hover = entry.id.clone();
        let folder_id_drop = entry.id.clone();
        let folder_handle_drop = entry.handle;
        row_el = row_el
            .accepts_payload(move |_: &RustyMtpApp, payload| {
                payload
                    .downcast_ref::<PaneDragData>()
                    .is_some_and(|p| p.source_side != side)
            })
            .on_payload_hover(move |this: &mut RustyMtpApp, hover, _| {
                if matches!(hover.phase(), rune::PayloadHoverPhase::Leave) {
                    if this
                        .folder_drop_hover
                        .as_ref()
                        .is_some_and(|(s, id)| *s == side && id == &folder_id_hover)
                    {
                        this.folder_drop_hover = None;
                    }
                } else {
                    this.folder_drop_hover = Some((side, folder_id_hover.clone()));
                }
            })
            .on_payload_drop_as(move |this: &mut RustyMtpApp, data: &PaneDragData, _, _| {
                this.pane_drop_hover = None;
                this.folder_drop_hover = None;
                if data.source_side != side {
                    match side {
                        PaneSide::Local => this.enqueue_transfers_with_options(
                            data.source_side,
                            data.items.clone(),
                            Some(PathBuf::from(&folder_id_drop)),
                            None,
                            this.config.conflict_policy,
                        ),
                        PaneSide::Device => this.enqueue_transfers_with_options(
                            data.source_side,
                            data.items.clone(),
                            None,
                            Some(folder_handle_drop),
                            this.config.conflict_policy,
                        ),
                    }
                }
            });

        if side == PaneSide::Device {
            let folder_id_ext = entry.id.clone();
            row_el = row_el
                .on_drop_hover(move |this: &mut RustyMtpApp, over, _| {
                    if over {
                        this.folder_drop_hover = Some((PaneSide::Device, folder_id_ext.clone()));
                    } else if this
                        .folder_drop_hover
                        .as_ref()
                        .is_some_and(|(s, id)| *s == PaneSide::Device && id == &folder_id_ext)
                    {
                        this.folder_drop_hover = None;
                    }
                })
                .on_drop_files(move |this: &mut RustyMtpApp, files, _| {
                    this.pane_drop_hover = None;
                    this.folder_drop_hover = None;
                    this.enqueue_external_uploads(files, Some(folder_handle_drop));
                });
        }
    }

    let name_weight = if entry.is_folder { 500.0 } else { 400.0 };
    row_el = row_el.child(
        row()
            .grow(1.0)
            .min_w(0.0)
            .center_y()
            .gap(8.0)
            .clip_x()
            .child(render_file_icon(entry.kind, icon_px, theme))
            .child(
                text(entry.name.clone())
                    .font(TextStyle::new(font_px, name_weight))
                    .color(theme.text_primary)
                    .truncate_middle()
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden(),
            ),
    );

    if cfg.columns.size {
        let mut st = TextStyle::new(meta_font, 400.0);
        if cfg.mono_numbers {
            st = st.mono();
        }
        row_el = row_el.child(
            text(size_text)
                .w(cfg.column_widths.size)
                .align(Align::End)
                .font(st)
                .color(theme.text_secondary)
                .truncate()
                .a11y_hidden(),
        );
    }

    if cfg.columns.modified {
        let mut st = TextStyle::new(meta_font, 400.0);
        if cfg.mono_numbers {
            st = st.mono();
        }
        row_el = row_el.child(
            text(entry.modified_display.clone())
                .w(cfg.column_widths.modified)
                .align(Align::End)
                .font(st)
                .color(theme.text_muted)
                .truncate()
                .a11y_hidden(),
        );
    }

    if cfg.columns.kind {
        row_el = row_el.child(
            text(entry.kind_label.clone())
                .w(cfg.column_widths.kind)
                .align(Align::End)
                .font(TextStyle::new(meta_font, 400.0))
                .color(theme.text_muted)
                .truncate()
                .a11y_hidden(),
        );
    }

    row_el.child(el().w(20.0))
}

fn render_grid_row(
    app: &RustyMtpApp,
    side: PaneSide,
    row_idx: usize,
    grid_cols: usize,
    pane_active: bool,
    theme: &ThemeColors,
) -> El {
    let cols = grid_cols.max(1);
    let pane = app.pane(side);
    let cfg = &app.config;
    let start = row_idx * cols;
    let icon_px = cfg.grid_icon_size;
    let font_px = cfg.font_size;
    let tile_h = (icon_px + font_px * 2.4 + 24.0).round();

    let mut tiles = row()
        .key(format!("{}-grow-{row_idx}", side.row_key_prefix()))
        .w_full()
        .px(8.0)
        .py(4.0)
        .gap(8.0);

    for col_idx in 0..cols {
        let idx = start + col_idx;
        if let Some(entry) = pane.visible_entries.get(idx) {
            let selected = pane.selected_ids.contains(&entry.id);
            let is_folder_hover = app
                .folder_drop_hover
                .as_ref()
                .is_some_and(|(s, id)| *s == side && id == &entry.id);
            let bg = if is_folder_hover {
                theme.accent.alpha(0.18)
            } else if selected {
                if pane_active {
                    theme.bg_row_selected
                } else {
                    theme.bg_row_selected_inactive
                }
            } else {
                theme.bg_pane_header
            };
            let tip = if entry.is_folder {
                format!("{}\nFolder", entry.name)
            } else {
                format!("{}\n{} · {}", entry.name, format_size(entry.size), entry.kind_label)
            };
            let drag_id = entry.id.clone();
            let press_id = entry.id.clone();
            let open_id = entry.id.clone();
            let menu_id = entry.id.clone();
            let preview_label = if pane.selected_ids.contains(&entry.id)
                && pane.selected_ids.len() > 1
            {
                format!("Copy {} items", pane.selected_ids.len())
            } else {
                format!("Copy '{}'", entry.name)
            };

            let mut tile = col()
                .key(side.row_key(&entry.id))
                .role("listitem")
                .label(entry.name.clone())
                .grow(1.0)
                .min_w(0.0)
                .h(tile_h)
                .padding(8.0)
                .radius(6.0)
                .fill(bg)
                .border(
                    1.0,
                    if is_folder_hover {
                        theme.accent
                    } else if selected {
                        theme.border_focus
                    } else {
                        theme.border
                    },
                )
                .center()
                .gap(6.0)
                .clip_soft(0.0)
                .cursor(Cursor::Pointer)
                .help(tip)
                .on_drag_payload(move |this: &RustyMtpApp| this.drag_payload_for(side, &drag_id))
                .drag_preview_label(preview_label)
                .on_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
                    this.active_pane = side;
                    this.appearance_open = false;
                    let mods = tx.mods();
                    this.pane_mut(side)
                        .select_by_id(&press_id, mods.shift, mods.cmd || mods.ctrl);
                })
                .on_double_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
                    this.active_pane = side;
                    this.pane_mut(side).select_by_id(&open_id, false, false);
                    this.open_entry_by_id(side, &open_id, tx);
                })
                .on_secondary_press(move |this: &mut RustyMtpApp, press, tx| {
                    this.open_entry_context_menu(side, menu_id.clone(), press, tx);
                })
                .child(render_file_icon(entry.kind, icon_px, theme))
                .child(
                    text(entry.name.clone())
                        .w_full()
                        .min_w(0.0)
                        .align(Align::Center)
                        .font(TextStyle::new(font_px, 400.0))
                        .color(theme.text_primary)
                        .truncate_middle()
                        .a11y_hidden(),
                );
            if entry.is_folder {
                let folder_id_hover = entry.id.clone();
                let folder_id_drop = entry.id.clone();
                let folder_handle_drop = entry.handle;
                tile = tile
                    .accepts_payload(move |_: &RustyMtpApp, payload| {
                        payload
                            .downcast_ref::<PaneDragData>()
                            .is_some_and(|p| p.source_side != side)
                    })
                    .on_payload_hover(move |this: &mut RustyMtpApp, hover, _| {
                        if matches!(hover.phase(), rune::PayloadHoverPhase::Leave) {
                            if this
                                .folder_drop_hover
                                .as_ref()
                                .is_some_and(|(s, id)| *s == side && id == &folder_id_hover)
                            {
                                this.folder_drop_hover = None;
                            }
                        } else {
                            this.folder_drop_hover = Some((side, folder_id_hover.clone()));
                        }
                    })
                    .on_payload_drop_as(move |this: &mut RustyMtpApp, data: &PaneDragData, _, _| {
                        this.pane_drop_hover = None;
                        this.folder_drop_hover = None;
                        if data.source_side != side {
                            match side {
                                PaneSide::Local => this.enqueue_transfers_with_options(
                                    data.source_side,
                                    data.items.clone(),
                                    Some(PathBuf::from(&folder_id_drop)),
                                    None,
                                    this.config.conflict_policy,
                                ),
                                PaneSide::Device => this.enqueue_transfers_with_options(
                                    data.source_side,
                                    data.items.clone(),
                                    None,
                                    Some(folder_handle_drop),
                                    this.config.conflict_policy,
                                ),
                            }
                        }
                    });

                if side == PaneSide::Device {
                    let folder_id_ext = entry.id.clone();
                    tile = tile
                        .on_drop_hover(move |this: &mut RustyMtpApp, over, _| {
                            if over {
                                this.folder_drop_hover =
                                    Some((PaneSide::Device, folder_id_ext.clone()));
                            } else if this
                                .folder_drop_hover
                                .as_ref()
                                .is_some_and(|(s, id)| {
                                    *s == PaneSide::Device && id == &folder_id_ext
                                })
                            {
                                this.folder_drop_hover = None;
                            }
                        })
                        .on_drop_files(move |this: &mut RustyMtpApp, files, _| {
                            this.pane_drop_hover = None;
                            this.folder_drop_hover = None;
                            this.enqueue_external_uploads(files, Some(folder_handle_drop));
                        });
                }
            }
            if !selected {
                tile = tile.hover_fill(theme.bg_row_hover);
            }
            tiles = tiles.child(tile);
        } else {
            tiles = tiles.child(el().grow(1.0).min_w(0.0));
        }
    }

    tiles
}

fn nav_icon_btn(
    key: String,
    label: &'static str,
    enabled: bool,
    theme: &ThemeColors,
    on_press: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    let mut btn = row()
        .key(key)
        .label(label)
        .px(6.0)
        .py(1.5)
        .radius(4.0)
        .fill(theme.bg_badge)
        .on_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
            if enabled {
                on_press(this, tx);
            }
        })
        .child(
            text(label)
                .font(TextStyle::new(11.5, 400.0))
                .color(if enabled {
                    theme.text_primary
                } else {
                    theme.text_muted
                })
                .a11y_hidden(),
        );
    if enabled {
        btn = btn
            .cursor(Cursor::Pointer)
            .hover_fill(theme.bg_row_hover);
    }
    btn
}

fn small_action_btn(
    key: String,
    label: impl Into<String>,
    enabled: bool,
    theme: &ThemeColors,
    on_press: impl Fn(&mut RustyMtpApp, &mut Tx) + 'static,
) -> El {
    let label = label.into();
    let mut btn = row()
        .key(key)
        .label(label.clone())
        .px(6.0)
        .py(1.5)
        .radius(4.0)
        .fill(theme.bg_badge)
        .on_press(move |this: &mut RustyMtpApp, tx: &mut Tx| {
            if enabled {
                on_press(this, tx);
            }
        })
        .child(
            text(label)
                .font(TextStyle::new(11.0, 400.0))
                .color(if enabled {
                    theme.text_secondary
                } else {
                    theme.text_muted
                })
                .nowrap()
                .a11y_hidden(),
        );
    if enabled {
        btn = btn
            .cursor(Cursor::Pointer)
            .hover_fill(theme.bg_row_hover);
    }
    btn
}

#[allow(clippy::too_many_arguments)]
fn header_col_with_resizer(
    col_key: String,
    resizer_key: String,
    width: f32,
    label: String,
    resize_col: ResizeCol,
    side: PaneSide,
    sort_key: SortKey,
    theme: &ThemeColors,
) -> El {
    let current_width = width;
    row()
        .w(width)
        .center_y()
        .clip_x()
        .child(
            row()
                .key(resizer_key)
                .label("Resize column")
                .size(6.0, 14.0)
                .center()
                .hover_fill(theme.bg_row_hover)
                .cursor(Cursor::ResizeColumn)
                .on_drag(move |this: &mut RustyMtpApp, drag, _| match drag.phase {
                    Phase::Down => {
                        drag.data = current_width;
                    }
                    Phase::Move | Phase::Up => {
                        let new_w = drag.data - drag.dx;
                        match resize_col {
                            ResizeCol::Size => this.config.column_widths.size = new_w,
                            ResizeCol::Modified => this.config.column_widths.modified = new_w,
                            ResizeCol::Kind => this.config.column_widths.kind = new_w,
                        }
                        this.config.clamp();
                        if drag.phase == Phase::Up {
                            this.save_config();
                        }
                    }
                })
                .child(el().size(1.0, 10.0).fill(theme.divider)),
        )
        .child(
            row()
                .key(col_key)
                .label(label.clone())
                .grow(1.0)
                .min_w(0.0)
                .justify_end()
                .cursor(Cursor::Pointer)
                .on_press(move |this: &mut RustyMtpApp| this.set_sort(side, sort_key))
                .child(
                    text(label)
                        .align(Align::End)
                        .font(TextStyle::new(11.0, 600.0))
                        .color(theme.text_secondary)
                        .truncate()
                        .w_full()
                        .a11y_hidden(),
                ),
        )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;

    fn test_app() -> RustyMtpApp {
        let mut app = RustyMtpApp::new(false, true);
        RustyMtpApp::apply_mock_scene(&mut app);
        app
    }

    #[test]
    fn headless_runtime_renders_mock_scene_and_toggles_ui_controls() {
        let mut rt = Runtime::new(
            test_app(),
            RustyMtpApp::view,
            (1280.0, 780.0),
            Env::new(true, 1.0),
        );
        rt.on_key = Some(RustyMtpApp::on_key);
        rt.frame(0.0);

        assert!(rt.find("top-toolbar").is_some());
        assert!(rt.find("places-sidebar").is_some());
        assert!(rt.find("pane-local").is_some());
        assert!(rt.find("pane-device").is_some());
        assert!(!rt.state.appearance_open);

        // Toggle Settings popover open via Settings button
        let (x, y) = rt.find("settings-popover-btn").expect("settings button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.appearance_open);
        assert!(rt.find("settings-popover").is_some());

        // Toggle Mock Device checkbox off/on
        assert!(rt.state.config.show_mock_device);
        let (cx, cy) = rt.find("chk-show-mock").expect("show mock checkbox");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.0);
        assert!(!rt.state.config.show_mock_device);

        // Switch theme to Light
        let (lx, ly) = rt.find("theme-light").expect("theme light button");
        rt.pointer_down(lx, ly);
        rt.pointer_up(lx, ly);
        rt.frame(0.0);
        assert_eq!(rt.state.config.theme, ThemeMode::Light);

        // Close Settings popover cleanly before clicking toolbar controls
        let (clx, cly) = rt.find("close-settings").expect("close settings button");
        rt.pointer_down(clx, cly);
        rt.pointer_up(clx, cly);
        rt.frame(0.0);
        assert!(!rt.state.appearance_open);

        // Collapse Places sidebar
        let (sx, sy) = rt.find("toggle-sidebar").expect("places button");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(!rt.state.config.show_sidebar);
        assert!(rt.find("places-sidebar").is_none());
    }

    #[test]
    fn headless_runtime_supports_grid_mode_and_transfer_drawer() {
        let mut rt = Runtime::new(
            test_app(),
            RustyMtpApp::view,
            (1280.0, 780.0),
            Env::new(true, 1.0),
        );
        rt.on_key = Some(RustyMtpApp::on_key);
        rt.frame(0.0);

        let (gx, gy) = rt.find("view-grid").expect("grid button");
        rt.pointer_down(gx, gy);
        rt.pointer_up(gx, gy);
        rt.frame(0.0);
        assert_eq!(rt.state.config.view_mode, ViewMode::Grid);
        assert!(rt.find("grid-local").is_some());
        assert!(rt.find("grid-device").is_some());

        let (tx_x, tx_y) = rt.find("toggle-transfers").expect("transfers button");
        rt.pointer_down(tx_x, tx_y);
        rt.pointer_up(tx_x, tx_y);
        rt.frame(0.0);
        assert!(rt.state.transfer_drawer_open);
        assert!(rt.find("transfer-drawer").is_some());
    }

    #[test]
    fn native_menu_places_app_items_in_app_menu_without_duplicates() {
        let items = RustyMtpApp::native_menu_items();
        assert!(items.iter().all(|item| {
            !matches!(item.location(), rune::MenuLocation::Named(name) if name == "rustyMTP")
        }));
        for app_id in ["app-settings", "app-check-updates", "app-cycle-theme"] {
            let found = items
                .iter()
                .find(|item| item.item_id() == app_id)
                .expect("app menu item should exist");
            assert_eq!(found.location(), &rune::MenuLocation::App);
        }
        assert!(items.iter().all(|item| item.item_id() != "edit-select-all"));
        assert!(items.iter().all(|item| item.item_id() != "file-close"));
    }

    #[test]
    fn compute_grid_columns_uses_each_panes_width_fraction() {
        let cfg = AppConfig::default();
        let wide_cols = compute_grid_columns(&cfg, 1280.0, 0.75);
        let narrow_cols = compute_grid_columns(&cfg, 1280.0, 0.25);
        assert!(wide_cols > narrow_cols);
    }

    #[test]
    fn filter_button_clears_and_escape_cancels_inactive_pane_input() {
        let mut rt = Runtime::new(
            test_app(),
            RustyMtpApp::view,
            (1280.0, 780.0),
            Env::new(true, 1.0),
        );
        rt.on_key = Some(RustyMtpApp::on_key);
        rt.frame(0.0);

        // Open filter on Device pane and type a filter query
        let (fx, fy) = rt.find("dev-filter").expect("device filter button");
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);
        assert!(rt.state.device_pane.filter_active);

        rt.state.device_pane.filter_input.text = "DCIM".into();
        let cfg = rt.state.config.clone();
        rt.state.device_pane.recompute_visible(&cfg);
        assert_eq!(rt.state.device_pane.visible_entries.len(), 1);

        // Clicking Filter again should close & clear filter and restore entries
        rt.frame(0.0);
        let (fx2, fy2) = rt.find("dev-filter").expect("device filter button");
        rt.pointer_down(fx2, fy2);
        rt.pointer_up(fx2, fy2);
        rt.frame(0.0);
        assert!(!rt.state.device_pane.filter_active);
        assert!(rt.state.device_pane.filter_input.text.is_empty());
        assert_eq!(rt.state.device_pane.visible_entries.len(), 7);

        // Switch active_pane to Local while leaving an active input on Device, then press Escape
        rt.state.device_pane.filter_active = true;
        rt.state.device_pane.filter_input.text = "Pictures".into();
        rt.state.active_pane = PaneSide::Local;
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(0.0);
        assert!(!rt.state.device_pane.filter_active);
        assert!(rt.state.device_pane.filter_input.text.is_empty());
    }

    #[test]
    fn grid_mode_arrow_keys_move_by_column_and_row_stride() {
        let mut app = test_app();
        app.config.view_mode = ViewMode::Grid;
        app.config.window_width = 1280.0;
        app.active_pane = PaneSide::Device;
        app.device_pane.select_single(0);

        let cols = compute_grid_columns(
            &app.config,
            app.config.window_width,
            app.pane_width_fraction(PaneSide::Device),
        );
        assert!(cols >= 2);

        let mut rt = Runtime::new(app, RustyMtpApp::view, (1280.0, 780.0), Env::new(true, 1.0));
        rt.on_key = Some(RustyMtpApp::on_key);
        rt.frame(0.0);

        let no_mods = rune::Mods::default();
        rt.key(KeyEvent {
            key: Key::Right,
            mods: no_mods,
        });
        rt.frame(0.0);
        assert_eq!(rt.state.device_pane.cursor_index, Some(1));

        rt.key(KeyEvent {
            key: Key::Down,
            mods: no_mods,
        });
        rt.frame(0.0);
        assert_eq!(rt.state.device_pane.cursor_index, Some(1 + cols));

        rt.key(KeyEvent {
            key: Key::Up,
            mods: no_mods,
        });
        rt.frame(0.0);
        assert_eq!(rt.state.device_pane.cursor_index, Some(1));

        rt.key(KeyEvent {
            key: Key::Left,
            mods: no_mods,
        });
        rt.frame(0.0);
        assert_eq!(rt.state.device_pane.cursor_index, Some(0));
    }
}
