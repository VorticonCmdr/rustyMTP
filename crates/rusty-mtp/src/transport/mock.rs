//! In-memory wire-level MTP device simulator for tests and offline GUI development.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;

use crate::error::{MtpError, Result};
use crate::protocol::codec::{WireReader, WireWriter};
use crate::protocol::codes::{
    ALL_FORMATS, ALL_STORAGES, CONTAINER_LEN_STREAMING, ContainerType, OBJECT_SIZE_64BIT_SENTINEL,
    ObjectFormat, ObjectPropCode, OperationCode, PARENT_ALL_OBJECTS, PARENT_ROOT_FOR_LIST,
    PARENT_ROOT_FOR_SEND, ResponseCode,
};
use crate::protocol::container::{
    CONTAINER_HEADER_LEN, CommandContainer, ContainerHeader, ResponseContainer,
    data_container_length,
};
use crate::protocol::dataset::{
    DeviceInfo, ObjectInfo, PropListEntry, PropValue, StorageInfo, encode_object_prop_list,
};
use crate::transport::MtpTransport;

/// Configuration knobs for [`MockTransport`].
#[derive(Debug, Clone)]
pub struct MockOptions {
    /// USB bulk endpoint max packet size (default `512`).
    pub max_packet_size: usize,
    /// Whether `GetDeviceInfo` advertises and handles `GetObjectPropList` (default `true`).
    pub supports_prop_list: bool,
    /// Whether device-to-host bulk-IN responses emit a ZLP when total length is an exact
    /// multiple of `max_packet_size` (default `true`).
    pub send_zlp_on_exact_multiple: bool,
    /// Force `GetObject` Data containers to report `0xFFFF_FFFF` length (unbounded streaming mode).
    pub force_streaming_download_header: bool,
    /// Start with an already-open session so `OpenSession` first returns `SessionAlreadyOpen`.
    pub start_with_open_session: bool,
    /// Maximum IN packet slice size pushed per `bulk_in` read (default `1024`).
    pub in_chunk_size: usize,
}

impl Default for MockOptions {
    fn default() -> Self {
        Self {
            max_packet_size: 512,
            supports_prop_list: true,
            send_zlp_on_exact_multiple: true,
            force_streaming_download_header: false,
            start_with_open_session: false,
            in_chunk_size: 1024,
        }
    }
}

#[derive(Debug, Clone)]
enum StoredPayload {
    Bytes(Vec<u8>),
    /// Virtual sparse payload of `size` bytes (used to simulate >4 GiB files in tests).
    VirtualZeroes(u64),
}

impl StoredPayload {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(b) => b.len() as u64,
            Self::VirtualZeroes(sz) => *sz,
        }
    }

    fn slice(&self, offset: u64, max_len: u32) -> Vec<u8> {
        let total = self.len();
        if offset >= total {
            return Vec::new();
        }
        let avail = (total - offset).min(max_len as u64) as usize;
        match self {
            Self::Bytes(b) => {
                let start = offset as usize;
                b[start..start + avail].to_vec()
            }
            Self::VirtualZeroes(_) => vec![0u8; avail],
        }
    }
}

#[derive(Debug, Clone)]
struct MockObject {
    handle: u32,
    storage_id: u32,
    parent_handle: u32,
    format: ObjectFormat,
    name: String,
    payload: StoredPayload,
    date_created: String,
    date_modified: String,
}

impl MockObject {
    fn to_object_info(&self) -> ObjectInfo {
        let size = self.payload.len();
        let compressed_size = u32::try_from(size).unwrap_or(OBJECT_SIZE_64BIT_SENTINEL);
        ObjectInfo {
            storage_id: self.storage_id,
            format: self.format,
            protection_status: 0,
            compressed_size,
            thumb_format: 0,
            thumb_compressed_size: 0,
            thumb_pix_width: 0,
            thumb_pix_height: 0,
            image_pix_width: 0,
            image_pix_height: 0,
            image_bit_depth: 0,
            parent_object: self.parent_handle,
            association_type: if self.format.is_folder() { 1 } else { 0 },
            association_desc: 0,
            sequence_number: 0,
            filename: self.name.clone(),
            date_created: self.date_created.clone(),
            date_modified: self.date_modified.clone(),
            keywords: String::new(),
        }
    }

