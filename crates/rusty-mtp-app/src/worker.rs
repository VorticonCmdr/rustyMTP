use std::collections::{HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::{DateTime, Local};
use pollster::block_on;
use rusty_mtp::transport::mock::{MockOptions, MockTransport};
use rusty_mtp::{
    CancelToken, MtpError, MtpHotplugEvent, MtpHotplugWatcher, MtpSession, NusbTransport,
    ObjectEntry, ObjectFormat, StorageInfo, list_mtp_devices,
};

use crate::config::ConflictPolicy;
use crate::fs_source::{FileEntry, object_to_file_entry};
use crate::transfer::{TransferRequest, TransferStatus, unique_renamed_name};
use crate::ui::pane::DeviceCrumb;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

/// USB device discovered during scanning.
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub index: usize,
    pub label: String,
}

/// Commands sent from the UI thread to the background MTP worker.
#[derive(Debug)]
pub enum WorkerCommand {
    ScanDevices {
        auto_connect: bool,
    },
    HotplugUpdate {
        has_attach: bool,
    },
    KillPtpCameraAndRetry,
    RefreshStorages,
    NavigateDevicePath {
        storage_id: u32,
        segments: Vec<String>,
    },
    ConnectLive {
        device_index: usize,
    },
    ConnectMock,
    Disconnect,
    ListDir {
        request_id: u64,
        storage_id: u32,
        parent: Option<u32>,
        cancel: CancelToken,
    },
    CreateFolder {
        storage_id: u32,
        parent: Option<u32>,
        name: String,
    },
    Rename {
        handle: u32,
        new_name: String,
        storage_id: u32,
        parent: Option<u32>,
    },
    Delete {
        handles: Vec<u32>,
        storage_id: u32,
        parent: Option<u32>,
    },
    Transfer(TransferRequest),
    Shutdown,
}

/// Events emitted by the background MTP worker back to the UI thread.
#[derive(Debug)]
pub enum WorkerEvent {
    DevicesScanned {
        devices: Vec<DiscoveredDevice>,
    },
    Connecting {
        label: String,
    },
    Connected {
        is_mock: bool,
        device_label: String,
        storages: Vec<StorageInfo>,
    },
    StoragesUpdated {
        storages: Vec<StorageInfo>,
    },
    Disconnected,
    ConnectionError {
        is_interface_busy: bool,
        message: String,
    },
    DirBatch {
        request_id: u64,
        storage_id: u32,
        parent: Option<u32>,
        entries: Vec<FileEntry>,
        loaded: usize,
        total: usize,
    },
    DirListed {
        request_id: u64,
        storage_id: u32,
        parent: Option<u32>,
        entries: Vec<FileEntry>,
    },
    DevicePathResolved {
        path: Vec<DeviceCrumb>,
        entries: Vec<FileEntry>,
        missing_segment: Option<String>,
    },
    DirError {
        message: String,
    },
    MutationComplete {
        message: String,
        storage_id: u32,
        parent: Option<u32>,
    },
    MutationError {
        message: String,
    },
    TransferStarted {
        job_id: u64,
        total_bytes: u64,
    },
    TransferProgress {
        job_id: u64,
        bytes_transferred: u64,
        total_bytes: u64,
        speed_bps: f64,
    },
    TransferFinished {
        job_id: u64,
        status: TransferStatus,
        refresh_local: bool,
        refresh_device: bool,
    },
}

type WakeHook = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

#[derive(Clone)]
struct EventSink {
    tx: Sender<WorkerEvent>,
    waker: WakeHook,
}

impl EventSink {
    fn send(&self, event: WorkerEvent) -> Result<(), mpsc::SendError<WorkerEvent>> {
        let res = self.tx.send(event);
        if res.is_ok() {
            if let Ok(guard) = self.waker.lock() {
                if let Some(wake) = guard.as_ref() {
                    wake();
                }
            }
        }
        res
    }
}

/// Owning handle to the background MTP worker thread.
pub struct MtpWorkerHandle {
    cmd_tx: Sender<WorkerCommand>,
    event_rx: Receiver<WorkerEvent>,
    queue_paused: Arc<AtomicBool>,
    last_list_cancel: Mutex<Option<CancelToken>>,
    waker: WakeHook,
    join: Option<JoinHandle<()>>,
}

impl MtpWorkerHandle {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let queue_paused = Arc::new(AtomicBool::new(false));
        let waker: WakeHook = Arc::new(Mutex::new(None));
        let sink = EventSink {
            tx: event_tx,
            waker: Arc::clone(&waker),
        };

        let worker_paused = Arc::clone(&queue_paused);
        let join = thread::Builder::new()
            .name("rustymtp-worker".into())
            .spawn(move || worker_loop(cmd_rx, sink, worker_paused))
            .expect("spawn MTP worker thread");

        let hotplug_tx = cmd_tx.clone();
        let _ = thread::Builder::new()
            .name("rustymtp-hotplug".into())
            .spawn(move || hotplug_watch_loop(hotplug_tx));

