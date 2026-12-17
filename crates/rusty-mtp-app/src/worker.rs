use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use pollster::block_on;
use rusty_mtp::transport::mock::{MockOptions, MockTransport};
use rusty_mtp::{
    CancelToken, MtpError, MtpSession, NusbTransport, ObjectEntry, StorageInfo, list_mtp_devices,
};

use crate::config::ConflictPolicy;
use crate::fs_source::{FileEntry, object_to_file_entry};
use crate::transfer::{TransferRequest, TransferStatus, unique_renamed_name};

const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

/// USB device discovered during scanning.
#[derive(Debug, Clone)]
pub struct DiscoveredDevice {
    pub index: usize,
    pub label: String,
}

/// Commands sent from the GPUI thread to the background MTP worker.
#[derive(Debug)]
pub enum WorkerCommand {
    ScanDevices {
        auto_connect: bool,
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

/// Events emitted by the background MTP worker back to the GPUI UI.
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
    Disconnected,
    ConnectionError {
        is_interface_busy: bool,
        message: String,
    },
    DirListed {
        request_id: u64,
        storage_id: u32,
        parent: Option<u32>,
        entries: Vec<FileEntry>,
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

/// Owning handle to the background MTP worker thread.
pub struct MtpWorkerHandle {
    cmd_tx: Sender<WorkerCommand>,
    event_rx: Receiver<WorkerEvent>,
    join: Option<JoinHandle<()>>,
}

impl MtpWorkerHandle {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let join = thread::Builder::new()
            .name("rustymtp-worker".into())
            .spawn(move || worker_loop(cmd_rx, event_tx))
            .expect("spawn MTP worker thread");
        Self {
            cmd_tx,
            event_rx,
            join: Some(join),
        }
    }

    pub fn send(&self, cmd: WorkerCommand) {
        let _ = self.cmd_tx.send(cmd);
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
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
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

    fn upload_stream<F>(
        &mut self,
        storage_id: u32,
        parent: Option<u32>,
        filename: &str,
        total_size: u64,
        cancel: &CancelToken,
        read_chunk: F,
    ) -> rusty_mtp::Result<u32>
    where
        F: FnMut(&mut [u8], rusty_mtp::TransferProgress) -> rusty_mtp::Result<usize>,
    {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.upload_stream(
                storage_id,
                parent,
                filename,
                total_size,
                cancel,
                read_chunk,
            )),
            Self::Mock(s) => block_on(s.upload_stream(
                storage_id,
                parent,
                filename,
                total_size,
                cancel,
                read_chunk,
            )),
        }
    }

    fn download_stream<F>(
        &mut self,
        handle: u32,
        known_size: Option<u64>,
        cancel: &CancelToken,
        on_chunk: F,
    ) -> rusty_mtp::Result<u64>
    where
        F: FnMut(&[u8], rusty_mtp::TransferProgress) -> rusty_mtp::Result<()>,
    {
        match self {
            Self::None => Err(MtpError::SessionNotOpen),
            Self::Live(s) => block_on(s.download_stream(handle, known_size, cancel, on_chunk)),
            Self::Mock(s) => block_on(s.download_stream(handle, known_size, cancel, on_chunk)),
        }
    }
}

fn worker_loop(cmd_rx: Receiver<WorkerCommand>, event_tx: Sender<WorkerEvent>) {
    let mut session = ActiveSession::None;

    while let Ok(cmd) = cmd_rx.recv() {
        if matches!(cmd, WorkerCommand::Shutdown) {
            break;
        }
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle_worker_command(cmd, &mut session, &event_tx);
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

    session.close_current();
}

fn handle_worker_command(
    cmd: WorkerCommand,
    session: &mut ActiveSession,
    event_tx: &Sender<WorkerEvent>,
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
        WorkerCommand::ListDir {
            request_id,
            storage_id,
            parent,
        } => match session.list_dir(storage_id, parent) {
            Ok(objs) => {
                let entries = objs.into_iter().map(object_to_file_entry).collect();
                let _ = event_tx.send(WorkerEvent::DirListed {
                    request_id,
                    storage_id,
                    parent,
                    entries,
                });
            }
            Err(err) => {
                let _ = event_tx.send(WorkerEvent::DirError {
                    message: err.to_string(),
                });
            }
        },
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
    event_tx: &Sender<WorkerEvent>,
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

fn emit_connected(session: &mut ActiveSession, is_mock: bool, event_tx: &Sender<WorkerEvent>) {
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

fn emit_connection_error(err: MtpError, event_tx: &Sender<WorkerEvent>) {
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

    fn update(&mut self, file_bytes: u64, force: bool, event_tx: &Sender<WorkerEvent>) {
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

    fn finish_file(&mut self, file_bytes: u64, event_tx: &Sender<WorkerEvent>) {
        self.base_bytes = self.base_bytes.saturating_add(file_bytes);
        self.update(0, true, event_tx);
    }
}

fn compute_local_size(path: &Path) -> std::io::Result<u64> {
    let meta = fs::metadata(path)?;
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
    Skip,
}

fn resolve_remote_conflict(
    session: &mut ActiveSession,
    storage_id: u32,
    parent: Option<u32>,
    desired_name: &str,
    policy: ConflictPolicy,
) -> rusty_mtp::Result<RemoteTarget> {
    let siblings = session.list_dir(storage_id, parent)?;
    let existing_names: HashSet<String> = siblings.iter().map(|e| e.name.clone()).collect();
    if let Some(conflict) = siblings.into_iter().find(|e| e.name == desired_name) {
        match policy {
            ConflictPolicy::Skip => Ok(RemoteTarget::Skip),
            ConflictPolicy::Overwrite => {
                session.delete(conflict.handle)?;
                Ok(RemoteTarget::Create(desired_name.to_owned()))
            }
            ConflictPolicy::Rename => Ok(RemoteTarget::Create(unique_renamed_name(
                desired_name,
                &existing_names,
            ))),
        }
    } else {
        Ok(RemoteTarget::Create(desired_name.to_owned()))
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
    event_tx: &Sender<WorkerEvent>,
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

    let outcome = upload_recursive(
        session,
        local_path,
        target_storage_id,
        target_parent,
        conflict_policy,
        cancel,
        &mut tracker,
        event_tx,
    );

    let status = match outcome {
        Ok(true) => TransferStatus::Skipped {
            reason: "Already exists".into(),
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
    event_tx: &Sender<WorkerEvent>,
) -> rusty_mtp::Result<bool> {
    if cancel.is_cancelled() {
        return Err(MtpError::Cancelled);
    }

    let name = local_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| MtpError::InvalidArgument("invalid local file name".into()))?;

    let target_name = match resolve_remote_conflict(session, storage_id, parent, name, conflict_policy)? {
        RemoteTarget::Skip => return Ok(true),
        RemoteTarget::Create(n) => n,
    };

    let meta = fs::metadata(local_path)
        .map_err(|e| MtpError::Transport(format!("stat '{}': {e}", local_path.display())))?;

    if meta.is_dir() {
        let folder_handle = session.create_folder(storage_id, parent, &target_name)?;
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
            )?;
        }
        return Ok(false);
    }

    let file_size = meta.len();
    let mut file = File::open(local_path)
        .map_err(|e| MtpError::Transport(format!("open '{}': {e}", local_path.display())))?;
    session.upload_stream(
        storage_id,
        parent,
        &target_name,
        file_size,
        cancel,
        |buf, prog| {
            tracker.update(prog.bytes_transferred, false, event_tx);
            file.read(buf)
                .map_err(|e| MtpError::Transport(format!("read error: {e}")))
        },
    )?;
    tracker.finish_file(file_size, event_tx);
    Ok(false)
}

enum LocalTarget {
    Write(PathBuf),
    Skip,
}

fn resolve_local_conflict(
    dest_dir: &Path,
    desired_name: &str,
    policy: ConflictPolicy,
) -> rusty_mtp::Result<LocalTarget> {
    let candidate = dest_dir.join(desired_name);
    if !candidate.exists() {
        return Ok(LocalTarget::Write(candidate));
    }
    match policy {
        ConflictPolicy::Skip => Ok(LocalTarget::Skip),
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
            let renamed = unique_renamed_name(desired_name, &existing);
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
    storage_id: u32,
    dest_dir: &Path,
    conflict_policy: ConflictPolicy,
    cancel: &CancelToken,
    event_tx: &Sender<WorkerEvent>,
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
        storage_id,
        dest_dir,
        conflict_policy,
        cancel,
        &mut tracker,
        event_tx,
    );

    let status = match outcome {
        Ok(true) => TransferStatus::Skipped {
            reason: "Already exists".into(),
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
    storage_id: u32,
    dest_dir: &Path,
    conflict_policy: ConflictPolicy,
    cancel: &CancelToken,
    tracker: &mut ProgressTracker,
    event_tx: &Sender<WorkerEvent>,
) -> rusty_mtp::Result<bool> {
    if cancel.is_cancelled() {
        return Err(MtpError::Cancelled);
    }

    let final_path = match resolve_local_conflict(dest_dir, name, conflict_policy)? {
        LocalTarget::Skip => return Ok(true),
        LocalTarget::Write(p) => p,
    };

    if is_folder {
        fs::create_dir_all(&final_path)
            .map_err(|e| MtpError::Transport(format!("create_dir '{}': {e}", final_path.display())))?;
        let children = session.list_dir(storage_id, Some(handle))?;
        for child in children {
            let _ = download_recursive(
                session,
                child.handle,
                &child.name,
                child.is_folder,
                child.size,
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
    let mut file = File::create(&part_path)
        .map_err(|e| MtpError::Transport(format!("create '{}': {e}", part_path.display())))?;

    let res = session.download_stream(handle, Some(size), cancel, |chunk, prog| {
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
            tracker.finish_file(written, event_tx);
            Ok(false)
        }
        Err(err) => {
            let _ = fs::remove_file(&part_path);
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
}