    fn prop_entries(&self) -> Vec<PropListEntry> {
        vec![
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::StorageId,
                value: PropValue::Uint32(self.storage_id),
            },
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::ObjectFormat,
                value: PropValue::Uint16(self.format.as_u16()),
            },
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::ObjectSize,
                value: PropValue::Uint64(self.payload.len()),
            },
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::ObjectFileName,
                value: PropValue::String(self.name.clone()),
            },
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::ParentObject,
                value: PropValue::Uint32(self.parent_handle),
            },
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::DateCreated,
                value: PropValue::String(self.date_created.clone()),
            },
            PropListEntry {
                handle: self.handle,
                prop_code: ObjectPropCode::DateModified,
                value: PropValue::String(self.date_modified.clone()),
            },
        ]
    }
}

#[derive(Debug)]
enum ExpectOutPhase {
    Command,
    Data {
        cmd: CommandContainer,
        expected_total: Option<u64>,
        buf: Vec<u8>,
    },
}

#[derive(Debug)]
struct PendingUpload {
    storage_id: u32,
    parent_handle: u32,
    info: ObjectInfo,
    handle: u32,
}

#[derive(Debug)]
struct MockState {
    options: MockOptions,
    session_open: bool,
    next_handle: u32,
    storages: BTreeMap<u32, StorageInfo>,
    objects: BTreeMap<u32, MockObject>,
    pending_upload: Option<PendingUpload>,
    out_phase: ExpectOutPhase,
    in_queue: VecDeque<Vec<u8>>,
    out_zlp_count: usize,
    in_zlp_count: usize,
}

impl MockState {
    fn new(options: MockOptions) -> Self {
        Self {
            session_open: options.start_with_open_session,
            options,
            next_handle: 1,
            storages: BTreeMap::new(),
            objects: BTreeMap::new(),
            pending_upload: None,
            out_phase: ExpectOutPhase::Command,
            in_queue: VecDeque::new(),
            out_zlp_count: 0,
            in_zlp_count: 0,
        }
    }

    fn device_info(&self) -> DeviceInfo {
        let mut ops = vec![
            OperationCode::GetDeviceInfo.as_u16(),
            OperationCode::OpenSession.as_u16(),
            OperationCode::CloseSession.as_u16(),
            OperationCode::GetStorageIds.as_u16(),
            OperationCode::GetStorageInfo.as_u16(),
            OperationCode::GetNumObjects.as_u16(),
            OperationCode::GetObjectHandles.as_u16(),
            OperationCode::GetObjectInfo.as_u16(),
            OperationCode::GetObject.as_u16(),
            OperationCode::DeleteObject.as_u16(),
            OperationCode::SendObjectInfo.as_u16(),
            OperationCode::SendObject.as_u16(),
            OperationCode::GetPartialObject.as_u16(),
            OperationCode::GetPartialObject64.as_u16(),
            OperationCode::GetObjectPropsSupported.as_u16(),
            OperationCode::GetObjectPropValue.as_u16(),
            OperationCode::SetObjectPropValue.as_u16(),
        ];
        if self.options.supports_prop_list {
            ops.push(OperationCode::GetObjectPropList.as_u16());
        }
        DeviceInfo {
            standard_version: 100,
            vendor_extension_id: 6,
            vendor_extension_version: 100,
            vendor_extension_desc: "microsoft.com: 1.0; android.com: 1.0;".into(),
            functional_mode: 0,
            operations_supported: ops,
            events_supported: vec![],
            device_properties_supported: vec![],
            capture_formats: vec![],
            image_formats: vec![
                ObjectFormat::Association.as_u16(),
                ObjectFormat::Undefined.as_u16(),
                ObjectFormat::Text.as_u16(),
                ObjectFormat::Jpeg.as_u16(),
                ObjectFormat::Png.as_u16(),
                ObjectFormat::Mp4.as_u16(),
            ],
            manufacturer: "MockAndroid".into(),
            model: "Pixel 9 Simulator".into(),
            device_version: "15.0".into(),
            serial_number: "MOCK-0001".into(),
        }
    }

