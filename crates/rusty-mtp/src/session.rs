//! High-level async MTP session management, directory listing, and streaming transfers.

use crate::cancel::CancelToken;
use crate::error::{MtpError, Result};
use crate::protocol::codec::{WireReader, WireWriter};
use crate::protocol::codes::{
    ALL_FORMATS, CONTAINER_LEN_STREAMING, ContainerType, OBJECT_SIZE_64BIT_SENTINEL,
    ObjectPropCode, OperationCode, PARENT_ROOT_FOR_LIST, PARENT_ROOT_FOR_SEND, ResponseCode,
};
use crate::protocol::container::{
    CONTAINER_HEADER_LEN, CommandContainer, ContainerHeader, ResponseContainer,
    data_container_length,
};
use crate::protocol::dataset::{
    DeviceInfo, ObjectEntry, ObjectInfo, StorageInfo, decode_object_prop_list,
};
use crate::transport::{MaybeSend, MtpTransport};

const BULK_IN_CHUNK_SIZE: usize = 64 * 1024;

/// Progress snapshot reported during streaming uploads and downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferProgress {
    /// Payload bytes transferred so far.
    pub bytes_transferred: u64,
    /// Total expected payload bytes, if known upfront.
    pub total_bytes: Option<u64>,
}

fn annotate_timeout(err: MtpError, op: OperationCode, phase: &str) -> MtpError {
    match err {
        MtpError::Timeout(msg) => MtpError::Timeout(format!("{op} {phase}: {msg}")),
        other => other,
    }
}

/// Stateful, single-flight MTP session over an [`MtpTransport`].
///
/// Operations take `&mut self` so USB bulk command/data/response phases cannot be interleaved
/// on the wire.
#[derive(Debug)]
pub struct MtpSession<T: MtpTransport> {
    transport: T,
    session_id: u32,
    next_tx_id: u32,
    device_info: DeviceInfo,
}