        Self {
            cmd_tx,
            event_rx,
            queue_paused,
            last_list_cancel: Mutex::new(None),
            waker,
            join: Some(join),
        }
    }

    pub fn set_waker(&self, f: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut guard) = self.waker.lock() {
            *guard = Some(Arc::new(f));
        }
    }

    pub fn send(&self, cmd: WorkerCommand) {
        if let WorkerCommand::ListDir { cancel, .. } = &cmd {
            if let Ok(mut guard) = self.last_list_cancel.lock() {
                if let Some(prev) = guard.replace(cancel.clone()) {
                    prev.cancel();
                }
            }
        }
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn set_queue_paused(&self, paused: bool) {
        self.queue_paused.store(paused, Ordering::Relaxed);
    }

    pub fn try_recv_all(&self) -> Vec<WorkerEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

impl Drop for MtpWorkerHandle {
    fn drop(&mut self) {
        self.queue_paused.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.last_list_cancel.lock() {
            if let Some(prev) = guard.take() {
                prev.cancel();
            }
        }
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn hotplug_watch_loop(cmd_tx: Sender<WorkerCommand>) {
    let Ok(mut watcher) = MtpHotplugWatcher::new() else {
        return;
    };
    while let Some(first) = block_on(watcher.next_event()) {
        let mut has_attach = matches!(first, MtpHotplugEvent::Connected(_));
        // Coalesce rapid USB re-enumeration bursts over a 350ms debounce window.
        let deadline = Instant::now() + Duration::from_millis(350);
        while Instant::now() < deadline {
            while let Some(ev) = watcher.try_next_event() {
                has_attach |= matches!(ev, MtpHotplugEvent::Connected(_));
            }
            thread::sleep(Duration::from_millis(25));
        }
        while let Some(ev) = watcher.try_next_event() {
            has_attach |= matches!(ev, MtpHotplugEvent::Connected(_));
        }
        if cmd_tx.send(WorkerCommand::HotplugUpdate { has_attach }).is_err() {
            break;
        }
    }
}

enum ActiveSession {
    None,
    Live(MtpSession<NusbTransport>),
    Mock(MtpSession<MockTransport>),
}

impl ActiveSession {
    fn is_connected(&self) -> bool {
        !matches!(self, Self::None)
    }

    fn device_label(&self) -> String {
        match self {
            Self::None => "Disconnected".into(),
            Self::Live(s) => {
                let info = s.device_info();
                format!("{} {}", info.manufacturer, info.model)
                    .trim()
                    .to_owned()
            }
            Self::Mock(s) => {
                let info = s.device_info();
                format!("{} {} (Mock)", info.manufacturer, info.model)
            }
        }
    }

    fn close_current(&mut self) {
        match std::mem::replace(self, Self::None) {
            Self::None => {}
            Self::Live(s) => {
                let _ = block_on(s.close());
            }
            Self::Mock(s) => {
                let _ = block_on(s.close());
            }
        }
    }

    fn storages(&mut self) -> rusty_mtp::Result<Vec<StorageInfo>> {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.storages()),
            Self::Mock(s) => block_on(s.storages()),
        }
    }

    fn list_dir(&mut self, storage_id: u32, parent: Option<u32>) -> rusty_mtp::Result<Vec<ObjectEntry>> {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.list_dir(storage_id, parent)),
            Self::Mock(s) => block_on(s.list_dir(storage_id, parent)),
        }
    }

    fn list_dir_streaming<F>(
        &mut self,
        storage_id: u32,
        parent: Option<u32>,
        cancel: &CancelToken,
        on_batch: F,
    ) -> rusty_mtp::Result<Vec<ObjectEntry>>
    where
        F: FnMut(&[ObjectEntry], usize, usize) + Send,
    {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.list_dir_streaming(storage_id, parent, cancel, on_batch)),
            Self::Mock(s) => block_on(s.list_dir_streaming(storage_id, parent, cancel, on_batch)),
        }
    }

    fn supports_partial_download(&self, total_size: u64) -> bool {
        match self {
            Self::None => false,
            Self::Live(s) => s.supports_partial_download(total_size),
            Self::Mock(s) => s.supports_partial_download(total_size),
        }
    }

    fn create_folder(
        &mut self,
        storage_id: u32,
        parent: Option<u32>,
        name: &str,
    ) -> rusty_mtp::Result<u32> {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.create_folder(storage_id, parent, name)),
            Self::Mock(s) => block_on(s.create_folder(storage_id, parent, name)),
        }
    }

    fn rename(&mut self, handle: u32, new_name: &str) -> rusty_mtp::Result<()> {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.rename(handle, new_name)),
            Self::Mock(s) => block_on(s.rename(handle, new_name)),
        }
    }

    fn delete(&mut self, handle: u32) -> rusty_mtp::Result<()> {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.delete(handle)),
            Self::Mock(s) => block_on(s.delete(handle)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_stream_with_modified<F>(
        &mut self,
        storage_id: u32,
        parent: Option<u32>,
        filename: &str,
        total_size: u64,
        date_modified: Option<&str>,
        cancel: &CancelToken,
        read_chunk: F,
    ) -> rusty_mtp::Result<u32>
    where
        F: FnMut(&mut [u8], rusty_mtp::TransferProgress) -> rusty_mtp::Result<usize> + Send,
    {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.upload_stream_with_modified(
                storage_id,
                parent,
                filename,
                total_size,
                date_modified,
                cancel,
                read_chunk,
            )),
            Self::Mock(s) => block_on(s.upload_stream_with_modified(
                storage_id,
                parent,
                filename,
                total_size,
                date_modified,
                cancel,
                read_chunk,
            )),
        }
    }

    fn download_stream_from<F>(
        &mut self,
        handle: u32,
        start_offset: u64,
        total_size: u64,
        cancel: &CancelToken,
        on_chunk: F,
    ) -> rusty_mtp::Result<u64>
    where
        F: FnMut(&[u8], rusty_mtp::TransferProgress) -> rusty_mtp::Result<()> + Send,
    {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => {
                block_on(s.download_stream_from(handle, start_offset, total_size, cancel, on_chunk))
            }
            Self::Mock(s) => {
                block_on(s.download_stream_from(handle, start_offset, total_size, cancel, on_chunk))
            }
        }
    }
}

fn run_cmd_safely(
    cmd: WorkerCommand,
    session: &mut ActiveSession,
    event_tx: &EventSink,
) {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handle_worker_command(cmd, session, event_tx);
    }));
    if let Err(payload) = res {
        let panic_msg = if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "unexpected worker panic".to_owned()
        };
        let _ = event_tx.send(WorkerEvent::ConnectionError {
            is_interface_busy: false,
            message: format!("Worker recovered from error: {panic_msg}"),
        });
    }
}

fn transfer_cancel_and_id(req: &TransferRequest) -> (u64, &CancelToken) {
    match req {
        TransferRequest::Upload { job_id, cancel, .. } => (*job_id, cancel),
        TransferRequest::Download { job_id, cancel, .. } => (*job_id, cancel),
    }
}

fn emit_transfer_cancelled(job_id: u64, event_tx: &EventSink) {
    let _ = event_tx.send(WorkerEvent::TransferFinished {
        job_id,
        status: TransferStatus::Cancelled,
        refresh_local: false,
        refresh_device: false,
    });
}

fn cancel_all_pending_transfers(
    pending: &mut VecDeque<TransferRequest>,
    event_tx: &EventSink,
) {
    while let Some(req) = pending.pop_front() {
        let (job_id, _) = transfer_cancel_and_id(&req);
        emit_transfer_cancelled(job_id, event_tx);
    }
}

fn purge_cancelled_transfers(
    pending: &mut VecDeque<TransferRequest>,
    event_tx: &EventSink,
) {
    let total = pending.len();
    for _ in 0..total {
        if let Some(req) = pending.pop_front() {
            let (job_id, cancel) = transfer_cancel_and_id(&req);
            if cancel.is_cancelled() {
                emit_transfer_cancelled(job_id, event_tx);
            } else {
                pending.push_back(req);
            }
        }
    }
}

fn worker_loop(
    cmd_rx: Receiver<WorkerCommand>,
    event_tx: EventSink,
    queue_paused: Arc<AtomicBool>,
) {
    let mut session = ActiveSession::None;
    let mut pending_transfers: VecDeque<TransferRequest> = VecDeque::new();

    'main_loop: loop {
        if pending_transfers.is_empty() {
            let Ok(cmd) = cmd_rx.recv() else {
                break;
            };
            match cmd {
                WorkerCommand::Shutdown => break,
                WorkerCommand::Transfer(req) => pending_transfers.push_back(req),
                other => run_cmd_safely(other, &mut session, &event_tx),
            }
            continue;
        }

        // Always prioritize non-transfer commands (ListDir, RefreshStorages, Disconnect, etc.)
        // even when the transfer queue is paused.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WorkerCommand::Shutdown => break 'main_loop,
                WorkerCommand::Transfer(req) => pending_transfers.push_back(req),
                WorkerCommand::Disconnect => {
                    cancel_all_pending_transfers(&mut pending_transfers, &event_tx);
                    run_cmd_safely(WorkerCommand::Disconnect, &mut session, &event_tx);
                }
                other => run_cmd_safely(other, &mut session, &event_tx),
            }
        }

        if queue_paused.load(Ordering::Relaxed) {
            purge_cancelled_transfers(&mut pending_transfers, &event_tx);
            if pending_transfers.is_empty() {
                continue;
            }
            match cmd_rx.recv_timeout(Duration::from_millis(60)) {
                Ok(WorkerCommand::Shutdown) => break 'main_loop,
                Ok(WorkerCommand::Transfer(req)) => pending_transfers.push_back(req),
                Ok(WorkerCommand::Disconnect) => {
                    cancel_all_pending_transfers(&mut pending_transfers, &event_tx);
                    run_cmd_safely(WorkerCommand::Disconnect, &mut session, &event_tx);
                }
                Ok(other) => run_cmd_safely(other, &mut session, &event_tx),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break 'main_loop,
            }
        } else if let Some(req) = pending_transfers.pop_front() {
            run_cmd_safely(WorkerCommand::Transfer(req), &mut session, &event_tx);
        }
    }

    session.close_current();
}