    fn enqueue_data_in(&mut self, op: OperationCode, tx_id: u32, payload: &[u8], force_streaming: bool) {
        let len_field = if force_streaming {
            CONTAINER_LEN_STREAMING
        } else {
            data_container_length(payload.len() as u64)
        };
        let mut full = Vec::with_capacity(CONTAINER_HEADER_LEN + payload.len());
        ContainerHeader {
            length: len_field,
            container_type: ContainerType::Data,
            code: op.as_u16(),
            transaction_id: tx_id,
        }
        .encode(&mut full);
        full.extend_from_slice(payload);

        let chunk_size = self.options.in_chunk_size.max(self.options.max_packet_size);
        for chunk in full.chunks(chunk_size) {
            self.in_queue.push_back(chunk.to_vec());
        }
        let mps = self.options.max_packet_size;
        if (force_streaming || self.options.send_zlp_on_exact_multiple)
            && !full.is_empty()
            && full.len() % mps == 0
        {
            self.in_queue.push_back(Vec::new());
            self.in_zlp_count += 1;
        }
    }

    fn enqueue_response(&mut self, code: ResponseCode, tx_id: u32, params: Vec<u32>) {
        let resp = ResponseContainer {
            code,
            transaction_id: tx_id,
            params,
        }
        .encode()
        .expect("response container encodes");
        self.in_queue.push_back(resp);
    }

    fn handle_bulk_out(&mut self, data: &[u8]) -> Result<usize> {
        let is_zlp = data.is_empty();
        if is_zlp {
            self.out_zlp_count += 1;
        }

        let phase = std::mem::replace(&mut self.out_phase, ExpectOutPhase::Command);
        match phase {
            ExpectOutPhase::Command => {
                if is_zlp {
                    return Err(MtpError::Protocol("unexpected ZLP in command phase".into()));
                }
                let cmd = CommandContainer::decode(data)?;
                match cmd.code {
                    OperationCode::SendObjectInfo | OperationCode::SendObject => {
                        self.out_phase = ExpectOutPhase::Data {
                            cmd,
                            expected_total: None,
                            buf: Vec::new(),
                        };
                    }
                    OperationCode::SetObjectPropValue => {
                        self.out_phase = ExpectOutPhase::Data {
                            cmd,
                            expected_total: None,
                            buf: Vec::new(),
                        };
                    }
                    _ => self.dispatch_command(cmd, None),
                }
            }
            ExpectOutPhase::Data {
                cmd,
                mut expected_total,
                mut buf,
            } => {
                buf.extend_from_slice(data);
                if expected_total.is_none() && buf.len() >= CONTAINER_HEADER_LEN {
                    let hdr = ContainerHeader::decode(&buf[..CONTAINER_HEADER_LEN])?;
                    if hdr.container_type != ContainerType::Data {
                        return Err(MtpError::Protocol(format!(
                            "expected Data container, got {:?}",
                            hdr.container_type
                        )));
                    }
                    if hdr.transaction_id != cmd.transaction_id {
                        return Err(MtpError::Protocol(format!(
                            "data tx mismatch: expected {}, got {}",
                            cmd.transaction_id, hdr.transaction_id
                        )));
                    }
                    expected_total = if hdr.length == CONTAINER_LEN_STREAMING {
                        Some(u64::MAX)
                    } else {
                        Some(hdr.length as u64)
                    };
                }

                let mps = self.options.max_packet_size;
                let done = match expected_total {
                    Some(u64::MAX) => is_zlp || (!data.is_empty() && data.len() % mps != 0),
                    Some(total) => {
                        let received = buf.len() as u64;
                        if received > total {
                            return Err(MtpError::Protocol(format!(
                                "received {received} bytes exceeding container length {total}"
                            )));
                        }
                        if received < total {
                            false
                        } else if total % (mps as u64) == 0 {
                            // Require explicit ZLP if total is exact multiple of max_packet_size.
                            is_zlp
                        } else {
                            true
                        }
                    }
                    None => false,
                };

                if done {
                    let payload = buf.split_off(CONTAINER_HEADER_LEN);
                    self.dispatch_command(cmd, Some(payload));
                } else {
                    self.out_phase = ExpectOutPhase::Data {
                        cmd,
                        expected_total,
                        buf,
                    };
                }
            }
        }
        Ok(data.len())
    }

