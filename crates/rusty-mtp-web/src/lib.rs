//! WebAssembly + WebUSB browser bindings for [`rusty_mtp`].

use std::cell::RefCell;

use rusty_mtp::transport::mock::{MockOptions, MockTransport};
use rusty_mtp::transport::MaybeSend;
use rusty_mtp::{
    CancelToken, MtpError, MtpSession, NusbTransport, ObjectEntry, StorageInfo,
    request_mtp_device,
};
use serde::Serialize;
use wasm_bindgen::prelude::*;

/// Serializable summary of the connected MTP device and its storages.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummaryDto {
    pub manufacturer: String,
    pub model: String,
    pub device_version: String,
    pub serial_number: String,
    pub is_mock: bool,
    pub storages: Vec<StorageDto>,
}

/// Serializable storage metadata returned to JavaScript.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageDto {
    pub storage_id: u32,
    pub description: String,
    pub volume_label: String,
    pub max_capacity: u64,
    pub free_space_bytes: u64,
}

impl From<&StorageInfo> for StorageDto {
    fn from(s: &StorageInfo) -> Self {
        Self {
            storage_id: s.storage_id,
            description: s.description.clone(),
            volume_label: s.volume_label.clone(),
            max_capacity: s.max_capacity,
            free_space_bytes: s.free_space_bytes,
        }
    }
}

/// Serializable file or folder entry returned to JavaScript.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryDto {
    pub handle: u32,
    pub storage_id: u32,
    pub parent_handle: u32,
    pub name: String,
    pub is_folder: bool,
    pub size: u64,
    pub date_created: Option<String>,
    pub date_modified: Option<String>,
    pub kind: &'static str,
}

impl From<&ObjectEntry> for EntryDto {
    fn from(entry: &ObjectEntry) -> Self {
        Self {
            handle: entry.handle,
            storage_id: entry.storage_id,
            parent_handle: entry.parent_handle,
            name: entry.name.clone(),
            is_folder: entry.is_folder,
            size: entry.size,
            date_created: entry.date_created.clone(),
            date_modified: entry.date_modified.clone(),
            kind: kind_label(entry.is_folder, &entry.name),
        }
    }
}

/// Return a human-readable kind label for an entry based on folder status and filename extension.
pub fn kind_label(is_folder: bool, name: &str) -> &'static str {
    if is_folder {
        return "Folder";
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match ext.as_deref() {
        Some("jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "dng" | "raw" | "svg" | "bmp") => {
            "Image"
        }
        Some("mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v") => "Video",
        Some("mp3" | "flac" | "wav" | "aac" | "m4a" | "ogg" | "opus") => "Audio",
        Some("pdf" | "txt" | "md" | "doc" | "docx" | "rtf" | "csv") => "Document",
        Some("zip" | "tar" | "gz" | "7z" | "rar" | "xz") => "Archive",
        Some("apk") => "Android App",
        Some("json" | "xml" | "toml" | "yaml" | "yml" | "rs" | "js" | "ts" | "html" | "css") => {
            "Code"
        }
        _ => "File",
    }
}

enum ActiveSession {
    Usb(MtpSession<NusbTransport>),
    Mock(MtpSession<MockTransport>),
}

impl ActiveSession {
    const fn is_mock(&self) -> bool {
        matches!(self, Self::Mock(_))
    }

    async fn close(self) -> rusty_mtp::Result<()> {
        match self {
            Self::Usb(s) => {
                let _ = s.close().await?;
            }
            Self::Mock(s) => {
                let _ = s.close().await?;
            }
        }
        Ok(())
    }

    fn device_summary(&self, storages: &[StorageInfo]) -> DeviceSummaryDto {
        let info = match self {
            Self::Usb(s) => s.device_info(),
            Self::Mock(s) => s.device_info(),
        };
        DeviceSummaryDto {
            manufacturer: info.manufacturer.clone(),
            model: info.model.clone(),
            device_version: info.device_version.clone(),
            serial_number: info.serial_number.clone(),
            is_mock: self.is_mock(),
            storages: storages.iter().map(StorageDto::from).collect(),
        }
    }