fn handle_worker_command(
    cmd: WorkerCommand,
    session: &mut ActiveSession,
    event_tx: &EventSink,
) {
    match cmd {
        WorkerCommand::Shutdown => {}
        WorkerCommand::Disconnect => {
            session.close_current();
            let _ = event_tx.send(WorkerEvent::Disconnected);
        }
        WorkerCommand::ConnectMock => {
            session.close_current();
            let transport = MockTransport::sample_android(MockOptions::default());
            transport.add_virtual_large_file(
                0x0001_0001,
                0,
                "4K_Drone_Backup.mp4",
                6 * 1024 * 1024 * 1024 + 314_572_800,
            );
            match block_on(MtpSession::open(transport)) {
                Ok(opened) => {
                    *session = ActiveSession::Mock(opened);
                    emit_connected(session, true, event_tx);
                }
                Err(err) => emit_connection_error(err, event_tx),
            }
        }
        WorkerCommand::ScanDevices { auto_connect } => {
            match block_on(list_mtp_devices()) {
                Ok(raw_devices) => {
                    let discovered: Vec<DiscoveredDevice> = raw_devices
                        .iter()
                        .enumerate()
                        .map(|(index, (desc, _))| {
                            let label = match (&desc.manufacturer, &desc.product) {
                                (Some(m), Some(p)) => format!("{m} {p}"),
                                (None, Some(p)) => p.clone(),
                                _ => format!("{:04x}:{:04x}", desc.vendor_id, desc.product_id),
                            };
                            DiscoveredDevice { index, label }
                        })
                        .collect();
                    let _ = event_tx.send(WorkerEvent::DevicesScanned {
                        devices: discovered,
                    });
                    if auto_connect && !session.is_connected() {
                        if let Some((desc, info)) = raw_devices.into_iter().next() {
                            let label = match (&desc.manufacturer, &desc.product) {
                                (Some(m), Some(p)) => format!("{m} {p}"),
                                (None, Some(p)) => p.clone(),
                                _ => format!("{:04x}:{:04x}", desc.vendor_id, desc.product_id),
                            };
                            let _ = event_tx.send(WorkerEvent::Connecting { label });
                            finish_live_connect(
                                session,
                                block_on(NusbTransport::open_device_info_with_interface(
                                    &info,
                                    Some(desc.interface_number),
                                )),
                                event_tx,
                            );
                        }
                    }
                }
                Err(err) => emit_connection_error(err, event_tx),
            }
        }
        WorkerCommand::ConnectLive { device_index } => {
            session.close_current();
            match block_on(list_mtp_devices()) {
                Ok(raw_devices) => {
                    if let Some((desc, info)) = raw_devices.into_iter().nth(device_index) {
                        let label = match (&desc.manufacturer, &desc.product) {
                            (Some(m), Some(p)) => format!("{m} {p}"),
                            (None, Some(p)) => p.clone(),
                            _ => format!("{:04x}:{:04x}", desc.vendor_id, desc.product_id),
                        };
                        let _ = event_tx.send(WorkerEvent::Connecting { label });
                        finish_live_connect(
                            session,
                            block_on(NusbTransport::open_device_info_with_interface(
                                &info,
                                Some(desc.interface_number),
                            )),
                            event_tx,
                        );
                    } else {
                        let _ = event_tx.send(WorkerEvent::ConnectionError {
                            is_interface_busy: false,
                            message: "Selected USB device is no longer connected".into(),
                        });
                    }
                }
                Err(err) => emit_connection_error(err, event_tx),
            }
        }
        WorkerCommand::HotplugUpdate { has_attach } => {
            if has_attach {
                handle_worker_command(
                    WorkerCommand::ScanDevices {
                        auto_connect: !session.is_connected(),
                    },
                    session,
                    event_tx,
                );
            } else {
                handle_worker_command(
                    WorkerCommand::ScanDevices { auto_connect: false },
                    session,
                    event_tx,
                );
                if matches!(session, ActiveSession::Live(_)) && session.storages().is_err() {
                    session.close_current();
                    let _ = event_tx.send(WorkerEvent::Disconnected);
                }
            }
        }
        WorkerCommand::KillPtpCameraAndRetry => {
            #[cfg(target_os = "macos")]
            {
                let _ = std::process::Command::new("killall")
                    .arg("ptpcamerad")
                    .status();
            }
            thread::sleep(Duration::from_millis(350));
            handle_worker_command(
                WorkerCommand::ScanDevices { auto_connect: true },
                session,
                event_tx,
            );
        }
        WorkerCommand::RefreshStorages => match session.storages() {
            Ok(storages) => {
                let _ = event_tx.send(WorkerEvent::StoragesUpdated { storages });
            }
            Err(err) => emit_connection_error(err, event_tx),
        },
        WorkerCommand::NavigateDevicePath {
            storage_id,
            segments,
        } => {
            let mut path = Vec::new();
            let mut parent: Option<u32> = None;
            let mut missing_segment = None;
            for seg in segments {
                match session.list_dir(storage_id, parent) {
                    Ok(entries) => {
                        if let Some(folder) = entries
                            .into_iter()
                            .find(|e| e.is_folder && e.name.eq_ignore_ascii_case(&seg))
                        {
                            parent = Some(folder.handle);
                            path.push(DeviceCrumb {
                                name: folder.name,
                                handle: Some(folder.handle),
                            });
                        } else {
                            missing_segment = Some(seg);
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = event_tx.send(WorkerEvent::DirError {
                            message: err.to_string(),
                        });
                        return;
                    }
                }
            }
            match session.list_dir(storage_id, parent) {
                Ok(objs) => {
                    let entries = objs.into_iter().map(object_to_file_entry).collect();
                    let _ = event_tx.send(WorkerEvent::DevicePathResolved {
                        path,
                        entries,
                        missing_segment,
                    });
                }
                Err(err) => {
                    let _ = event_tx.send(WorkerEvent::DirError {
                        message: err.to_string(),
                    });
                }
            }
        }
        WorkerCommand::ListDir {
            request_id,
            storage_id,
            parent,
            cancel,
        } => {
            let res = session.list_dir_streaming(
                storage_id,
                parent,
                &cancel,
                |batch, loaded, total| {
                    let entries = batch.iter().cloned().map(object_to_file_entry).collect();
                    let _ = event_tx.send(WorkerEvent::DirBatch {
                        request_id,
                        storage_id,
                        parent,
                        entries,
                        loaded,
                        total,
                    });
                },
            );
            match res {
                Ok(objs) => {
                    let entries = objs.into_iter().map(object_to_file_entry).collect();
                    let _ = event_tx.send(WorkerEvent::DirListed {
                        request_id,
                        storage_id,
                        parent,
                        entries,
                    });
                }
                Err(MtpError::Cancelled) => {}
                Err(err) => {
                    let _ = event_tx.send(WorkerEvent::DirError {
                        message: err.to_string(),
                    });
                }
            }
        }
        WorkerCommand::CreateFolder {
            storage_id,
            parent,
            name,
        } => match session.create_folder(storage_id, parent, &name) {
            Ok(_) => {
                let _ = event_tx.send(WorkerEvent::MutationComplete {
                    message: format!("Created folder '{name}'"),
                    storage_id,
                    parent,
                });
            }
            Err(err) => {
                let _ = event_tx.send(WorkerEvent::MutationError {
                    message: err.to_string(),
                });
            }
        },
        WorkerCommand::Rename {
            handle,
            new_name,
            storage_id,
            parent,
        } => match session.rename(handle, &new_name) {
            Ok(()) => {
                let _ = event_tx.send(WorkerEvent::MutationComplete {
                    message: format!("Renamed to '{new_name}'"),
                    storage_id,
                    parent,
                });
            }
            Err(err) => {
                let _ = event_tx.send(WorkerEvent::MutationError {
                    message: err.to_string(),
                });
            }
        },
        WorkerCommand::Delete {
            handles,
            storage_id,
            parent,
        } => {
            let count = handles.len();
            let mut err_msg = None;
            for handle in handles {
                if let Err(err) = session.delete(handle) {
                    err_msg = Some(err.to_string());
                    break;
                }
            }
            if let Some(message) = err_msg {
                let _ = event_tx.send(WorkerEvent::MutationError { message });
            } else {
                let _ = event_tx.send(WorkerEvent::MutationComplete {
                    message: format!("Deleted {count} item(s) from device"),
                    storage_id,
                    parent,
                });
            }
        }
        WorkerCommand::Transfer(req) => match req {
            TransferRequest::Upload {
                job_id,
                local_path,
                target_storage_id,
                target_parent,
                conflict_policy,
                cancel,
            } => handle_upload(
                session,
                job_id,
                &local_path,
                target_storage_id,
                target_parent,
                conflict_policy,
                &cancel,
                event_tx,
            ),
            TransferRequest::Download {
                job_id,
                handle,
                name,
                is_folder,
                size,
                modified,
                storage_id,
                dest_dir,
                conflict_policy,
                cancel,
            } => handle_download(
                session,
                job_id,
                handle,
                &name,
                is_folder,
                size,
                modified,
                storage_id,
                &dest_dir,
                conflict_policy,
                &cancel,
                event_tx,
            ),
        },
    }
}

fn finish_live_connect(
    session: &mut ActiveSession,
    transport_res: rusty_mtp::Result<NusbTransport>,
    event_tx: &EventSink,
) {
    match transport_res {
        Ok(transport) => match block_on(MtpSession::open(transport)) {
            Ok(mut opened) => {
                opened.transport_mut().set_timeout(Duration::from_secs(30));
                *session = ActiveSession::Live(opened);
                emit_connected(session, false, event_tx);
            }
            Err(err) => emit_connection_error(err, event_tx),
        },
        Err(err) => emit_connection_error(err, event_tx),
    }
}

fn emit_connected(session: &mut ActiveSession, is_mock: bool, event_tx: &EventSink) {
    let device_label = session.device_label();
    match session.storages() {
        Ok(storages) => {
            let _ = event_tx.send(WorkerEvent::Connected {
                is_mock,
                device_label,
                storages,
            });
        }
        Err(err) => {
            session.close_current();
            emit_connection_error(err, event_tx);
        }
    }
}

fn emit_connection_error(err: MtpError, event_tx: &EventSink) {
    let is_interface_busy = matches!(err, MtpError::InterfaceBusy { .. });
    let _ = event_tx.send(WorkerEvent::ConnectionError {
        is_interface_busy,
        message: err.to_string(),
    });
}

struct ProgressTracker {
    job_id: u64,
    total_bytes: u64,
    base_bytes: u64,
    started_at: Instant,
    last_emit: Instant,
}

impl ProgressTracker {
    fn new(job_id: u64, total_bytes: u64) -> Self {
        let now = Instant::now();
        Self {
            job_id,
            total_bytes,
            base_bytes: 0,
            started_at: now,
            last_emit: now,
        }
    }

    fn update(&mut self, file_bytes: u64, force: bool, event_tx: &EventSink) {
        let now = Instant::now();
        if !force && now.duration_since(self.last_emit) < PROGRESS_INTERVAL {
            return;
        }
        self.last_emit = now;
        let transferred = self.base_bytes.saturating_add(file_bytes);
        let elapsed = now.duration_since(self.started_at).as_secs_f64().max(0.001);
        let speed_bps = transferred as f64 / elapsed;
        let _ = event_tx.send(WorkerEvent::TransferProgress {
            job_id: self.job_id,
            bytes_transferred: transferred,
            total_bytes: self.total_bytes,
            speed_bps,
        });
    }

    fn finish_file(&mut self, file_bytes: u64, event_tx: &EventSink) {
        self.base_bytes = self.base_bytes.saturating_add(file_bytes);
        self.update(0, true, event_tx);
    }
}

fn compute_local_size(path: &Path) -> std::io::Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if meta.is_file() {
        return Ok(meta.len());
    }
    let mut sum = 0u64;
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            sum = sum.saturating_add(compute_local_size(&entry.path())?);
        }
    }
    Ok(sum)
}