    fn dispatch_command(&mut self, cmd: CommandContainer, data_out: Option<Vec<u8>>) {
        let tx = cmd.transaction_id;
        match cmd.code {
            OperationCode::OpenSession => {
                if self.session_open {
                    self.enqueue_response(ResponseCode::SessionAlreadyOpen, tx, vec![1]);
                } else {
                    self.session_open = true;
                    self.enqueue_response(ResponseCode::Ok, tx, vec![]);
                }
            }
            OperationCode::CloseSession => {
                if !self.session_open {
                    self.enqueue_response(ResponseCode::SessionNotOpen, tx, vec![]);
                } else {
                    self.session_open = false;
                    self.enqueue_response(ResponseCode::Ok, tx, vec![]);
                }
            }
            OperationCode::GetDeviceInfo => {
                let bytes = self.device_info().encode().expect("device info encodes");
                self.enqueue_data_in(cmd.code, tx, &bytes, false);
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            _ if !self.session_open => {
                self.enqueue_response(ResponseCode::SessionNotOpen, tx, vec![]);
            }
            OperationCode::GetStorageIds => {
                let ids: Vec<u32> = self.storages.keys().copied().collect();
                let mut w = WireWriter::new();
                w.write_u32_array(&ids);
                self.enqueue_data_in(cmd.code, tx, &w.into_bytes(), false);
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            OperationCode::GetStorageInfo => {
                let storage_id = cmd.params.first().copied().unwrap_or(0);
                match self.storages.get(&storage_id) {
                    Some(info) => {
                        let bytes = info.encode().expect("storage info encodes");
                        self.enqueue_data_in(cmd.code, tx, &bytes, false);
                        self.enqueue_response(ResponseCode::Ok, tx, vec![]);
                    }
                    None => self.enqueue_response(ResponseCode::InvalidStorageId, tx, vec![]),
                }
            }
            OperationCode::GetObjectHandles => {
                let storage_id = cmd.params.first().copied().unwrap_or(ALL_STORAGES);
                let format = cmd.params.get(1).copied().unwrap_or(ALL_FORMATS);
                let parent = cmd.params.get(2).copied().unwrap_or(PARENT_ALL_OBJECTS);

                if storage_id != ALL_STORAGES && !self.storages.contains_key(&storage_id) {
                    self.enqueue_response(ResponseCode::InvalidStorageId, tx, vec![]);
                    return;
                }
                let handles: Vec<u32> = self
                    .objects
                    .values()
                    .filter(|obj| storage_id == ALL_STORAGES || obj.storage_id == storage_id)
                    .filter(|obj| format == ALL_FORMATS || obj.format.as_u16() as u32 == format)
                    .filter(|obj| match parent {
                        PARENT_ALL_OBJECTS => true,
                        PARENT_ROOT_FOR_LIST => obj.parent_handle == 0,
                        p => obj.parent_handle == p,
                    })
                    .map(|obj| obj.handle)
                    .collect();

                let mut w = WireWriter::new();
                w.write_u32_array(&handles);
                self.enqueue_data_in(cmd.code, tx, &w.into_bytes(), false);
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            OperationCode::GetObjectInfo => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                match self.objects.get(&handle) {
                    Some(obj) => {
                        let bytes = obj.to_object_info().encode().expect("object info encodes");
                        self.enqueue_data_in(cmd.code, tx, &bytes, false);
                        self.enqueue_response(ResponseCode::Ok, tx, vec![]);
                    }
                    None => self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]),
                }
            }
            OperationCode::GetObjectPropList => {
                if !self.options.supports_prop_list {
                    self.enqueue_response(ResponseCode::OperationNotSupported, tx, vec![]);
                    return;
                }
                let handle = cmd.params.first().copied().unwrap_or(0);
                let format = cmd.params.get(1).copied().unwrap_or(ALL_FORMATS);
                let prop_code = cmd.params.get(2).copied().unwrap_or(0xFFFF_FFFF);
                let depth = cmd.params.get(4).copied().unwrap_or(0);

                if handle != PARENT_ROOT_FOR_LIST
                    && handle != 0
                    && !self.objects.contains_key(&handle)
                {
                    self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]);
                    return;
                }

                let target_parent = if handle == PARENT_ROOT_FOR_LIST {
                    0
                } else {
                    handle
                };
                let mut props = Vec::new();
                for obj in self.objects.values() {
                    let matches = if depth == 0 {
                        obj.handle == handle
                    } else {
                        obj.parent_handle == target_parent
                    };
                    if !matches {
                        continue;
                    }
                    if format != ALL_FORMATS && obj.format.as_u16() as u32 != format {
                        continue;
                    }
                    for entry in obj.prop_entries() {
                        if prop_code == 0xFFFF_FFFF || entry.prop_code.as_u16() as u32 == prop_code
                        {
                            props.push(entry);
                        }
                    }
                }
                let bytes = encode_object_prop_list(&props).expect("prop list encodes");
                self.enqueue_data_in(cmd.code, tx, &bytes, false);
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            OperationCode::GetObjectPropValue => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                let prop = ObjectPropCode::from_u16(cmd.params.get(1).copied().unwrap_or(0) as u16);
                let Some(obj) = self.objects.get(&handle) else {
                    self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]);
                    return;
                };
                let mut w = WireWriter::new();
                match prop {
                    ObjectPropCode::ObjectSize => w.write_u64(obj.payload.len()),
                    ObjectPropCode::ObjectFileName => {
                        w.write_mtp_string(&obj.name).expect("name encodes");
                    }
                    ObjectPropCode::StorageId => w.write_u32(obj.storage_id),
                    ObjectPropCode::ParentObject => w.write_u32(obj.parent_handle),
                    ObjectPropCode::ObjectFormat => w.write_u16(obj.format.as_u16()),
                    _ => {
                        self.enqueue_response(ResponseCode::ObjectPropNotSupported, tx, vec![]);
                        return;
                    }
                }
                self.enqueue_data_in(cmd.code, tx, &w.into_bytes(), false);
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            OperationCode::SetObjectPropValue => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                let prop = ObjectPropCode::from_u16(cmd.params.get(1).copied().unwrap_or(0) as u16);
                let payload = data_out.unwrap_or_default();
                let Some(obj) = self.objects.get_mut(&handle) else {
                    self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]);
                    return;
                };
                match prop {
                    ObjectPropCode::ObjectFileName => {
                        let mut r = WireReader::new(&payload);
                        match r.read_mtp_string() {
                            Ok(new_name) if !new_name.is_empty() => {
                                obj.name = new_name;
                                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
                            }
                            _ => self.enqueue_response(
                                ResponseCode::InvalidObjectPropValue,
                                tx,
                                vec![],
                            ),
                        }
                    }
                    _ => self.enqueue_response(ResponseCode::ObjectPropNotSupported, tx, vec![]),
                }
            }
            OperationCode::GetObject => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                let force_streaming = self.options.force_streaming_download_header;
                match self.objects.get(&handle).cloned() {
                    Some(obj) if !obj.format.is_folder() => match &obj.payload {
                        StoredPayload::Bytes(bytes) => {
                            self.enqueue_data_in(cmd.code, tx, bytes, force_streaming);
                            self.enqueue_response(ResponseCode::Ok, tx, vec![]);
                        }
                        StoredPayload::VirtualZeroes(_) => {
                            self.enqueue_response(ResponseCode::GeneralError, tx, vec![]);
                        }
                    },
                    Some(_) => self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]),
                    None => self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]),
                }
            }
            OperationCode::GetPartialObject => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                let offset = cmd.params.get(1).copied().unwrap_or(0) as u64;
                let max_bytes = cmd.params.get(2).copied().unwrap_or(0);
                match self.objects.get(&handle).cloned() {
                    Some(obj) => {
                        let slice = obj.payload.slice(offset, max_bytes);
                        let actual = slice.len() as u32;
                        self.enqueue_data_in(cmd.code, tx, &slice, false);
                        self.enqueue_response(ResponseCode::Ok, tx, vec![actual]);
                    }
                    None => self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]),
                }
            }
            OperationCode::GetPartialObject64 => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                let off_lo = cmd.params.get(1).copied().unwrap_or(0) as u64;
                let off_hi = cmd.params.get(2).copied().unwrap_or(0) as u64;
                let offset = off_lo | (off_hi << 32);
                let max_bytes = cmd.params.get(3).copied().unwrap_or(0);
                match self.objects.get(&handle).cloned() {
                    Some(obj) => {
                        let slice = obj.payload.slice(offset, max_bytes);
                        let actual = slice.len() as u32;
                        self.enqueue_data_in(cmd.code, tx, &slice, false);
                        self.enqueue_response(ResponseCode::Ok, tx, vec![actual]);
                    }
                    None => self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]),
                }
            }
            OperationCode::SendObjectInfo => {
                let storage_id = cmd.params.first().copied().unwrap_or(0);
                let parent_param = cmd.params.get(1).copied().unwrap_or(PARENT_ROOT_FOR_SEND);
                if !self.storages.contains_key(&storage_id) {
                    self.enqueue_response(ResponseCode::InvalidStorageId, tx, vec![]);
                    return;
                }
                let parent_handle = if parent_param == PARENT_ROOT_FOR_SEND
                    || parent_param == PARENT_ROOT_FOR_LIST
                {
                    0
                } else if self
                    .objects
                    .get(&parent_param)
                    .is_some_and(|o| o.format.is_folder() && o.storage_id == storage_id)
                {
                    parent_param
                } else {
                    self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]);
                    return;
                };

                let payload = data_out.unwrap_or_default();
                let Ok(info) = ObjectInfo::decode(&payload) else {
                    self.enqueue_response(ResponseCode::GeneralError, tx, vec![]);
                    return;
                };
                let handle = self.next_handle;
                self.next_handle += 1;

                if info.format.is_folder() {
                    self.objects.insert(
                        handle,
                        MockObject {
                            handle,
                            storage_id,
                            parent_handle,
                            format: ObjectFormat::Association,
                            name: info.filename,
                            payload: StoredPayload::Bytes(Vec::new()),
                            date_created: info.date_created,
                            date_modified: info.date_modified,
                        },
                    );
                    self.pending_upload = None;
                } else {
                    self.pending_upload = Some(PendingUpload {
                        storage_id,
                        parent_handle,
                        info,
                        handle,
                    });
                }

                self.enqueue_response(
                    ResponseCode::Ok,
                    tx,
                    vec![storage_id, parent_param, handle],
                );
            }
            OperationCode::SendObject => {
                let Some(pending) = self.pending_upload.take() else {
                    self.enqueue_response(ResponseCode::GeneralError, tx, vec![]);
                    return;
                };
                let payload = data_out.unwrap_or_default();
                let handle = pending.handle;
                self.objects.insert(
                    handle,
                    MockObject {
                        handle,
                        storage_id: pending.storage_id,
                        parent_handle: pending.parent_handle,
                        format: pending.info.format,
                        name: pending.info.filename,
                        payload: StoredPayload::Bytes(payload),
                        date_created: pending.info.date_created,
                        date_modified: pending.info.date_modified,
                    },
                );
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            OperationCode::DeleteObject => {
                let handle = cmd.params.first().copied().unwrap_or(0);
                if !self.objects.contains_key(&handle) {
                    self.enqueue_response(ResponseCode::InvalidObjectHandle, tx, vec![]);
                    return;
                }
                let mut to_remove = vec![handle];
                let mut idx = 0;
                while idx < to_remove.len() {
                    let parent = to_remove[idx];
                    idx += 1;
                    for obj in self.objects.values() {
                        if obj.parent_handle == parent && !to_remove.contains(&obj.handle) {
                            to_remove.push(obj.handle);
                        }
                    }
                }
                for h in to_remove {
                    self.objects.remove(&h);
                }
                self.enqueue_response(ResponseCode::Ok, tx, vec![]);
            }
            _ => {
                self.enqueue_response(ResponseCode::OperationNotSupported, tx, vec![]);
            }
        }
    }
}