    async fn storages(&mut self) -> rusty_mtp::Result<Vec<StorageInfo>> {
        match self {
            Self::Usb(s) => s.storages().await,
            Self::Mock(s) => s.storages().await,
        }
    }

    async fn list_dir(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        cancel: &CancelToken,
    ) -> rusty_mtp::Result<Vec<ObjectEntry>> {
        match self {
            Self::Usb(s) => {
                s.list_dir_streaming(storage_id, parent_handle, cancel, |_, _, _| {})
                    .await
            }
            Self::Mock(s) => {
                s.list_dir_streaming(storage_id, parent_handle, cancel, |_, _, _| {})
                    .await
            }
        }
    }

    async fn download_to_vec_with_progress<F>(
        &mut self,
        handle: u32,
        known_size: Option<u64>,
        cancel: &CancelToken,
        mut on_progress: F,
    ) -> rusty_mtp::Result<Vec<u8>>
    where
        F: FnMut(u64, u64) + MaybeSend,
    {
        let mut out = Vec::with_capacity(known_size.unwrap_or(0).min(8 * 1024 * 1024) as usize);
        let mut last_reported = 0u64;
        const PROGRESS_STEP: u64 = 128 * 1024;
        let res = match self {
            Self::Usb(s) => {
                s.download_stream(handle, known_size, cancel, |chunk, prog| {
                    out.extend_from_slice(chunk);
                    let total = prog.total_bytes.or(known_size).unwrap_or(prog.bytes_transferred);
                    if prog.bytes_transferred.saturating_sub(last_reported) >= PROGRESS_STEP
                        || prog.bytes_transferred >= total
                    {
                        last_reported = prog.bytes_transferred;
                        on_progress(prog.bytes_transferred, total);
                    }
                    Ok(())
                })
                .await
            }
            Self::Mock(s) => {
                s.download_stream(handle, known_size, cancel, |chunk, prog| {
                    out.extend_from_slice(chunk);
                    let total = prog.total_bytes.or(known_size).unwrap_or(prog.bytes_transferred);
                    if prog.bytes_transferred.saturating_sub(last_reported) >= PROGRESS_STEP
                        || prog.bytes_transferred >= total
                    {
                        last_reported = prog.bytes_transferred;
                        on_progress(prog.bytes_transferred, total);
                    }
                    Ok(())
                })
                .await
            }
        };
        res?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_bytes_with_progress<F>(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        filename: &str,
        bytes: &[u8],
        date_modified: Option<&str>,
        cancel: &CancelToken,
        mut on_progress: F,
    ) -> rusty_mtp::Result<u32>
    where
        F: FnMut(u64, u64) + MaybeSend,
    {
        let total = bytes.len() as u64;
        let mut offset = 0usize;
        let mut last_reported = 0u64;
        const PROGRESS_STEP: u64 = 128 * 1024;

        let handle = match self {
            Self::Usb(s) => {
                s.upload_stream_with_modified(
                    storage_id,
                    parent_handle,
                    filename,
                    total,
                    date_modified,
                    cancel,
                    |buf, prog| {
                        if prog.bytes_transferred.saturating_sub(last_reported) >= PROGRESS_STEP {
                            last_reported = prog.bytes_transferred;
                            on_progress(prog.bytes_transferred, total);
                        }
                        if offset >= bytes.len() {
                            return Ok(0);
                        }
                        let n = (bytes.len() - offset).min(buf.len());
                        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
                        offset += n;
                        Ok(n)
                    },
                )
                .await?
            }
            Self::Mock(s) => {
                s.upload_stream_with_modified(
                    storage_id,
                    parent_handle,
                    filename,
                    total,
                    date_modified,
                    cancel,
                    |buf, prog| {
                        if prog.bytes_transferred.saturating_sub(last_reported) >= PROGRESS_STEP {
                            last_reported = prog.bytes_transferred;
                            on_progress(prog.bytes_transferred, total);
                        }
                        if offset >= bytes.len() {
                            return Ok(0);
                        }
                        let n = (bytes.len() - offset).min(buf.len());
                        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
                        offset += n;
                        Ok(n)
                    },
                )
                .await?
            }
        };
        on_progress(total, total);
        Ok(handle)
    }

    async fn create_folder(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        name: &str,
    ) -> rusty_mtp::Result<u32> {
        match self {
            Self::Usb(s) => s.create_folder(storage_id, parent_handle, name).await,
            Self::Mock(s) => s.create_folder(storage_id, parent_handle, name).await,
        }
    }

    async fn rename(&mut self, handle: u32, new_name: &str) -> rusty_mtp::Result<()> {
        match self {
            Self::Usb(s) => s.rename(handle, new_name).await,
            Self::Mock(s) => s.rename(handle, new_name).await,
        }
    }

    async fn delete(&mut self, handle: u32) -> rusty_mtp::Result<()> {
        match self {
            Self::Usb(s) => s.delete(handle).await,
            Self::Mock(s) => s.delete(handle).await,
        }
    }
}

fn to_js_err(err: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&err.to_string())
}