impl<T: MtpTransport> MtpSession<T> {
    /// Open an MTP session (`session_id = 1`) and fetch [`DeviceInfo`].
    ///
    /// If the device reports `SessionAlreadyOpen`, this attempts `CloseSession` once and
    /// retries `OpenSession`.
    pub async fn open(transport: T) -> Result<Self> {
        let mut session = Self {
            transport,
            session_id: 1,
            next_tx_id: 0,
            device_info: DeviceInfo {
                standard_version: 0,
                vendor_extension_id: 0,
                vendor_extension_version: 0,
                vendor_extension_desc: String::new(),
                functional_mode: 0,
                operations_supported: Vec::new(),
                events_supported: Vec::new(),
                device_properties_supported: Vec::new(),
                capture_formats: Vec::new(),
                image_formats: Vec::new(),
                manufacturer: String::new(),
                model: String::new(),
                device_version: String::new(),
                serial_number: String::new(),
            },
        };

        // Per PTP/MTP spec, OpenSession uses transaction_id = 0.
        match session
            .execute_no_data_with_tx(OperationCode::OpenSession, 0, &[session.session_id])
            .await
        {
            Ok(_) => {}
            Err(MtpError::Response {
                code: ResponseCode::SessionAlreadyOpen,
                ..
            }) => {
                let _ = session
                    .execute_no_data_with_tx(OperationCode::CloseSession, 0, &[])
                    .await;
                match session
                    .execute_no_data_with_tx(OperationCode::OpenSession, 0, &[session.session_id])
                    .await
                {
                    Ok(_) => {}
                    Err(MtpError::Response {
                        code: ResponseCode::SessionAlreadyOpen,
                        ..
                    }) => {
                        // Some devices keep the prior session open; adopt it and proceed.
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(err) => return Err(err),
        }

        session.next_tx_id = 1;
        let device_info_bytes = session
            .execute_data_in(OperationCode::GetDeviceInfo, &[])
            .await?;
        session.device_info = DeviceInfo::decode(&device_info_bytes)?;
        Ok(session)
    }

    /// Gracefully close the MTP session and return the underlying transport.
    pub async fn close(mut self) -> Result<T> {
        self.execute_no_data(OperationCode::CloseSession, &[]).await?;
        Ok(self.transport)
    }

    /// Return the cached [`DeviceInfo`] fetched when the session was opened.
    pub fn device_info(&self) -> &DeviceInfo {
        &self.device_info
    }

    /// Borrow the underlying transport.
    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Mutably borrow the underlying transport (e.g. to adjust timeouts).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Enumerate all storages on the device and fetch each storage's [`StorageInfo`].
    pub async fn storages(&mut self) -> Result<Vec<StorageInfo>> {
        let ids_bytes = self
            .execute_data_in(OperationCode::GetStorageIds, &[])
            .await?;
        let mut reader = WireReader::new(&ids_bytes);
        let ids = reader.read_u32_array()?;

        let mut result = Vec::with_capacity(ids.len());
        for storage_id in ids {
            let info_bytes = self
                .execute_data_in(OperationCode::GetStorageInfo, &[storage_id])
                .await?;
            result.push(StorageInfo::decode(storage_id, &info_bytes)?);
        }
        Ok(result)
    }

    /// List direct children inside `storage_id` under `parent_handle` (`None` = storage root).
    pub async fn list_dir(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
    ) -> Result<Vec<ObjectEntry>> {
        let cancel = CancelToken::new();
        self.list_dir_streaming(storage_id, parent_handle, &cancel, |_, _, _| {})
            .await
    }

    /// List direct children progressively, invoking `on_batch(batch, loaded, total)` as entries
    /// arrive and checking `cancel` between USB calls.
    ///
    /// For non-root folders (`parent_handle.is_some()`), tries fast single-transfer
    /// `GetObjectPropList` first when advertised by the device, falling back cleanly to batched
    /// `GetObjectHandles` + `GetObjectInfo` (50 items/batch).
    pub async fn list_dir_streaming<F>(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        cancel: &CancelToken,
        mut on_batch: F,
    ) -> Result<Vec<ObjectEntry>>
    where
        F: FnMut(&[ObjectEntry], usize, usize) + MaybeSend,
    {
        if cancel.is_cancelled() {
            return Err(MtpError::Cancelled);
        }

        if parent_handle.is_some()
            && self
                .device_info
                .supports_operation(OperationCode::GetObjectPropList)
        {
            match self.list_dir_prop_list(storage_id, parent_handle).await {
                Ok(entries) => {
                    let total = entries.len();
                    on_batch(&entries, total, total);
                    return Ok(entries);
                }
                Err(err @ (MtpError::Disconnected | MtpError::Cancelled)) => return Err(err),
                Err(_) => {}
            }
        }

        const LIST_BATCH_SIZE: usize = 50;
        let parent_param = parent_handle.unwrap_or(PARENT_ROOT_FOR_LIST);
        let handles_bytes = self
            .execute_data_in(
                OperationCode::GetObjectHandles,
                &[storage_id, ALL_FORMATS, parent_param],
            )
            .await?;
        let mut reader = WireReader::new(&handles_bytes);
        let handles = reader.read_u32_array()?;
        let total = handles.len();

        let mut out = Vec::with_capacity(total);
        if total == 0 {
            on_batch(&[], 0, 0);
            return Ok(out);
        }

        let mut batch = Vec::with_capacity(LIST_BATCH_SIZE.min(total));
        for handle in handles {
            if cancel.is_cancelled() {
                return Err(MtpError::Cancelled);
            }
            let entry = self.object_info(handle).await?;
            batch.push(entry.clone());
            out.push(entry);
            if batch.len() >= LIST_BATCH_SIZE || out.len() == total {
                on_batch(&batch, out.len(), total);
                batch.clear();
            }
        }
        Ok(out)
    }

    /// List direct children via `GetObjectPropList` when supported by the device.
    pub async fn list_dir_prop_list(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
    ) -> Result<Vec<ObjectEntry>> {
        let query_handle = parent_handle.unwrap_or(PARENT_ROOT_FOR_LIST);
        let expected_parent = parent_handle.unwrap_or(0);
        let payload = self
            .execute_data_in(
                OperationCode::GetObjectPropList,
                &[query_handle, ALL_FORMATS, 0xFFFF_FFFF, 0, 1],
            )
            .await?;

        let raw_props = decode_object_prop_list(&payload)?;
        let entries = ObjectEntry::group_prop_list(storage_id, expected_parent, raw_props);
        Ok(entries
            .into_iter()
            .filter(|e| e.handle != query_handle && e.storage_id == storage_id)
            .collect())
    }

    /// Fetch metadata for a single object by `handle`, resolving 64-bit size if `>= 4 GiB - 1`.
    pub async fn object_info(&mut self, handle: u32) -> Result<ObjectEntry> {
        let bytes = self
            .execute_data_in(OperationCode::GetObjectInfo, &[handle])
            .await?;
        let info = ObjectInfo::decode(&bytes)?;
        let size_override = if info.compressed_size == OBJECT_SIZE_64BIT_SENTINEL {
            Some(self.fetch_object_size_64(handle).await?)
        } else {
            None
        };
        Ok(ObjectEntry::from_object_info(handle, info, size_override))
    }

    async fn fetch_object_size_64(&mut self, handle: u32) -> Result<u64> {
        let bytes = self
            .execute_data_in(
                OperationCode::GetObjectPropValue,
                &[handle, ObjectPropCode::ObjectSize.as_u16() as u32],
            )
            .await?;
        let mut reader = WireReader::new(&bytes);
        reader.read_u64()
    }

    /// Download an entire object into memory. Suitable for small/medium objects.
    pub async fn download_to_vec(&mut self, handle: u32) -> Result<Vec<u8>> {
        let cancel = CancelToken::new();
        let mut out = Vec::new();
        self.download_stream(handle, None, &cancel, |chunk, _| {
            out.extend_from_slice(chunk);
            Ok(())
        })
        .await?;
        Ok(out)
    }

    /// Stream an object's bytes from the device via `GetObject` (`0x1009`), reporting progress
    /// and checking `cancel` between USB bulk reads.
    pub async fn download_stream<F>(
        &mut self,
        handle: u32,
        known_size: Option<u64>,
        cancel: &CancelToken,
        mut on_chunk: F,
    ) -> Result<u64>
    where
        F: FnMut(&[u8], TransferProgress) -> Result<()> + MaybeSend,
    {
        self.execute_data_in_stream(
            OperationCode::GetObject,
            &[handle],
            known_size,
            cancel,
            &mut on_chunk,
        )
        .await
    }

    /// Returns `true` when the device advertises range-read support for an object of `total_size`.
    pub fn supports_partial_download(&self, total_size: u64) -> bool {
        if self
            .device_info
            .supports_operation(OperationCode::GetPartialObject64)
        {
            return true;
        }
        self.device_info
            .supports_operation(OperationCode::GetPartialObject)
            && total_size <= u32::MAX as u64
    }

    /// Resume downloading an object starting from `start_offset` (or start from 0 via `GetObject`
    /// when `start_offset == 0`).
    pub async fn download_stream_from<F>(
        &mut self,
        handle: u32,
        start_offset: u64,
        total_size: u64,
        cancel: &CancelToken,
        mut on_chunk: F,
    ) -> Result<u64>
    where
        F: FnMut(&[u8], TransferProgress) -> Result<()> + MaybeSend,
    {
        if start_offset == 0 {
            return self
                .download_stream(handle, Some(total_size), cancel, on_chunk)
                .await;
        }
        if start_offset >= total_size {
            return Ok(total_size);
        }

        const PARTIAL_CHUNK: u64 = 4 * 1024 * 1024;
        let mut offset = start_offset;
        while offset < total_size {
            if cancel.is_cancelled() {
                return Err(MtpError::Cancelled);
            }
            let want = (total_size - offset).min(PARTIAL_CHUNK) as u32;
            let bytes = self.download_partial(handle, offset, want).await?;
            if bytes.is_empty() {
                break;
            }
            offset += bytes.len() as u64;
            on_chunk(
                &bytes,
                TransferProgress {
                    bytes_transferred: offset,
                    total_bytes: Some(total_size),
                },
            )?;
        }
        Ok(offset)
    }

    /// Read a byte range from an object using `GetPartialObject64` (or `GetPartialObject` if
    /// `offset` fits in 32 bits and `GetPartialObject64` is unsupported).
    pub async fn download_partial(
        &mut self,
        handle: u32,
        offset: u64,
        max_bytes: u32,
    ) -> Result<Vec<u8>> {
        if self
            .device_info
            .supports_operation(OperationCode::GetPartialObject64)
        {
            let off_lo = offset as u32;
            let off_hi = (offset >> 32) as u32;
            return self
                .execute_data_in(
                    OperationCode::GetPartialObject64,
                    &[handle, off_lo, off_hi, max_bytes],
                )
                .await;
        }
        let offset32 = u32::try_from(offset).map_err(|_| {
            MtpError::Unsupported("device does not support GetPartialObject64 for >4 GiB offsets".into())
        })?;
        self.execute_data_in(
            OperationCode::GetPartialObject,
            &[handle, offset32, max_bytes],
        )
        .await
    }

    /// Upload an in-memory buffer as a file and return the device-assigned object handle.
    pub async fn upload_bytes(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        filename: &str,
        data: &[u8],
    ) -> Result<u32> {
        let cancel = CancelToken::new();
        let mut offset = 0usize;
        self.upload_stream(
            storage_id,
            parent_handle,
            filename,
            data.len() as u64,
            &cancel,
            |buf, _| {
                if offset >= data.len() {
                    return Ok(0);
                }
                let n = (data.len() - offset).min(buf.len());
                buf[..n].copy_from_slice(&data[offset..offset + n]);
                offset += n;
                Ok(n)
            },
        )
        .await
    }

    /// Stream-upload a file of `total_size` bytes using `SendObjectInfo` + `SendObject`
    /// (supports >4 GiB via `0xFFFF_FFFF` length sentinel and proper ZLP framing).
    pub async fn upload_stream<F>(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        filename: &str,
        total_size: u64,
        cancel: &CancelToken,
        read_chunk: F,
    ) -> Result<u32>
    where
        F: FnMut(&mut [u8], TransferProgress) -> Result<usize> + MaybeSend,
    {
        self.upload_stream_with_modified(
            storage_id,
            parent_handle,
            filename,
            total_size,
            None,
            cancel,
            read_chunk,
        )
        .await
    }

    /// Stream-upload a file while preserving a PTP `DateModified` (`YYYYMMDDTHHMMSS`) timestamp
    /// inside the initial `SendObjectInfo` dataset.
    #[allow(clippy::too_many_arguments)]
    pub async fn upload_stream_with_modified<F>(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        filename: &str,
        total_size: u64,
        date_modified: Option<&str>,
        cancel: &CancelToken,
        mut read_chunk: F,
    ) -> Result<u32>
    where
        F: FnMut(&mut [u8], TransferProgress) -> Result<usize> + MaybeSend,
    {
        if cancel.is_cancelled() {
            return Err(MtpError::Cancelled);
        }

        let parent_param = parent_handle.unwrap_or(PARENT_ROOT_FOR_SEND);
        let mut info = ObjectInfo::new_file(storage_id, parent_handle, filename, total_size);
        if let Some(ts) = date_modified {
            info = info.with_dates(ts, ts);
        }
        let info_bytes = info.encode()?;

        let resp = self
            .execute_data_out(
                OperationCode::SendObjectInfo,
                &[storage_id, parent_param],
                &info_bytes,
            )
            .await?;
        let new_handle = resp.params.get(2).copied().ok_or_else(|| {
            MtpError::Protocol("SendObjectInfo response missing allocated object handle".into())
        })?;

        self.execute_data_out_stream(
            OperationCode::SendObject,
            &[],
            total_size,
            cancel,
            &mut read_chunk,
        )
        .await?;

        Ok(new_handle)
    }

    /// Create a folder (`ObjectFormat::Association`) and return its assigned handle.
    pub async fn create_folder(
        &mut self,
        storage_id: u32,
        parent_handle: Option<u32>,
        name: &str,
    ) -> Result<u32> {
        let parent_param = parent_handle.unwrap_or(PARENT_ROOT_FOR_SEND);
        let info = ObjectInfo::new_folder(storage_id, parent_handle, name);
        let info_bytes = info.encode()?;
        let resp = self
            .execute_data_out(
                OperationCode::SendObjectInfo,
                &[storage_id, parent_param],
                &info_bytes,
            )
            .await?;
        resp.params.get(2).copied().ok_or_else(|| {
            MtpError::Protocol("SendObjectInfo response missing folder handle".into())
        })
    }

    /// Rename an existing file or folder via `SetObjectPropValue(ObjectFileName)`.
    pub async fn rename(&mut self, handle: u32, new_name: &str) -> Result<()> {
        let mut writer = WireWriter::new();
        writer.write_mtp_string(new_name)?;
        let payload = writer.into_bytes();
        self.execute_data_out(
            OperationCode::SetObjectPropValue,
            &[handle, ObjectPropCode::ObjectFileName.as_u16() as u32],
            &payload,
        )
        .await?;
        Ok(())
    }

    /// Delete an object (or recursively delete a folder on most devices) via `DeleteObject`.
    pub async fn delete(&mut self, handle: u32) -> Result<()> {
        self.execute_no_data(OperationCode::DeleteObject, &[handle])
            .await?;
        Ok(())
    }

    fn alloc_tx_id(&mut self) -> u32 {
        let id = self.next_tx_id;
        self.next_tx_id = self.next_tx_id.wrapping_add(1).max(1);
        id
    }

    async fn send_command(
        &mut self,
        op: OperationCode,
        tx_id: u32,
        params: &[u32],
    ) -> Result<()> {
        let bytes = CommandContainer {
            code: op,
            transaction_id: tx_id,
            params: params.to_vec(),
        }
        .encode()?;
        self.transport
            .bulk_out(&bytes)
            .await
            .map_err(|e| annotate_timeout(e, op, "Command phase"))?;
        Ok(())
    }

    async fn read_response_container(
        &mut self,
        op: OperationCode,
        expected_tx: u32,
    ) -> Result<ResponseContainer> {
        self.read_response_container_with_prefix(op, expected_tx, Vec::new())
            .await
    }

    async fn read_response_container_with_prefix(
        &mut self,
        op: OperationCode,
        expected_tx: u32,
        mut buf: Vec<u8>,
    ) -> Result<ResponseContainer> {
        // A device whose Data container ended on an exact max_packet_size boundary may emit a ZLP
        // immediately before the Response container. Skip up to 2 leading empty chunks.
        let mut zlp_skips = 0u8;
        while buf.is_empty() && zlp_skips <= 2 {
            let chunk = self
                .transport
                .bulk_in(BULK_IN_CHUNK_SIZE)
                .await
                .map_err(|e| annotate_timeout(e, op, "Response phase"))?;
            if chunk.is_empty() {
                zlp_skips += 1;
            } else {
                buf.extend_from_slice(&chunk);
            }
        }
        if buf.is_empty() {
            return Err(MtpError::Protocol(format!(
                "empty Response container for {op}"
            )));
        }

        while buf.len() < CONTAINER_HEADER_LEN {
            let chunk = self
                .transport
                .bulk_in(BULK_IN_CHUNK_SIZE)
                .await
                .map_err(|e| annotate_timeout(e, op, "Response phase"))?;
            if chunk.is_empty() {
                return Err(MtpError::Protocol(format!(
                    "unexpected ZLP in middle of Response header for {op}"
                )));
            }
            buf.extend_from_slice(&chunk);
        }

        let header = ContainerHeader::decode(&buf)?;
        let expected_len = header.length as usize;
        if header.container_type == ContainerType::Response
            && (CONTAINER_HEADER_LEN
                ..=CONTAINER_HEADER_LEN + crate::protocol::container::MAX_CONTAINER_PARAMS * 4)
                .contains(&expected_len)
        {
            while buf.len() < expected_len {
                let chunk = self
                    .transport
                    .bulk_in(BULK_IN_CHUNK_SIZE)
                    .await
                    .map_err(|e| annotate_timeout(e, op, "Response phase"))?;
                if chunk.is_empty() {
                    return Err(MtpError::Protocol(format!(
                        "unexpected ZLP in middle of Response container for {op}"
                    )));
                }
                buf.extend_from_slice(&chunk);
            }
        }

        let resp = ResponseContainer::decode(&buf)?;
        if resp.transaction_id != expected_tx {
            return Err(MtpError::Protocol(format!(
                "response transaction ID mismatch for {op}: expected {expected_tx}, got {}",
                resp.transaction_id
            )));
        }
        if resp.code != ResponseCode::Ok {
            return Err(MtpError::Response {
                code: resp.code,
                operation: op,
                params: resp.params,
            });
        }
        Ok(resp)
    }

    async fn execute_no_data(
        &mut self,
        op: OperationCode,
        params: &[u32],
    ) -> Result<ResponseContainer> {
        let tx_id = self.alloc_tx_id();
        self.execute_no_data_with_tx(op, tx_id, params).await
    }

    async fn execute_no_data_with_tx(
        &mut self,
        op: OperationCode,
        tx_id: u32,
        params: &[u32],
    ) -> Result<ResponseContainer> {
        self.send_command(op, tx_id, params).await?;
        self.read_response_container(op, tx_id).await
    }

    async fn execute_data_in(&mut self, op: OperationCode, params: &[u32]) -> Result<Vec<u8>> {
        let cancel = CancelToken::new();
        let mut out = Vec::new();
        self.execute_data_in_stream(op, params, None, &cancel, &mut |chunk, _| {
            out.extend_from_slice(chunk);
            Ok(())
        })
        .await?;
        Ok(out)
    }

    async fn execute_data_in_stream<F>(
        &mut self,
        op: OperationCode,
        params: &[u32],
        known_size: Option<u64>,
        cancel: &CancelToken,
        on_chunk: &mut F,
    ) -> Result<u64>
    where
        F: FnMut(&[u8], TransferProgress) -> Result<()> + MaybeSend,
    {
        if cancel.is_cancelled() {
            return Err(MtpError::Cancelled);
        }

        let tx_id = self.alloc_tx_id();
        self.send_command(op, tx_id, params).await?;

        let read_size = self.transport.bulk_in_chunk_size().max(BULK_IN_CHUNK_SIZE);
        let mut first = self
            .transport
            .bulk_in(read_size)
            .await
            .map_err(|e| annotate_timeout(e, op, "Data IN phase"))?;
        if first.is_empty() {
            first = self
                .transport
                .bulk_in(read_size)
                .await
                .map_err(|e| annotate_timeout(e, op, "Data IN phase"))?;
        }
        let header = ContainerHeader::decode(&first)?;
        if header.transaction_id != tx_id {
            return Err(MtpError::Protocol(format!(
                "container transaction ID mismatch for {op}: expected {tx_id}, got {}",
                header.transaction_id
            )));
        }

        // Device may reply directly with an error Response container instead of a Data phase.
        if header.container_type == ContainerType::Response {
            let resp = ResponseContainer::decode(&first)?;
            if resp.code == ResponseCode::Ok {
                return Ok(0);
            }
            return Err(MtpError::Response {
                code: resp.code,
                operation: op,
                params: resp.params,
            });
        }

        if header.container_type != ContainerType::Data {
            return Err(MtpError::Protocol(format!(
                "expected Data or Response container for {op}, got {:?}",
                header.container_type
            )));
        }

        let mps = self.transport.max_packet_size().max(1);
        let expected_payload_len: Option<u64> = if header.length == CONTAINER_LEN_STREAMING {
            None
        } else {
            let total_len = header.length as u64;
            if total_len < CONTAINER_HEADER_LEN as u64 {
                return Err(MtpError::Protocol(format!(
                    "invalid Data container length {total_len}"
                )));
            }
            Some(total_len - CONTAINER_HEADER_LEN as u64)
        };
        let total_for_progress = expected_payload_len.or(known_size);

        let mut received: u64 = 0;
        let mut trailing = Vec::new();
        let first_payload = &first[CONTAINER_HEADER_LEN..];
        if !first_payload.is_empty() {
            let take = match expected_payload_len {
                Some(exp) => (exp as usize).min(first_payload.len()),
                None => first_payload.len(),
            };
            if take > 0 {
                received += take as u64;
                if let Err(err) = on_chunk(
                    &first_payload[..take],
                    TransferProgress {
                        bytes_transferred: received,
                        total_bytes: total_for_progress,
                    },
                ) {
                    self.transport.bulk_in_pipeline_abort();
                    if matches!(err, MtpError::Cancelled) {
                        let _ = self.transport.cancel_transaction(tx_id).await;
                    }
                    return Err(err);
                }
            }
            if expected_payload_len.is_some() && first_payload.len() > take {
                trailing.extend_from_slice(&first_payload[take..]);
            }
        }

        let mut stream_terminated_by_short_packet = match expected_payload_len {
            Some(exp) => received >= exp,
            None => first.len() % mps != 0,
        };

        while !stream_terminated_by_short_packet {
            if cancel.is_cancelled() {
                self.transport.bulk_in_pipeline_abort();
                let _ = self.transport.cancel_transaction(tx_id).await;
                return Err(MtpError::Cancelled);
            }
            let chunk = match expected_payload_len {
                Some(exp) => self.transport.bulk_in_pipelined(exp - received).await,
                None => self.transport.bulk_in(read_size).await,
            }
            .map_err(|e| annotate_timeout(e, op, "Data IN phase"))?;
            if chunk.is_empty() {
                break;
            }
            let take = match expected_payload_len {
                Some(exp) => ((exp - received) as usize).min(chunk.len()),
                None => chunk.len(),
            };
            if take > 0 {
                received += take as u64;
                if let Err(err) = on_chunk(
                    &chunk[..take],
                    TransferProgress {
                        bytes_transferred: received,
                        total_bytes: total_for_progress,
                    },
                ) {
                    self.transport.bulk_in_pipeline_abort();
                    if matches!(err, MtpError::Cancelled) {
                        let _ = self.transport.cancel_transaction(tx_id).await;
                    }
                    return Err(err);
                }
            }
            if expected_payload_len.is_some() && chunk.len() > take {
                trailing.extend_from_slice(&chunk[take..]);
            }
            stream_terminated_by_short_packet = match expected_payload_len {
                Some(exp) => received >= exp,
                None => chunk.len() % mps != 0,
            };
        }
        self.transport.bulk_in_pipeline_abort();

        self.read_response_container_with_prefix(op, tx_id, trailing)
            .await?;
        Ok(received)
    }

    async fn execute_data_out(
        &mut self,
        op: OperationCode,
        params: &[u32],
        payload: &[u8],
    ) -> Result<ResponseContainer> {
        let cancel = CancelToken::new();
        let mut offset = 0usize;
        self.execute_data_out_stream(
            op,
            params,
            payload.len() as u64,
            &cancel,
            &mut |buf, _| {
                if offset >= payload.len() {
                    return Ok(0);
                }
                let n = (payload.len() - offset).min(buf.len());
                buf[..n].copy_from_slice(&payload[offset..offset + n]);
                offset += n;
                Ok(n)
            },
        )
        .await
    }

    async fn execute_data_out_stream<F>(
        &mut self,
        op: OperationCode,
        params: &[u32],
        total_payload_len: u64,
        cancel: &CancelToken,
        read_chunk: &mut F,
    ) -> Result<ResponseContainer>
    where
        F: FnMut(&mut [u8], TransferProgress) -> Result<usize> + MaybeSend,
    {
        if cancel.is_cancelled() {
            return Err(MtpError::Cancelled);
        }

        let tx_id = self.alloc_tx_id();
        self.send_command(op, tx_id, params).await?;

        let mps = self.transport.max_packet_size().max(1);
        let chunk_cap = ((self.transport.bulk_out_chunk_size() / mps).max(1)) * mps;
        let header = ContainerHeader {
            length: data_container_length(total_payload_len),
            container_type: ContainerType::Data,
            code: op.as_u16(),
            transaction_id: tx_id,
        };
        let mut first_buf = vec![0u8; chunk_cap.max(CONTAINER_HEADER_LEN + mps)];
        let mut hdr_bytes = Vec::with_capacity(CONTAINER_HEADER_LEN);
        header.encode(&mut hdr_bytes);
        first_buf[..CONTAINER_HEADER_LEN].copy_from_slice(&hdr_bytes);

        let mut sent: u64 = 0;
        let mut first_fill = CONTAINER_HEADER_LEN;
        while sent < total_payload_len && first_fill < first_buf.len() {
            if cancel.is_cancelled() {
                let _ = self.transport.cancel_transaction(tx_id).await;
                return Err(MtpError::Cancelled);
            }
            let max_wanted = ((total_payload_len - sent) as usize).min(first_buf.len() - first_fill);
            let n = match read_chunk(
                &mut first_buf[first_fill..first_fill + max_wanted],
                TransferProgress {
                    bytes_transferred: sent,
                    total_bytes: Some(total_payload_len),
                },
            ) {
                Ok(n) => n,
                Err(err) => {
                    if matches!(err, MtpError::Cancelled) {
                        let _ = self.transport.cancel_transaction(tx_id).await;
                    }
                    return Err(err);
                }
            };
            if n == 0 {
                return Err(MtpError::Protocol(format!(
                    "unexpected EOF from upload source after {sent} of {total_payload_len} bytes"
                )));
            }
            first_fill += n;
            sent += n as u64;
        }
        first_buf.truncate(first_fill);
        let mut last_write_len = first_buf.len();
        self.transport
            .bulk_out_submit(first_buf)
            .await
            .map_err(|e| annotate_timeout(e, op, "Data OUT phase"))?;

        while sent < total_payload_len {
            if cancel.is_cancelled() {
                self.transport.bulk_out_abort();
                let _ = self.transport.cancel_transaction(tx_id).await;
                return Err(MtpError::Cancelled);
            }
            let target = ((total_payload_len - sent) as usize).min(chunk_cap);
            let mut buf = vec![0u8; target];
            let mut filled = 0usize;
            while filled < buf.len() {
                let max_wanted = buf.len() - filled;
                let n = match read_chunk(
                    &mut buf[filled..filled + max_wanted],
                    TransferProgress {
                        bytes_transferred: sent,
                        total_bytes: Some(total_payload_len),
                    },
                ) {
                    Ok(n) => n,
                    Err(err) => {
                        self.transport.bulk_out_abort();
                        if matches!(err, MtpError::Cancelled) {
                            let _ = self.transport.cancel_transaction(tx_id).await;
                        }
                        return Err(err);
                    }
                };
                if n == 0 {
                    self.transport.bulk_out_abort();
                    return Err(MtpError::Protocol(format!(
                        "unexpected EOF from upload source after {sent} of {total_payload_len} bytes"
                    )));
                }
                filled += n;
                sent += n as u64;
            }
            buf.truncate(filled);
            last_write_len = buf.len();
            self.transport
                .bulk_out_submit(buf)
                .await
                .map_err(|e| annotate_timeout(e, op, "Data OUT phase"))?;
        }

        if let Err(err) = self.transport.bulk_out_flush().await {
            return Err(annotate_timeout(err, op, "Data OUT phase"));
        }

        // Send ZLP if total container length (12 + payload) ended on an exact USB packet boundary.
        if last_write_len > 0 && last_write_len % mps == 0 {
            self.transport
                .bulk_out(&[])
                .await
                .map_err(|e| annotate_timeout(e, op, "Data OUT ZLP"))?;
        }

        self.read_response_container(op, tx_id).await
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::transport::mock::{MockOptions, MockTransport};

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        match Pin::as_mut(&mut fut).poll(&mut cx) {
            Poll::Ready(val) => val,
            Poll::Pending => panic!("MockTransport futures must complete synchronously"),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn session_and_futures_are_send() {
        fn assert_send<T: Send>() {}
        fn assert_fut_send<F: Future + Send>(_: F) {}

        assert_send::<MtpSession<MockTransport>>();
        let t = MockTransport::new(MockOptions::default());
        assert_fut_send(MtpSession::open(t));
    }

    #[test]
    fn open_session_recovery_and_storages() {
        let transport = MockTransport::sample_android(MockOptions {
            start_with_open_session: true,
            ..Default::default()
        });
        let mut session = block_on(MtpSession::open(transport)).unwrap();
        assert_eq!(session.device_info().model, "Pixel 9 Simulator");

        let storages = block_on(session.storages()).unwrap();
        assert_eq!(storages.len(), 2);
        assert_eq!(storages[0].description, "Internal shared storage");
        assert_eq!(storages[1].description, "SD card");

        let _transport = block_on(session.close()).unwrap();
    }

    #[test]
    fn list_dir_prop_list_and_fallback_with_large_file() {
        let six_gib: u64 = 6 * 1024 * 1024 * 1024 + 777;
        for use_prop_list in [true, false] {
            let transport = MockTransport::sample_android(MockOptions {
                supports_prop_list: use_prop_list,
                ..Default::default()
            });
            let big_handle =
                transport.add_virtual_large_file(0x0001_0001, 0, "huge_backup.tar", six_gib);
            let mut session = block_on(MtpSession::open(transport)).unwrap();

            let root_entries = if use_prop_list {
                block_on(session.list_dir_prop_list(0x0001_0001, None)).unwrap()
            } else {
                block_on(session.list_dir(0x0001_0001, None)).unwrap()
            };
            let big = root_entries
                .iter()
                .find(|e| e.handle == big_handle)
                .expect("large file listed");
            assert_eq!(big.name, "huge_backup.tar");
            assert_eq!(big.size, six_gib);

            let dcim = root_entries.iter().find(|e| e.name == "DCIM").unwrap();
            assert!(dcim.is_folder);
            let dcim_children = if use_prop_list {
                block_on(session.list_dir_prop_list(0x0001_0001, Some(dcim.handle))).unwrap()
            } else {
                block_on(session.list_dir(0x0001_0001, Some(dcim.handle))).unwrap()
            };
            assert_eq!(dcim_children.len(), 1);
            assert_eq!(dcim_children[0].name, "Camera");

            let camera_children = if use_prop_list {
                block_on(session.list_dir_prop_list(0x0001_0001, Some(dcim_children[0].handle)))
                    .unwrap()
            } else {
                block_on(session.list_dir(0x0001_0001, Some(dcim_children[0].handle))).unwrap()
            };
            assert_eq!(camera_children.len(), 1);
            assert_eq!(camera_children[0].name, "IMG_0001.jpg");
        }
    }

    #[test]
    fn exact_packet_multiple_upload_and_download_use_zlp() {
        let transport = MockTransport::new(MockOptions {
            max_packet_size: 512,
            ..Default::default()
        });
        let mut session = block_on(MtpSession::open(transport)).unwrap();

        // 512 - 12 = 500 bytes -> total Data container = 512 bytes (exact multiple of 512).
        let payload: Vec<u8> = (0..500).map(|i| (i % 251) as u8).collect();
        let handle =
            block_on(session.upload_bytes(0x0001_0001, None, "exact512.bin", &payload)).unwrap();
        assert!(session.transport().out_zlp_count() >= 1);
        assert_eq!(
            session.transport().get_stored_bytes(handle).as_deref(),
            Some(payload.as_slice())
        );

        let downloaded = block_on(session.download_to_vec(handle)).unwrap();
        assert_eq!(downloaded, payload);
        assert!(session.transport().in_zlp_count() >= 1);
    }

    #[test]
    fn streaming_unbounded_download_with_0xffffffff_header() {
        let transport = MockTransport::new(MockOptions {
            max_packet_size: 512,
            force_streaming_download_header: true,
            in_chunk_size: 512,
            ..Default::default()
        });
        // 1012 + 12 = 1024 bytes (exact multiple of 512 -> tests ZLP termination in streaming mode)
        let payload: Vec<u8> = (0..1012).map(|i| (i * 7 % 256) as u8).collect();
        let h1 = transport.add_file(0x0001_0001, 0, "stream_exact.bin", payload.clone());
        // 700 + 12 = 712 bytes (short packet termination)
        let payload2 = vec![0x5A; 700];
        let h2 = transport.add_file(0x0001_0001, 0, "stream_short.bin", payload2.clone());

        let mut session = block_on(MtpSession::open(transport)).unwrap();
        assert_eq!(block_on(session.download_to_vec(h1)).unwrap(), payload);
        assert_eq!(block_on(session.download_to_vec(h2)).unwrap(), payload2);
    }

    #[test]
    fn early_error_response_on_data_in_operation() {
        let transport = MockTransport::new(MockOptions::default());
        let mut session = block_on(MtpSession::open(transport)).unwrap();
        let err = block_on(session.download_to_vec(9999)).unwrap_err();
        assert_eq!(
            err,
            MtpError::Response {
                code: ResponseCode::InvalidObjectHandle,
                operation: OperationCode::GetObject,
                params: vec![],
            }
        );
    }

    #[test]
    fn multi_chunk_progress_and_cancellation() {
        let transport = MockTransport::new(MockOptions {
            max_packet_size: 512,
            in_chunk_size: 512,
            ..Default::default()
        });
        let big_payload = vec![0x3C; 200_000];
        let h = transport.add_file(0x0001_0001, 0, "chunked.bin", big_payload.clone());

        let mut session = block_on(MtpSession::open(transport)).unwrap();
        let cancel = CancelToken::new();
        let mut progress_points = Vec::new();
        let mut downloaded = Vec::new();
        let total = block_on(session.download_stream(
            h,
            Some(big_payload.len() as u64),
            &cancel,
            |chunk, prog| {
                downloaded.extend_from_slice(chunk);
                progress_points.push(prog);
                Ok(())
            },
        ))
        .unwrap();
        assert_eq!(total, big_payload.len() as u64);
        assert_eq!(downloaded, big_payload);
        assert!(progress_points.len() >= 3);
        assert_eq!(
            progress_points.last().copied(),
            Some(TransferProgress {
                bytes_transferred: 200_000,
                total_bytes: Some(200_000),
            })
        );

        // Now test cancellation mid-stream on upload
        let cancel_upload = CancelToken::new();
        let mut calls = 0usize;
        let err = block_on(session.upload_stream(
            0x0001_0001,
            None,
            "cancelled.bin",
            200_000,
            &cancel_upload,
            |buf, _| {
                calls += 1;
                if calls == 2 {
                    cancel_upload.cancel();
                }
                buf.fill(1);
                Ok(buf.len())
            },
        ))
        .unwrap_err();
        assert_eq!(err, MtpError::Cancelled);
    }

    #[test]
    fn create_folder_rename_and_delete() {
        let transport = MockTransport::new(MockOptions::default());
        let mut session = block_on(MtpSession::open(transport)).unwrap();

        let folder_h = block_on(session.create_folder(0x0001_0001, None, "MyAlbum")).unwrap();
        let file_h = block_on(session.upload_bytes(
            0x0001_0001,
            Some(folder_h),
            "photo.jpg",
            b"jpegdata",
        ))
        .unwrap();

        block_on(session.rename(file_h, "sunset.jpg")).unwrap();
        let entries = block_on(session.list_dir(0x0001_0001, Some(folder_h))).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "sunset.jpg");

        block_on(session.delete(folder_h)).unwrap();
        let root = block_on(session.list_dir(0x0001_0001, None)).unwrap();
        assert!(root.is_empty());
    }

    struct CoalescedChunkTransport {
        in_chunks: std::collections::VecDeque<Vec<u8>>,
        max_packet_size: usize,
    }

    impl MtpTransport for CoalescedChunkTransport {
        fn max_packet_size(&self) -> usize {
            self.max_packet_size
        }

        async fn bulk_out<'a>(&'a mut self, data: &'a [u8]) -> Result<usize> {
            Ok(data.len())
        }

        async fn bulk_in(&mut self, _max_len: usize) -> Result<Vec<u8>> {
            Ok(self.in_chunks.pop_front().unwrap_or_default())
        }

        async fn interrupt_in(&mut self, _max_len: usize) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }
    }

    fn encode_data_container(op: OperationCode, tx_id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(CONTAINER_HEADER_LEN + payload.len());
        ContainerHeader {
            length: data_container_length(payload.len() as u64),
            container_type: ContainerType::Data,
            code: op.as_u16(),
            transaction_id: tx_id,
        }
        .encode(&mut out);
        out.extend_from_slice(payload);
        out
    }

    fn build_minimal_device_info_bytes() -> Vec<u8> {
        let mut w = WireWriter::new();
        w.write_u16(100); // standard_version
        w.write_u32(6); // vendor_extension_id
        w.write_u16(100); // vendor_extension_version
        w.write_mtp_string("microsoft.com: 1.0;").unwrap();
        w.write_u16(0); // functional_mode
        w.write_u16_array(&[0x1001, 0x1002]); // ops
        w.write_u16_array(&[]); // events
        w.write_u16_array(&[]); // device props
        w.write_u16_array(&[]); // capture formats
        w.write_u16_array(&[]); // image formats
        w.write_mtp_string("Google").unwrap();
        w.write_mtp_string("Pixel 9a").unwrap();
        w.write_mtp_string("1.0").unwrap();
        w.write_mtp_string("ABC123").unwrap();
        w.into_bytes()
    }

    #[test]
    fn coalesced_data_and_response_in_first_and_subsequent_chunks() {
        let dev_info_payload = build_minimal_device_info_bytes();
        let mut get_dev_info_coalesced =
            encode_data_container(OperationCode::GetDeviceInfo, 1, &dev_info_payload);
        get_dev_info_coalesced.extend_from_slice(
            &ResponseContainer {
                code: ResponseCode::Ok,
                transaction_id: 1,
                params: vec![],
            }
            .encode()
            .unwrap(),
        );

        let open_resp = ResponseContainer {
            code: ResponseCode::Ok,
            transaction_id: 0,
            params: vec![],
        }
        .encode()
        .unwrap();

        // Next, download_to_vec(1) where Data spans 2 chunks and Response is coalesced into chunk #2.
        let file_payload: Vec<u8> = (0..600).map(|i| (i % 251) as u8).collect();
        let mut full_download = encode_data_container(OperationCode::GetObject, 2, &file_payload);
        full_download.extend_from_slice(
            &ResponseContainer {
                code: ResponseCode::Ok,
                transaction_id: 2,
                params: vec![],
            }
            .encode()
            .unwrap(),
        );
        let split_at = 512;
        let dl_chunk1 = full_download[..split_at].to_vec();
        let dl_chunk2 = full_download[split_at..].to_vec();

        let transport = CoalescedChunkTransport {
            in_chunks: std::collections::VecDeque::from([
                open_resp,
                get_dev_info_coalesced,
                dl_chunk1,
                dl_chunk2,
            ]),
            max_packet_size: 512,
        };

        let mut session = block_on(MtpSession::open(transport)).unwrap();
        assert_eq!(session.device_info().model, "Pixel 9a");
        let downloaded = block_on(session.download_to_vec(1)).unwrap();
        assert_eq!(downloaded, file_payload);
    }

    #[test]
    fn streaming_dir_listing_prop_list_batched_fallback_and_cancel() {
        // 1. PropList fast path for subfolder
        let transport = MockTransport::sample_android(MockOptions {
            supports_prop_list: true,
            ..Default::default()
        });
        let mut session = block_on(MtpSession::open(transport)).unwrap();
        let root = block_on(session.list_dir(0x0001_0001, None)).unwrap();
        let dcim = root.iter().find(|e| e.name == "DCIM").unwrap();

        let cancel = CancelToken::new();
        let mut batches = 0usize;
        let listed = block_on(session.list_dir_streaming(
            0x0001_0001,
            Some(dcim.handle),
            &cancel,
            |batch, loaded, total| {
                batches += 1;
                assert_eq!(loaded, total);
                assert_eq!(batch.len(), total);
            },
        ))
        .unwrap();
        assert_eq!(batches, 1);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Camera");

        // 2. Handles fallback with >50 items emits multiple batches
        let fallback_transport = MockTransport::new(MockOptions {
            supports_prop_list: false,
            ..Default::default()
        });
        for i in 0..75u32 {
            fallback_transport.add_file(
                0x0001_0001,
                0,
                &format!("IMG_{i:04}.jpg"),
                vec![i as u8; 16],
            );
        }
        let mut fb_session = block_on(MtpSession::open(fallback_transport)).unwrap();
        let mut batch_progress = Vec::new();
        let all = block_on(fb_session.list_dir_streaming(
            0x0001_0001,
            None,
            &CancelToken::new(),
            |batch, loaded, total| {
                batch_progress.push((batch.len(), loaded, total));
            },
        ))
        .unwrap();
        assert_eq!(all.len(), 75);
        assert_eq!(batch_progress, vec![(50, 50, 75), (25, 75, 75)]);

        // 3. Cancelled listing aborts cleanly
        let cancel_mid = CancelToken::new();
        let err = block_on(fb_session.list_dir_streaming(
            0x0001_0001,
            None,
            &cancel_mid,
            |_batch, _loaded, _total| {
                cancel_mid.cancel();
            },
        ))
        .unwrap_err();
        assert_eq!(err, MtpError::Cancelled);
    }

    #[test]
    fn resume_partial_download_and_preserve_upload_modified() {
        let transport = MockTransport::new(MockOptions::default());
        let mut session = block_on(MtpSession::open(transport)).unwrap();

        let payload: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
        let mut offset = 0usize;
        let handle = block_on(session.upload_stream_with_modified(
            0x0001_0001,
            None,
            "holiday.bin",
            payload.len() as u64,
            Some("20250615T143022"),
            &CancelToken::new(),
            |buf: &mut [u8], _| {
                if offset >= payload.len() {
                    return Ok(0);
                }
                let n = (payload.len() - offset).min(buf.len());
                buf[..n].copy_from_slice(&payload[offset..offset + n]);
                offset += n;
                Ok(n)
            },
        ))
        .unwrap();

        let entry = block_on(session.object_info(handle)).unwrap();
        assert_eq!(entry.date_modified.as_deref(), Some("20250615T143022"));
        assert!(session.supports_partial_download(payload.len() as u64));

        // Download first 3,000 bytes then resume remaining 7,000 bytes.
        let mut resumed = payload[..3_000].to_vec();
        let total = block_on(session.download_stream_from(
            handle,
            3_000,
            payload.len() as u64,
            &CancelToken::new(),
            |chunk, _| {
                resumed.extend_from_slice(chunk);
                Ok(())
            },
        ))
        .unwrap();
        assert_eq!(total, payload.len() as u64);
        assert_eq!(resumed, payload);
    }

    struct CancelSpyTransport {
        cancelled_txs: Vec<u32>,
        in_chunks: std::collections::VecDeque<Vec<u8>>,
        max_packet_size: usize,
    }

    impl MtpTransport for CancelSpyTransport {
        fn max_packet_size(&self) -> usize {
            self.max_packet_size
        }

        async fn bulk_out<'a>(&'a mut self, data: &'a [u8]) -> Result<usize> {
            Ok(data.len())
        }

        async fn bulk_in(&mut self, _max_len: usize) -> Result<Vec<u8>> {
            Ok(self.in_chunks.pop_front().unwrap_or_default())
        }

        async fn interrupt_in(&mut self, _max_len: usize) -> Result<Vec<u8>> {
            Ok(Vec::new())
        }

        async fn cancel_transaction(&mut self, tx_id: u32) -> Result<()> {
            self.cancelled_txs.push(tx_id);
            self.in_chunks.clear();
            Ok(())
        }
    }

    #[test]
    fn mid_transfer_cancel_sends_cancel_transaction() {
        let open_resp = ResponseContainer {
            code: ResponseCode::Ok,
            transaction_id: 0,
            params: vec![],
        }
        .encode()
        .unwrap();
        let dev_info_payload = build_minimal_device_info_bytes();
        let mut dev_info_pkt =
            encode_data_container(OperationCode::GetDeviceInfo, 1, &dev_info_payload);
        dev_info_pkt.extend_from_slice(
            &ResponseContainer {
                code: ResponseCode::Ok,
                transaction_id: 1,
                params: vec![],
            }
            .encode()
            .unwrap(),
        );

        // Prepare GetObject (tx_id = 2) with 16 KiB payload split into 1024-byte chunks.
        let file_data = encode_data_container(OperationCode::GetObject, 2, &[0xAB; 16_384]);
        let chunks: Vec<Vec<u8>> = file_data.chunks(1024).map(|c| c.to_vec()).collect();
        let mut queue = std::collections::VecDeque::from([open_resp, dev_info_pkt]);
        queue.extend(chunks);

        let transport = CancelSpyTransport {
            cancelled_txs: Vec::new(),
            in_chunks: queue,
            max_packet_size: 512,
        };
        let mut session = block_on(MtpSession::open(transport)).unwrap();

        let cancel_dl = CancelToken::new();
        let err = block_on(session.download_stream(1, Some(16_384), &cancel_dl, |_, _| {
            cancel_dl.cancel();
            Ok(())
        }))
        .unwrap_err();
        assert_eq!(err, MtpError::Cancelled);
        assert_eq!(session.transport().cancelled_txs, vec![2]);

        let cancel_ul = CancelToken::new();
        let mut ul_calls = 0usize;
        let send_info_resp = ResponseContainer {
            code: ResponseCode::Ok,
            transaction_id: 3,
            params: vec![0x0001_0001, 0, 99],
        }
        .encode()
        .unwrap();
        session.transport_mut().in_chunks.push_back(send_info_resp);

        let err = block_on(session.upload_stream(
            0x0001_0001,
            None,
            "abort.bin",
            200_000,
            &cancel_ul,
            |buf, _| {
                ul_calls += 1;
                if ul_calls == 2 {
                    cancel_ul.cancel();
                }
                buf.fill(7);
                Ok(buf.len())
            },
        ))
        .unwrap_err();
        assert_eq!(err, MtpError::Cancelled);
        assert_eq!(session.transport().cancelled_txs, vec![2, 4]);
    }

    #[test]
    fn first_chunk_cancel_callback_sends_cancel_transaction() {
        let open_resp = ResponseContainer {
            code: ResponseCode::Ok,
            transaction_id: 0,
            params: vec![],
        }
        .encode()
        .unwrap();
        let dev_info_payload = build_minimal_device_info_bytes();
        let mut dev_info_pkt =
            encode_data_container(OperationCode::GetDeviceInfo, 1, &dev_info_payload);
        dev_info_pkt.extend_from_slice(
            &ResponseContainer {
                code: ResponseCode::Ok,
                transaction_id: 1,
                params: vec![],
            }
            .encode()
            .unwrap(),
        );
        let file_data = encode_data_container(OperationCode::GetObject, 2, &[0xCD; 8192]);
        let mut queue = std::collections::VecDeque::from([open_resp, dev_info_pkt]);
        queue.extend(file_data.chunks(1024).map(|c| c.to_vec()));

        let transport = CancelSpyTransport {
            cancelled_txs: Vec::new(),
            in_chunks: queue,
            max_packet_size: 512,
        };
        let mut session = block_on(MtpSession::open(transport)).unwrap();
        let err = block_on(session.download_stream(1, Some(8192), &CancelToken::new(), |_, _| {
            Err(MtpError::Cancelled)
        }))
        .unwrap_err();
        assert_eq!(err, MtpError::Cancelled);
        assert_eq!(session.transport().cancelled_txs, vec![2]);
    }
}