/// Wire-level in-memory MTP device simulator implementing [`MtpTransport`].
#[derive(Debug)]
pub struct MockTransport {
    state: Mutex<MockState>,
}

impl MockTransport {
    /// Create an empty mock transport with default options and one default storage (`0x0001_0001`).
    pub fn new(options: MockOptions) -> Self {
        let mut state = MockState::new(options);
        state.storages.insert(
            0x0001_0001,
            StorageInfo {
                storage_id: 0x0001_0001,
                storage_type: 3,
                filesystem_type: 2,
                access_capability: 0,
                max_capacity: 128 * 1024 * 1024 * 1024,
                free_space_bytes: 64 * 1024 * 1024 * 1024,
                free_space_objects: u32::MAX,
                description: "Internal shared storage".into(),
                volume_label: "Internal".into(),
            },
        );
        Self {
            state: Mutex::new(state),
        }
    }

    /// Create a pre-populated Android-like mock device with Internal Storage, SD Card,
    /// sample directories (`DCIM/Camera`, `Download`, `Music`), and sample files.
    pub fn sample_android(options: MockOptions) -> Self {
        let mut state = MockState::new(options);
        state.storages.insert(
            0x0001_0001,
            StorageInfo {
                storage_id: 0x0001_0001,
                storage_type: 3,
                filesystem_type: 2,
                access_capability: 0,
                max_capacity: 256 * 1024 * 1024 * 1024,
                free_space_bytes: 118 * 1024 * 1024 * 1024,
                free_space_objects: u32::MAX,
                description: "Internal shared storage".into(),
                volume_label: "Internal".into(),
            },
        );
        state.storages.insert(
            0x0002_0001,
            StorageInfo {
                storage_id: 0x0002_0001,
                storage_type: 4,
                filesystem_type: 2,
                access_capability: 0,
                max_capacity: 64 * 1024 * 1024 * 1024,
                free_space_bytes: 42 * 1024 * 1024 * 1024,
                free_space_objects: u32::MAX,
                description: "SD card".into(),
                volume_label: "SDCARD".into(),
            },
        );

        let transport = Self {
            state: Mutex::new(state),
        };
        let dcim = transport.add_folder(0x0001_0001, 0, "DCIM");
        let camera = transport.add_folder(0x0001_0001, dcim, "Camera");
        let download = transport.add_folder(0x0001_0001, 0, "Download");
        let _music = transport.add_folder(0x0001_0001, 0, "Music");

        transport.add_file(0x0001_0001, camera, "IMG_0001.jpg", b"fake-jpeg-bytes".to_vec());
        transport.add_file(
            0x0001_0001,
            download,
            "notes.txt",
            b"hello from rustyMTP mock device\n".to_vec(),
        );
        transport.add_file(
            0x0002_0001,
            0,
            "backup.bin",
            vec![0xAB; 2048],
        );
        transport
    }