#[cfg(target_arch = "wasm32")]
fn emit_js_progress(cb: &Option<js_sys::Function>, transferred: u64, total: u64) {
    if let Some(func) = cb {
        let _ = func.call2(
            &JsValue::NULL,
            &JsValue::from_f64(transferred as f64),
            &JsValue::from_f64(total as f64),
        );
    }
}

/// Returns `true` when `navigator.usb` (WebUSB) is exposed by the current browser.
#[wasm_bindgen]
pub fn webusb_supported() -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let navigator = window.navigator();
    js_sys::Reflect::has(&navigator, &JsValue::from_str("usb")).unwrap_or(false)
}

/// Stateful browser MTP client backed by WebUSB (`NusbTransport`) or `MockTransport`.
#[wasm_bindgen]
pub struct WebMtpClient {
    session: RefCell<Option<ActiveSession>>,
    active_cancel: RefCell<Option<CancelToken>>,
}

impl Default for WebMtpClient {
    fn default() -> Self {
        Self::new()
    }
}

#[wasm_bindgen]
impl WebMtpClient {
    /// Construct a new disconnected [`WebMtpClient`].
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        console_error_panic_hook::set_once();
        Self {
            session: RefCell::new(None),
            active_cancel: RefCell::new(None),
        }
    }

    /// Prompt the user via WebUSB (`navigator.usb.requestDevice`) and open an MTP session.
    ///
    /// Returns `"null"` JSON if the user cancels the browser picker, or JSON [`DeviceSummaryDto`].
    pub async fn connect_usb(&self) -> Result<String, JsValue> {
        self.close_existing().await;
        let Some(transport) = request_mtp_device().await.map_err(to_js_err)? else {
            return Ok("null".to_string());
        };
        let mut session = MtpSession::open(transport).await.map_err(to_js_err)?;
        let storages = session.storages().await.map_err(to_js_err)?;
        let active = ActiveSession::Usb(session);
        let summary = active.device_summary(&storages);
        *self.session.borrow_mut() = Some(active);
        serde_json::to_string(&summary).map_err(to_js_err)
    }

    /// Connect to the built-in simulated Android MTP device (works in any browser, offline).
    pub async fn connect_mock(&self) -> Result<String, JsValue> {
        self.close_existing().await;
        let transport = MockTransport::sample_android(MockOptions::default());
        let mut session = MtpSession::open(transport).await.map_err(to_js_err)?;
        let storages = session.storages().await.map_err(to_js_err)?;
        let active = ActiveSession::Mock(session);
        let summary = active.device_summary(&storages);
        *self.session.borrow_mut() = Some(active);
        serde_json::to_string(&summary).map_err(to_js_err)
    }

    /// Gracefully close any active MTP session.
    pub async fn disconnect(&self) -> Result<(), JsValue> {
        self.cancel_active();
        let session = self.session.borrow_mut().take();
        if let Some(session) = session {
            session.close().await.map_err(to_js_err)?;
        }
        Ok(())
    }

    /// Fetch storage list as JSON `StorageDto[]`.
    pub async fn storages(&self) -> Result<String, JsValue> {
        let mut session = self.take_session()?;
        let res = session.storages().await;
        self.restore_session(session, &res);
        let storages = res.map_err(to_js_err)?;
        let dtos: Vec<StorageDto> = storages.iter().map(StorageDto::from).collect();
        serde_json::to_string(&dtos).map_err(to_js_err)
    }

    /// List direct children inside `storage_id` under `parent_handle` (`None` = root).
    pub async fn list_dir(
        &self,
        storage_id: u32,
        parent_handle: Option<u32>,
    ) -> Result<String, JsValue> {
        let mut session = self.take_session()?;
        let cancel = CancelToken::new();
        *self.active_cancel.borrow_mut() = Some(cancel.clone());
        let res = session.list_dir(storage_id, parent_handle, &cancel).await;
        *self.active_cancel.borrow_mut() = None;
        self.restore_session(session, &res);

        let entries = res.map_err(to_js_err)?;
        let dtos: Vec<EntryDto> = entries.iter().map(EntryDto::from).collect();
        serde_json::to_string(&dtos).map_err(to_js_err)
    }

    /// Download a file by handle, invoking optional `on_progress(bytesTransferred, totalBytes)`.
    pub async fn download_file(
        &self,
        handle: u32,
        known_size: Option<f64>,
        on_progress: Option<js_sys::Function>,
    ) -> Result<js_sys::Uint8Array, JsValue> {
        let mut session = self.take_session()?;
        let cancel = CancelToken::new();
        *self.active_cancel.borrow_mut() = Some(cancel.clone());
        let known_u64 = known_size.and_then(|v| {
            if v.is_finite() && v >= 0.0 {
                Some(v as u64)
            } else {
                None
            }
        });
        let res = session
            .download_to_vec_with_progress(handle, known_u64, &cancel, |done, total| {
                #[cfg(target_arch = "wasm32")]
                emit_js_progress(&on_progress, done, total);
                #[cfg(not(target_arch = "wasm32"))]
                let _ = (done, total);
            })
            .await;
        #[cfg(not(target_arch = "wasm32"))]
        let _ = &on_progress;
        *self.active_cancel.borrow_mut() = None;
        self.restore_session(session, &res);

        let bytes = res.map_err(to_js_err)?;
        Ok(js_sys::Uint8Array::from(bytes.as_slice()))
    }

    /// Upload a file from `Uint8Array`, preserving optional `YYYYMMDDTHHMMSS` timestamp.
    pub async fn upload_file(
        &self,
        storage_id: u32,
        parent_handle: Option<u32>,
        filename: String,
        data: js_sys::Uint8Array,
        date_modified: Option<String>,
        on_progress: Option<js_sys::Function>,
    ) -> Result<u32, JsValue> {
        let mut session = self.take_session()?;
        let cancel = CancelToken::new();
        *self.active_cancel.borrow_mut() = Some(cancel.clone());
        let bytes = data.to_vec();
        let res = session
            .upload_bytes_with_progress(
                storage_id,
                parent_handle,
                &filename,
                &bytes,
                date_modified.as_deref(),
                &cancel,
                |done, total| {
                    #[cfg(target_arch = "wasm32")]
                    emit_js_progress(&on_progress, done, total);
                    #[cfg(not(target_arch = "wasm32"))]
                    let _ = (done, total);
                },
            )
            .await;
        #[cfg(not(target_arch = "wasm32"))]
        let _ = &on_progress;
        *self.active_cancel.borrow_mut() = None;
        self.restore_session(session, &res);
        res.map_err(to_js_err)
    }

    /// Create a folder and return its assigned MTP handle.
    pub async fn create_folder(
        &self,
        storage_id: u32,
        parent_handle: Option<u32>,
        name: String,
    ) -> Result<u32, JsValue> {
        let mut session = self.take_session()?;
        let res = session.create_folder(storage_id, parent_handle, &name).await;
        self.restore_session(session, &res);
        res.map_err(to_js_err)
    }

    /// Rename a file or folder by MTP handle.
    pub async fn rename(&self, handle: u32, new_name: String) -> Result<(), JsValue> {
        let mut session = self.take_session()?;
        let res = session.rename(handle, &new_name).await;
        self.restore_session(session, &res);
        res.map_err(to_js_err)
    }

    /// Delete a file or folder by MTP handle.
    pub async fn delete(&self, handle: u32) -> Result<(), JsValue> {
        let mut session = self.take_session()?;
        let res = session.delete(handle).await;
        self.restore_session(session, &res);
        res.map_err(to_js_err)
    }

    /// Cancel any currently running transfer or directory listing.
    pub fn cancel_active(&self) {
        if let Some(token) = self.active_cancel.borrow().as_ref() {
            token.cancel();
        }
    }
}