enum RemoteTarget {
    Create(String),
    ExistingFolder(u32),
    SkipSameSize,
    Skip,
}

#[allow(clippy::too_many_arguments)]
fn resolve_remote_conflict(
    session: &mut ActiveSession,
    storage_id: u32,
    parent: Option<u32>,
    desired_name: &str,
    local_is_dir: bool,
    local_size: u64,
    policy: ConflictPolicy,
    siblings_cache: &mut Option<Vec<ObjectEntry>>,
) -> rusty_mtp::Result<RemoteTarget> {
    if siblings_cache.is_none() {
        *siblings_cache = Some(session.list_dir(storage_id, parent)?);
    }
    let siblings = siblings_cache.as_mut().expect("siblings populated");
    let conflict = siblings
        .iter()
        .position(|e| e.name == desired_name)
        .map(|idx| (idx, siblings[idx].handle, siblings[idx].is_folder, siblings[idx].size));

    if let Some((idx, conflict_handle, conflict_is_folder, conflict_size)) = conflict {
        match policy {
            ConflictPolicy::Skip => Ok(RemoteTarget::Skip),
            ConflictPolicy::SkipIfSameSize => {
                if local_is_dir && conflict_is_folder {
                    Ok(RemoteTarget::ExistingFolder(conflict_handle))
                } else if !local_is_dir && !conflict_is_folder && conflict_size == local_size {
                    Ok(RemoteTarget::SkipSameSize)
                } else {
                    session.delete(conflict_handle)?;
                    siblings.remove(idx);
                    Ok(RemoteTarget::Create(desired_name.to_owned()))
                }
            }
            ConflictPolicy::Overwrite => {
                session.delete(conflict_handle)?;
                siblings.remove(idx);
                Ok(RemoteTarget::Create(desired_name.to_owned()))
            }
            ConflictPolicy::Rename => {
                let existing_names: HashSet<String> =
                    siblings.iter().map(|e| e.name.clone()).collect();
                Ok(RemoteTarget::Create(unique_renamed_name(
                    desired_name,
                    &existing_names,
                )))
            }
        }
    } else {
        Ok(RemoteTarget::Create(desired_name.to_owned()))
    }
}