    /// Insert a folder directly into the mock filesystem and return its handle.
    pub fn add_folder(&self, storage_id: u32, parent_handle: u32, name: &str) -> u32 {
        let mut state = self.state.lock().expect("mock lock");
        let handle = state.next_handle;
        state.next_handle += 1;
        state.objects.insert(
            handle,
            MockObject {
                handle,
                storage_id,
                parent_handle,
                format: ObjectFormat::Association,
                name: name.to_owned(),
                payload: StoredPayload::Bytes(Vec::new()),
                date_created: "20261217T120000".into(),
                date_modified: "20261217T120000".into(),
            },
        );
        handle
    }

    /// Insert a file with concrete bytes into the mock filesystem and return its handle.
    pub fn add_file(&self, storage_id: u32, parent_handle: u32, name: &str, data: Vec<u8>) -> u32 {
        let mut state = self.state.lock().expect("mock lock");
        let handle = state.next_handle;
        state.next_handle += 1;
        state.objects.insert(
            handle,
            MockObject {
                handle,
                storage_id,
                parent_handle,
                format: ObjectFormat::from_filename(name),
                name: name.to_owned(),
                payload: StoredPayload::Bytes(data),
                date_created: "20261217T120000".into(),
                date_modified: "20261217T120000".into(),
            },
        );
        handle
    }