impl WebMtpClient {
    async fn close_existing(&self) {
        self.cancel_active();
        let prev = self.session.borrow_mut().take();
        if let Some(prev) = prev {
            let _ = prev.close().await;
        }
    }

    fn take_session(&self) -> Result<ActiveSession, JsValue> {
        self.session.borrow_mut().take().ok_or_else(|| {
            to_js_err("No active MTP session (device busy or disconnected)")
        })
    }

    fn restore_session<T>(&self, session: ActiveSession, res: &rusty_mtp::Result<T>) {
        if !matches!(res, Err(MtpError::Disconnected)) {
            *self.session.borrow_mut() = Some(session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_session_round_trip_and_dto_json() {
        pollster::block_on(async {
            let transport = MockTransport::sample_android(MockOptions::default());
            let mut session = MtpSession::open(transport).await.expect("open mock");
            let storages = session.storages().await.expect("storages");
            let mut active = ActiveSession::Mock(session);

            let summary = active.device_summary(&storages);
            assert!(summary.is_mock);
            assert_eq!(summary.storages.len(), 2);
            let summary_json = serde_json::to_string(&summary).expect("serialize summary");
            assert!(summary_json.contains("Pixel 9 Simulator"));

            let storage_id = storages[0].storage_id;
            let cancel = CancelToken::new();
            let root = active
                .list_dir(storage_id, None, &cancel)
                .await
                .expect("list root");
            assert!(root.iter().any(|e| e.name == "DCIM" && e.is_folder));

            let folder_handle = active
                .create_folder(storage_id, None, "WebTest")
                .await
                .expect("create folder");

            let uploaded_handle = active
                .upload_bytes_with_progress(
                    storage_id,
                    Some(folder_handle),
                    "hello.txt",
                    b"hello wasm!",
                    Some("20261217T211500"),
                    &cancel,
                    |_, _| {},
                )
                .await
                .expect("upload");

            active
                .rename(uploaded_handle, "renamed.txt")
                .await
                .expect("rename");

            let downloaded = active
                .download_to_vec_with_progress(uploaded_handle, Some(11), &cancel, |_, _| {})
                .await
                .expect("download");
            assert_eq!(downloaded, b"hello wasm!");

            let folder_entries = active
                .list_dir(storage_id, Some(folder_handle), &cancel)
                .await
                .expect("list folder");
            let dtos: Vec<EntryDto> = folder_entries.iter().map(EntryDto::from).collect();
            assert_eq!(dtos.len(), 1);
            assert_eq!(dtos[0].name, "renamed.txt");
            assert_eq!(dtos[0].kind, "Document");

            active.delete(uploaded_handle).await.expect("delete");
            active.close().await.expect("close");
        });
    }

    #[test]
    fn kind_label_classifies_extensions() {
        assert_eq!(kind_label(true, "DCIM.jpg"), "Folder");
        assert_eq!(kind_label(false, "IMG_001.HEIC"), "Image");
        assert_eq!(kind_label(false, "clip.MP4"), "Video");
        assert_eq!(kind_label(false, "track.flac"), "Audio");
        assert_eq!(kind_label(false, "app.apk"), "Android App");
        assert_eq!(kind_label(false, "main.rs"), "Code");
        assert_eq!(kind_label(false, "blob.bin"), "File");
    }
}