fn format_local_mtp_timestamp(meta: &fs::Metadata) -> Option<String> {
    let mtime = meta.modified().ok()?;
    let dt: DateTime<Local> = mtime.into();
    Some(dt.format("%Y%m%dT%H%M%S").to_string())
}

fn apply_local_modified(path: &Path, modified_secs: Option<i64>) {
    let Some(secs) = modified_secs.filter(|&s| s > 0) else {
        return;
    };
    let target_time = UNIX_EPOCH + Duration::from_secs(secs as u64);
    if let Ok(file) = File::options().write(true).open(path) {
        let _ = file.set_modified(target_time);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_upload(
    session: &mut ActiveSession,
    job_id: u64,
    local_path: &Path,
    target_storage_id: u32,
    target_parent: Option<u32>,
    conflict_policy: ConflictPolicy,
    cancel: &CancelToken,
    event_tx: &EventSink,
) {
    if cancel.is_cancelled() {
        let _ = event_tx.send(WorkerEvent::TransferFinished {
            job_id,
            status: TransferStatus::Cancelled,
            refresh_local: false,
            refresh_device: false,
        });
        return;
    }

    let total_bytes = match compute_local_size(local_path) {
        Ok(sz) => sz,
        Err(err) => {
            let _ = event_tx.send(WorkerEvent::TransferFinished {
                job_id,
                status: TransferStatus::Failed {
                    error: format!("Failed to inspect '{}': {err}", local_path.display()),
                },
                refresh_local: false,
                refresh_device: false,
            });
            return;
        }
    };

    let _ = event_tx.send(WorkerEvent::TransferStarted {
        job_id,
        total_bytes,
    });
    let mut tracker = ProgressTracker::new(job_id, total_bytes);

    let mut root_siblings: Option<Vec<ObjectEntry>> = None;
    let outcome = upload_recursive(
        session,
        local_path,
        target_storage_id,
        target_parent,
        conflict_policy,
        cancel,
        &mut tracker,
        event_tx,
        &mut root_siblings,
    );

    let status = match outcome {
        Ok(true) => TransferStatus::Skipped {
            reason: if conflict_policy == ConflictPolicy::SkipIfSameSize {
                "Same size".into()
            } else {
                "Already exists".into()
            },
        },
        Ok(false) => TransferStatus::Completed {
            bytes: tracker.base_bytes,
        },
        Err(MtpError::Cancelled) => TransferStatus::Cancelled,
        Err(err) => TransferStatus::Failed {
            error: err.to_string(),
        },
    };

    let refresh_device = matches!(status, TransferStatus::Completed { .. });
    let _ = event_tx.send(WorkerEvent::TransferFinished {
        job_id,
        status,
        refresh_local: false,
        refresh_device,
    });
}

#[allow(clippy::too_many_arguments)]
fn upload_recursive(
    session: &mut ActiveSession,
    local_path: &Path,
    storage_id: u32,
    parent: Option<u32>,
    conflict_policy: ConflictPolicy,
    cancel: &CancelToken,
    tracker: &mut ProgressTracker,
    event_tx: &EventSink,
    siblings_cache: &mut Option<Vec<ObjectEntry>>,
) -> rusty_mtp::Result<bool> {
    if cancel.is_cancelled() {
        return Err(MtpError::Cancelled);
    }

    let name = local_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| MtpError::InvalidArgument("invalid local file name".into()))?;

    let meta = fs::symlink_metadata(local_path)
        .map_err(|e| MtpError::Transport(format!("stat '{}': {e}", local_path.display())))?;
    if meta.file_type().is_symlink() {
        return Ok(true);
    }
    let file_size = meta.len();

    let resolved = resolve_remote_conflict(
        session,
        storage_id,
        parent,
        name,
        meta.is_dir(),
        file_size,
        conflict_policy,
        siblings_cache,
    )?;

    if meta.is_dir() {
        let (folder_handle, mut child_siblings) = match resolved {
            RemoteTarget::Skip => return Ok(true),
            RemoteTarget::ExistingFolder(existing_handle) => (existing_handle, None),
            RemoteTarget::Create(target_name) => {
                let handle = session.create_folder(storage_id, parent, &target_name)?;
                if let Some(cache) = siblings_cache.as_mut() {
                    cache.push(ObjectEntry {
                        handle,
                        storage_id,
                        parent_handle: parent.unwrap_or(0),
                        name: target_name,
                        format: ObjectFormat::Association,
                        is_folder: true,
                        size: 0,
                        date_created: None,
                        date_modified: None,
                    });
                }
                (handle, Some(Vec::new()))
            }
            RemoteTarget::SkipSameSize => return Ok(true),
        };
        let entries = fs::read_dir(local_path)
            .map_err(|e| MtpError::Transport(format!("read_dir '{}': {e}", local_path.display())))?;
        for entry in entries {
            let entry = entry.map_err(|e| MtpError::Transport(e.to_string()))?;
            let _ = upload_recursive(
                session,
                &entry.path(),
                storage_id,
                Some(folder_handle),
                conflict_policy,
                cancel,
                tracker,
                event_tx,
                &mut child_siblings,
            )?;
        }
        return Ok(false);
    }

    let target_name = match resolved {
        RemoteTarget::Skip => return Ok(true),
        RemoteTarget::SkipSameSize => {
            tracker.finish_file(file_size, event_tx);
            return Ok(true);
        }
        RemoteTarget::Create(n) => n,
        RemoteTarget::ExistingFolder(_) => name.to_owned(),
    };

    let mtime_str = format_local_mtp_timestamp(&meta);
    let mut file = File::open(local_path)
        .map_err(|e| MtpError::Transport(format!("open '{}': {e}", local_path.display())))?;
    let new_handle = session.upload_stream_with_modified(
        storage_id,
        parent,
        &target_name,
        file_size,
        mtime_str.as_deref(),
        cancel,
        |buf, prog| {
            tracker.update(prog.bytes_transferred, false, event_tx);
            file.read(buf)
                .map_err(|e| MtpError::Transport(format!("read error: {e}")))
        },
    )?;
    if let Some(cache) = siblings_cache.as_mut() {
        cache.push(ObjectEntry {
            handle: new_handle,
            storage_id,
            parent_handle: parent.unwrap_or(0),
            name: target_name.clone(),
            format: ObjectFormat::from_filename(&target_name),
            is_folder: false,
            size: file_size,
            date_created: mtime_str.clone(),
            date_modified: mtime_str,
        });
    }
    tracker.finish_file(file_size, event_tx);
    Ok(false)
}

fn sanitize_download_name(raw: &str) -> rusty_mtp::Result<String> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('/') || raw.contains('\\') {
        return Err(MtpError::InvalidArgument(format!(
            "unsafe device entry name: '{raw}'"
        )));
    }
    let mut components = Path::new(raw).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(raw.to_owned()),
        _ => Err(MtpError::InvalidArgument(format!(
            "unsafe device entry name: '{raw}'"
        ))),
    }
}