    /// Insert a virtual sparse file of `virtual_size` bytes (e.g. >4 GiB) without allocating RAM.
    pub fn add_virtual_large_file(
        &self,
        storage_id: u32,
        parent_handle: u32,
        name: &str,
        virtual_size: u64,
    ) -> u32 {
        let mut state = self.state.lock().expect("mock lock");
        let handle = state.next_handle;
        state.next_handle += 1;
        state.objects.insert(
            handle,
            MockObject {
                handle,
                storage_id,
                parent_handle,
                format: ObjectFormat::from_filename(name),
                name: name.to_owned(),
                payload: StoredPayload::VirtualZeroes(virtual_size),
                date_created: "20261217T120000".into(),
                date_modified: "20261217T120000".into(),
            },
        );
        handle
    }

    /// Return the number of Zero-Length Packets received on `bulk_out`.
    pub fn out_zlp_count(&self) -> usize {
        self.state.lock().expect("mock lock").out_zlp_count
    }

    /// Return the number of Zero-Length Packets emitted on `bulk_in`.
    pub fn in_zlp_count(&self) -> usize {
        self.state.lock().expect("mock lock").in_zlp_count
    }

    /// Read the stored raw bytes of an object by handle (for test assertions).
    pub fn get_stored_bytes(&self, handle: u32) -> Option<Vec<u8>> {
        let state = self.state.lock().expect("mock lock");
        state.objects.get(&handle).and_then(|o| match &o.payload {
            StoredPayload::Bytes(b) => Some(b.clone()),
            StoredPayload::VirtualZeroes(_) => None,
        })
    }
}

impl MtpTransport for MockTransport {
    fn max_packet_size(&self) -> usize {
        self.state.lock().expect("mock lock").options.max_packet_size
    }

    async fn bulk_out<'a>(&'a mut self, data: &'a [u8]) -> Result<usize> {
        let mut state = self.state.lock().expect("mock lock");
        state.handle_bulk_out(data)
    }

    async fn bulk_in<'a>(&'a mut self, max_len: usize) -> Result<Vec<u8>> {
        let mut state = self.state.lock().expect("mock lock");
        let Some(mut front) = state.in_queue.pop_front() else {
            return Err(MtpError::Transport(
                "mock bulk_in called with empty response queue".into(),
            ));
        };
        if front.len() > max_len {
            let rest = front.split_off(max_len);
            state.in_queue.push_front(rest);
        }
        Ok(front)
    }

    async fn interrupt_in<'a>(&'a mut self, _max_len: usize) -> Result<Vec<u8>> {
        Ok(Vec::new())
    }
}