enum LocalTarget {
    Write(PathBuf),
    ExistingFolder(PathBuf),
    SkipSameSize,
    Skip,
}

fn resolve_local_conflict(
    dest_dir: &Path,
    desired_name: &str,
    is_folder: bool,
    remote_size: u64,
    policy: ConflictPolicy,
) -> rusty_mtp::Result<LocalTarget> {
    let safe_name = sanitize_download_name(desired_name)?;
    let candidate = dest_dir.join(&safe_name);
    if !candidate.exists() {
        return Ok(LocalTarget::Write(candidate));
    }
    match policy {
        ConflictPolicy::Skip => Ok(LocalTarget::Skip),
        ConflictPolicy::SkipIfSameSize => {
            if is_folder && candidate.is_dir() {
                Ok(LocalTarget::ExistingFolder(candidate))
            } else if !is_folder
                && candidate.is_file()
                && fs::metadata(&candidate).is_ok_and(|m| m.len() == remote_size)
            {
                Ok(LocalTarget::SkipSameSize)
            } else {
                if candidate.is_dir() {
                    fs::remove_dir_all(&candidate)
                        .map_err(|e| MtpError::Transport(format!("remove existing dir: {e}")))?;
                } else {
                    fs::remove_file(&candidate)
                        .map_err(|e| MtpError::Transport(format!("remove existing file: {e}")))?;
                }
                Ok(LocalTarget::Write(candidate))
            }
        }
        ConflictPolicy::Overwrite => {
            if candidate.is_dir() {
                fs::remove_dir_all(&candidate)
                    .map_err(|e| MtpError::Transport(format!("remove existing dir: {e}")))?;
            } else {
                fs::remove_file(&candidate)
                    .map_err(|e| MtpError::Transport(format!("remove existing file: {e}")))?;
            }
            Ok(LocalTarget::Write(candidate))
        }
        ConflictPolicy::Rename => {
            let mut existing = HashSet::new();
            if let Ok(read) = fs::read_dir(dest_dir) {
                for item in read.flatten() {
                    existing.insert(item.file_name().to_string_lossy().into_owned());
                }
            }
            let renamed = unique_renamed_name(&safe_name, &existing);
            Ok(LocalTarget::Write(dest_dir.join(renamed)))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_download(
    session: &mut ActiveSession,
    job_id: u64,
    handle: u32,
    name: &str,
    is_folder: bool,
    size: u64,
    modified: Option<i64>,
    storage_id: u32,
    dest_dir: &Path,
    conflict_policy: ConflictPolicy,
    cancel: &CancelToken,
    event_tx: &EventSink,
) {
    if cancel.is_cancelled() {
        let _ = event_tx.send(WorkerEvent::TransferFinished {
            job_id,
            status: TransferStatus::Cancelled,
            refresh_local: false,
            refresh_device: false,
        });
        return;
    }

    let total_bytes = if is_folder {
        compute_remote_folder_size(session, storage_id, handle).unwrap_or(0)
    } else {
        size
    };

    let _ = event_tx.send(WorkerEvent::TransferStarted {
        job_id,
        total_bytes,
    });
    let mut tracker = ProgressTracker::new(job_id, total_bytes);

    let outcome = download_recursive(
        session,
        handle,
        name,
        is_folder,
        size,
        modified,
        storage_id,
        dest_dir,
        conflict_policy,
        cancel,
        &mut tracker,
        event_tx,
    );

    let status = match outcome {
        Ok(true) => TransferStatus::Skipped {
            reason: if conflict_policy == ConflictPolicy::SkipIfSameSize {
                "Same size".into()
            } else {
                "Already exists".into()
            },
        },
        Ok(false) => TransferStatus::Completed {
            bytes: tracker.base_bytes,
        },
        Err(MtpError::Cancelled) => TransferStatus::Cancelled,
        Err(err) => TransferStatus::Failed {
            error: err.to_string(),
        },
    };

    let refresh_local = matches!(status, TransferStatus::Completed { .. });
    let _ = event_tx.send(WorkerEvent::TransferFinished {
        job_id,
        status,
        refresh_local,
        refresh_device: false,
    });
}

fn compute_remote_folder_size(
    session: &mut ActiveSession,
    storage_id: u32,
    folder_handle: u32,
) -> rusty_mtp::Result<u64> {
    let entries = session.list_dir(storage_id, Some(folder_handle))?;
    let mut total = 0u64;
    for entry in entries {
        if entry.is_folder {
            total = total.saturating_add(compute_remote_folder_size(
                session,
                storage_id,
                entry.handle,
            )?);
        } else {
            total = total.saturating_add(entry.size);
        }
    }
    Ok(total)
}

#[allow(clippy::too_many_arguments)]
fn download_recursive(
    session: &mut ActiveSession,
    handle: u32,
    name: &str,
    is_folder: bool,
    size: u64,
    modified: Option<i64>,
    storage_id: u32,
    dest_dir: &Path,
    conflict_policy: ConflictPolicy,
    cancel: &CancelToken,
    tracker: &mut ProgressTracker,
    event_tx: &EventSink,
) -> rusty_mtp::Result<bool> {
    if cancel.is_cancelled() {
        return Err(MtpError::Cancelled);
    }

    let final_path = match resolve_local_conflict(dest_dir, name, is_folder, size, conflict_policy)? {
        LocalTarget::Skip => return Ok(true),
        LocalTarget::SkipSameSize => {
            tracker.finish_file(size, event_tx);
            return Ok(true);
        }
        LocalTarget::ExistingFolder(p) | LocalTarget::Write(p) => p,
    };

    if is_folder {
        fs::create_dir_all(&final_path)
            .map_err(|e| MtpError::Transport(format!("create_dir '{}': {e}", final_path.display())))?;
        let children = session.list_dir(storage_id, Some(handle))?;
        for child in children {
            let child_entry = object_to_file_entry(child.clone());
            let _ = download_recursive(
                session,
                child.handle,
                &child.name,
                child.is_folder,
                child.size,
                child_entry.modified,
                storage_id,
                &final_path,
                conflict_policy,
                cancel,
                tracker,
                event_tx,
            )?;
        }
        return Ok(false);
    }

    let part_path = part_file_path(&final_path);
    let existing_part_len = fs::metadata(&part_path).ok().map(|m| m.len()).unwrap_or(0);
    let resume_offset =
        if existing_part_len > 0 && existing_part_len < size && session.supports_partial_download(size) {
            existing_part_len
        } else {
            0
        };

    let mut file = if resume_offset > 0 {
        OpenOptions::new()
            .append(true)
            .open(&part_path)
            .map_err(|e| MtpError::Transport(format!("reopen '{}': {e}", part_path.display())))?
    } else {
        File::create(&part_path)
            .map_err(|e| MtpError::Transport(format!("create '{}': {e}", part_path.display())))?
    };

    let res = session.download_stream_from(handle, resume_offset, size, cancel, |chunk, prog| {
        tracker.update(prog.bytes_transferred, false, event_tx);
        file.write_all(chunk)
            .map_err(|e| MtpError::Transport(format!("write '{}': {e}", part_path.display())))
    });

    drop(file);
    match res {
        Ok(written) => {
            fs::rename(&part_path, &final_path).map_err(|e| {
                let _ = fs::remove_file(&part_path);
                MtpError::Transport(format!("finalize '{}': {e}", final_path.display()))
            })?;
            apply_local_modified(&final_path, modified);
            tracker.finish_file(written, event_tx);
            Ok(false)
        }
        Err(err) => {
            let keep_for_resume = fs::metadata(&part_path)
                .ok()
                .is_some_and(|m| m.len() >= 1024 * 1024);
            if !keep_for_resume {
                let _ = fs::remove_file(&part_path);
            }
            Err(err)
        }
    }
}

fn part_file_path(final_path: &Path) -> PathBuf {
    let file_name = final_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
    final_path.with_file_name(format!(".{file_name}.rustymtp.part"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_until<F>(handle: &MtpWorkerHandle, mut pred: F) -> Vec<WorkerEvent>
    where
        F: FnMut(&WorkerEvent) -> bool,
    {
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let batch = handle.try_recv_all();
            let mut matched = false;
            for ev in batch {
                if pred(&ev) {
                    matched = true;
                }
                collected.push(ev);
            }
            if matched {
                return collected;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for worker event; got: {collected:?}");
    }

    #[test]
    fn worker_mock_upload_conflicts_download_and_cancel() {
        let temp_root =
            std::env::temp_dir().join(format!("rustymtp_worker_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root).unwrap();

        let src_file = temp_root.join("sample.txt");
        fs::write(&src_file, b"hello worker transfer!").unwrap();

        let worker = MtpWorkerHandle::spawn();
        worker.send(WorkerCommand::ConnectMock);
        let events = wait_until(&worker, |e| matches!(e, WorkerEvent::Connected { .. }));
        let storage_id = events
            .iter()
            .find_map(|e| match e {
                WorkerEvent::Connected { storages, .. } => storages.first().map(|s| s.storage_id),
                _ => None,
            })
            .unwrap();

        // 1. Initial upload
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 1,
            local_path: src_file.clone(),
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Rename,
            cancel: CancelToken::new(),
        }));
        let evs = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 1, .. })
        });
        assert!(evs.iter().any(|e| matches!(
            e,
            WorkerEvent::TransferFinished {
                job_id: 1,
                status: TransferStatus::Completed { .. },
                ..
            }
        )));

        // 2. Skip conflict
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 2,
            local_path: src_file.clone(),
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Skip,
            cancel: CancelToken::new(),
        }));
        let evs = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 2, .. })
        });
        assert!(evs.iter().any(|e| matches!(
            e,
            WorkerEvent::TransferFinished {
                job_id: 2,
                status: TransferStatus::Skipped { .. },
                ..
            }
        )));

        // 3. Rename conflict -> creates "sample (1).txt"
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 3,
            local_path: src_file.clone(),
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Rename,
            cancel: CancelToken::new(),
        }));
        wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 3, .. })
        });

        // 4. Overwrite conflict with new bytes
        fs::write(&src_file, b"updated bytes v2").unwrap();
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 4,
            local_path: src_file.clone(),
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Overwrite,
            cancel: CancelToken::new(),
        }));
        wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 4, .. })
        });

        // List root to inspect renamed + overwritten entries
        worker.send(WorkerCommand::ListDir {
            request_id: 99,
            storage_id,
            parent: None,
            cancel: CancelToken::new(),
        });
        let listed = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::DirListed { request_id: 99, .. })
        });
        let entries = listed
            .into_iter()
            .find_map(|e| match e {
                WorkerEvent::DirListed {
                    request_id: 99,
                    entries,
                    ..
                } => Some(entries),
                _ => None,
            })
            .unwrap();
        assert!(entries.iter().any(|e| e.name == "sample (1).txt"));
        let sample_entry = entries.iter().find(|e| e.name == "sample.txt").unwrap();

        // 5. Download overwritten file and verify bytes
        let dl_dir = temp_root.join("out");
        fs::create_dir_all(&dl_dir).unwrap();
        worker.send(WorkerCommand::Transfer(TransferRequest::Download {
            job_id: 5,
            handle: sample_entry.handle.unwrap(),
            name: sample_entry.name.clone(),
            is_folder: false,
            size: sample_entry.size,
            modified: sample_entry.modified,
            storage_id,
            dest_dir: dl_dir.clone(),
            conflict_policy: ConflictPolicy::Overwrite,
            cancel: CancelToken::new(),
        }));
        wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 5, .. })
        });
        assert_eq!(
            fs::read(dl_dir.join("sample.txt")).unwrap(),
            b"updated bytes v2"
        );

        // 6. Pre-cancelled transfer immediately cancels
        let pre_cancel = CancelToken::new();
        pre_cancel.cancel();
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 6,
            local_path: src_file,
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Rename,
            cancel: pre_cancel,
        }));
        let evs = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 6, .. })
        });
        assert!(evs.iter().any(|e| matches!(
            e,
            WorkerEvent::TransferFinished {
                job_id: 6,
                status: TransferStatus::Cancelled,
                ..
            }
        )));

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn worker_skip_if_same_size_timestamps_and_part_resume() {
        let temp_root = std::env::temp_dir().join(format!(
            "rustymtp_worker_resume_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root).unwrap();

        let src_dir = temp_root.join("album");
        fs::create_dir_all(&src_dir).unwrap();
        let photo = src_dir.join("pic.jpg");
        let body = b"0123456789abcdef0123456789abcdef";
        fs::write(&photo, body).unwrap();
        let past_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        File::options()
            .write(true)
            .open(&photo)
            .unwrap()
            .set_modified(past_time)
            .unwrap();

        let worker = MtpWorkerHandle::spawn();
        worker.send(WorkerCommand::ConnectMock);
        let events = wait_until(&worker, |e| matches!(e, WorkerEvent::Connected { .. }));
        let storage_id = events
            .iter()
            .find_map(|e| match e {
                WorkerEvent::Connected { storages, .. } => storages.first().map(|s| s.storage_id),
                _ => None,
            })
            .unwrap();

        // 1. Upload folder
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 1,
            local_path: src_dir.clone(),
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::SkipIfSameSize,
            cancel: CancelToken::new(),
        }));
        wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 1, .. })
        });

        // 2. Upload single file with SkipIfSameSize inside existing folder -> should skip
        worker.send(WorkerCommand::ListDir {
            request_id: 10,
            storage_id,
            parent: None,
            cancel: CancelToken::new(),
        });
        let evs = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::DirListed { request_id: 10, .. })
        });
        let album_handle = evs
            .into_iter()
            .find_map(|e| match e {
                WorkerEvent::DirListed { entries, .. } => {
                    entries.into_iter().find(|i| i.name == "album")?.handle
                }
                _ => None,
            })
            .unwrap();

        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 2,
            local_path: photo.clone(),
            target_storage_id: storage_id,
            target_parent: Some(album_handle),
            conflict_policy: ConflictPolicy::SkipIfSameSize,
            cancel: CancelToken::new(),
        }));
        let evs = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 2, .. })
        });
        assert!(evs.iter().any(|e| matches!(
            e,
            WorkerEvent::TransferFinished {
                job_id: 2,
                status: TransferStatus::Skipped { .. },
                ..
            }
        )));

        // 3. Fetch pic entry on device & test partial .part resume + timestamp preservation
        worker.send(WorkerCommand::ListDir {
            request_id: 11,
            storage_id,
            parent: Some(album_handle),
            cancel: CancelToken::new(),
        });
        let evs = wait_until(&worker, |e| {
            matches!(e, WorkerEvent::DirListed { request_id: 11, .. })
        });
        let pic_entry = evs
            .into_iter()
            .find_map(|e| match e {
                WorkerEvent::DirListed { entries, .. } => {
                    entries.into_iter().find(|i| i.name == "pic.jpg")
                }
                _ => None,
            })
            .unwrap();
        assert!(pic_entry.modified.is_some());

        let dl_dir = temp_root.join("dl");
        fs::create_dir_all(&dl_dir).unwrap();
        let final_dl = dl_dir.join("pic.jpg");
        let part_dl = part_file_path(&final_dl);
        fs::write(&part_dl, &body[..10]).unwrap();

        worker.send(WorkerCommand::Transfer(TransferRequest::Download {
            job_id: 3,
            handle: pic_entry.handle.unwrap(),
            name: pic_entry.name.clone(),
            is_folder: false,
            size: pic_entry.size,
            modified: pic_entry.modified,
            storage_id,
            dest_dir: dl_dir.clone(),
            conflict_policy: ConflictPolicy::Overwrite,
            cancel: CancelToken::new(),
        }));
        wait_until(&worker, |e| {
            matches!(e, WorkerEvent::TransferFinished { job_id: 3, .. })
        });
        assert_eq!(fs::read(&final_dl).unwrap(), body);
        let dl_mtime = fs::metadata(&final_dl)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert_eq!(dl_mtime as i64, pic_entry.modified.unwrap());

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn sanitize_download_name_and_paused_queue_non_blocking() {
        assert!(sanitize_download_name("../escape.txt").is_err());
        assert!(sanitize_download_name("dir/file.txt").is_err());
        assert!(sanitize_download_name("dir\\file.txt").is_err());
        assert!(sanitize_download_name("..").is_err());
        assert!(sanitize_download_name(".").is_err());
        assert!(sanitize_download_name("").is_err());
        assert_eq!(sanitize_download_name("photo.jpg").unwrap(), "photo.jpg");

        let temp_root =
            std::env::temp_dir().join(format!("rustymtp_pause_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root).unwrap();
        let src_file = temp_root.join("queued.txt");
        fs::write(&src_file, b"paused queue payload").unwrap();

        let worker = MtpWorkerHandle::spawn();
        worker.send(WorkerCommand::ConnectMock);
        let events = wait_until(&worker, |e| matches!(e, WorkerEvent::Connected { .. }));
        let storage_id = events
            .iter()
            .find_map(|e| match e {
                WorkerEvent::Connected { storages, .. } => storages.first().map(|s| s.storage_id),
                _ => None,
            })
            .unwrap();

        worker.set_queue_paused(true);
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 99,
            local_path: src_file,
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Overwrite,
            cancel: CancelToken::new(),
        }));

        // Directory listing must still respond immediately while transfer queue is paused.
        worker.send(WorkerCommand::ListDir {
            request_id: 200,
            storage_id,
            parent: None,
            cancel: CancelToken::new(),
        });
        wait_until(&worker, |e| {
            matches!(e, WorkerEvent::DirListed { request_id: 200, .. })
        });
        let premature = worker.try_recv_all();
        assert!(!premature.iter().any(|e| matches!(
            e,
            WorkerEvent::TransferFinished { job_id: 99, .. }
        )));

        // Unpausing lets the queued transfer finish.
        worker.set_queue_paused(false);
        wait_until(&worker, |e| {
            matches!(
                e,
                WorkerEvent::TransferFinished {
                    job_id: 99,
                    status: TransferStatus::Completed { .. },
                    ..
                }
            )
        });

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn paused_queue_purges_non_front_cancel_and_cancels_all_on_disconnect() {
        let temp_root =
            std::env::temp_dir().join(format!("rustymtp_pause_disconnect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root).unwrap();
        let f1 = temp_root.join("a.txt");
        let f2 = temp_root.join("b.txt");
        fs::write(&f1, b"first").unwrap();
        fs::write(&f2, b"second").unwrap();

        #[cfg(unix)]
        {
            let loop_link = temp_root.join("self_loop");
            std::os::unix::fs::symlink(&temp_root, &loop_link).unwrap();
            assert_eq!(compute_local_size(&temp_root).unwrap(), 11);
        }

        let worker = MtpWorkerHandle::spawn();
        worker.send(WorkerCommand::ConnectMock);
        let events = wait_until(&worker, |e| matches!(e, WorkerEvent::Connected { .. }));
        let storage_id = events
            .iter()
            .find_map(|e| match e {
                WorkerEvent::Connected { storages, .. } => storages.first().map(|s| s.storage_id),
                _ => None,
            })
            .unwrap();

        worker.set_queue_paused(true);
        let cancel2 = CancelToken::new();
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 301,
            local_path: f1,
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Overwrite,
            cancel: CancelToken::new(),
        }));
        worker.send(WorkerCommand::Transfer(TransferRequest::Upload {
            job_id: 302,
            local_path: f2,
            target_storage_id: storage_id,
            target_parent: None,
            conflict_policy: ConflictPolicy::Overwrite,
            cancel: cancel2.clone(),
        }));

        // Cancel non-front job 302 while queue is paused.
        cancel2.cancel();
        wait_until(&worker, |e| {
            matches!(
                e,
                WorkerEvent::TransferFinished {
                    job_id: 302,
                    status: TransferStatus::Cancelled,
                    ..
                }
            )
        });

        // Disconnecting while paused must cancel job 301 immediately too.
        worker.send(WorkerCommand::Disconnect);
        let evs = wait_until(&worker, |e| matches!(e, WorkerEvent::Disconnected));
        assert!(evs.iter().any(|e| matches!(
            e,
            WorkerEvent::TransferFinished {
                job_id: 301,
                status: TransferStatus::Cancelled,
                ..
            }
        )));

        let _ = fs::remove_dir_all(&temp_root);
    }
}
