use std::collections::HashMap;

use crate::error::{MtpError, Result};
use crate::protocol::codec::{WireReader, WireWriter};
use crate::protocol::codes::{
    DataType, OBJECT_SIZE_64BIT_SENTINEL, ObjectFormat, ObjectPropCode, OperationCode,
    PARENT_ROOT_FOR_SEND,
};

/// PTP/MTP `DeviceInfo` dataset returned by `GetDeviceInfo` (`0x1001`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// PTP standard version (typically `100` for v1.0).
    pub standard_version: u16,
    /// MTP vendor extension ID (`6` for Microsoft/MTP).
    pub vendor_extension_id: u32,
    /// MTP vendor extension version.
    pub vendor_extension_version: u16,
    /// Vendor extension descriptor string.
    pub vendor_extension_desc: String,
    /// Functional mode.
    pub functional_mode: u16,
    /// Raw supported operation codes.
    pub operations_supported: Vec<u16>,
    /// Raw supported event codes.
    pub events_supported: Vec<u16>,
    /// Raw supported device property codes.
    pub device_properties_supported: Vec<u16>,
    /// Raw capture format codes.
    pub capture_formats: Vec<u16>,
    /// Raw playback/image format codes.
    pub image_formats: Vec<u16>,
    /// Device manufacturer name.
    pub manufacturer: String,
    /// Device model name.
    pub model: String,
    /// Firmware/device version string.
    pub device_version: String,
    /// Device serial number.
    pub serial_number: String,
}

impl DeviceInfo {
    /// Decode a `DeviceInfo` dataset from wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = WireReader::new(bytes);
        Ok(Self {
            standard_version: reader.read_u16()?,
            vendor_extension_id: reader.read_u32()?,
            vendor_extension_version: reader.read_u16()?,
            vendor_extension_desc: reader.read_mtp_string()?,
            functional_mode: reader.read_u16()?,
            operations_supported: reader.read_u16_array()?,
            events_supported: reader.read_u16_array()?,
            device_properties_supported: reader.read_u16_array()?,
            capture_formats: reader.read_u16_array()?,
            image_formats: reader.read_u16_array()?,
            manufacturer: reader.read_mtp_string()?,
            model: reader.read_mtp_string()?,
            device_version: reader.read_mtp_string()?,
            serial_number: reader.read_mtp_string()?,
        })
    }

    /// Encode this `DeviceInfo` dataset into wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut writer = WireWriter::new();
        writer.write_u16(self.standard_version);
        writer.write_u32(self.vendor_extension_id);
        writer.write_u16(self.vendor_extension_version);
        writer.write_mtp_string(&self.vendor_extension_desc)?;
        writer.write_u16(self.functional_mode);
        writer.write_u16_array(&self.operations_supported);
        writer.write_u16_array(&self.events_supported);
        writer.write_u16_array(&self.device_properties_supported);
        writer.write_u16_array(&self.capture_formats);
        writer.write_u16_array(&self.image_formats);
        writer.write_mtp_string(&self.manufacturer)?;
        writer.write_mtp_string(&self.model)?;
        writer.write_mtp_string(&self.device_version)?;
        writer.write_mtp_string(&self.serial_number)?;
        Ok(writer.into_bytes())
    }

    /// Returns `true` if the device advertises support for `op`.
    pub fn supports_operation(&self, op: OperationCode) -> bool {
        self.operations_supported.contains(&op.as_u16())
    }
}

/// PTP/MTP `StorageInfo` dataset returned by `GetStorageInfo` (`0x1005`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageInfo {
    /// Storage identifier (supplied by `GetStorageIds`, not encoded inside the dataset).
    pub storage_id: u32,
    /// Storage type (e.g. fixed RAM vs removable RAM).
    pub storage_type: u16,
    /// Filesystem type code.
    pub filesystem_type: u16,
    /// Access capability flags.
    pub access_capability: u16,
    /// Total capacity in bytes.
    pub max_capacity: u64,
    /// Remaining free space in bytes.
    pub free_space_bytes: u64,
    /// Remaining object slots (`0xFFFF_FFFF` if unknown/unlimited).
    pub free_space_objects: u32,
    /// Human-readable storage description (e.g. `"Internal shared storage"`).
    pub description: String,
    /// Volume identifier string.
    pub volume_label: String,
}

impl StorageInfo {
    /// Decode a `StorageInfo` dataset for `storage_id`.
    pub fn decode(storage_id: u32, bytes: &[u8]) -> Result<Self> {
        let mut reader = WireReader::new(bytes);
        Ok(Self {
            storage_id,
            storage_type: reader.read_u16()?,
            filesystem_type: reader.read_u16()?,
            access_capability: reader.read_u16()?,
            max_capacity: reader.read_u64()?,
            free_space_bytes: reader.read_u64()?,
            free_space_objects: reader.read_u32()?,
            description: reader.read_mtp_string()?,
            volume_label: reader.read_mtp_string()?,
        })
    }

    /// Encode this `StorageInfo` dataset into wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut writer = WireWriter::new();
        writer.write_u16(self.storage_type);
        writer.write_u16(self.filesystem_type);
        writer.write_u16(self.access_capability);
        writer.write_u64(self.max_capacity);
        writer.write_u64(self.free_space_bytes);
        writer.write_u32(self.free_space_objects);
        writer.write_mtp_string(&self.description)?;
        writer.write_mtp_string(&self.volume_label)?;
        Ok(writer.into_bytes())
    }
}

/// PTP/MTP `ObjectInfo` dataset used by `GetObjectInfo` (`0x1008`) and `SendObjectInfo` (`0x100C`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    /// Storage ID containing the object.
    pub storage_id: u32,
    /// Format of the object (`Association` for folders).
    pub format: ObjectFormat,
    /// Protection status (`0` = read/write).
    pub protection_status: u16,
    /// 32-bit object size, or `0xFFFF_FFFF` (`OBJECT_SIZE_64BIT_SENTINEL`) when >= 4 GiB - 1.
    pub compressed_size: u32,
    /// Thumbnail format code.
    pub thumb_format: u16,
    /// Thumbnail compressed size.
    pub thumb_compressed_size: u32,
    /// Thumbnail pixel width.
    pub thumb_pix_width: u32,
    /// Thumbnail pixel height.
    pub thumb_pix_height: u32,
    /// Image pixel width.
    pub image_pix_width: u32,
    /// Image pixel height.
    pub image_pix_height: u32,
    /// Image bit depth.
    pub image_bit_depth: u32,
    /// Handle of parent folder (`0` or `0xFFFF_FFFF` for root depending on operation).
    pub parent_object: u32,
    /// Association type (`1` = generic folder when `format == Association`).
    pub association_type: u16,
    /// Association descriptor.
    pub association_desc: u32,
    /// Sequence number.
    pub sequence_number: u32,
    /// Object filename.
    pub filename: String,
    /// Creation timestamp in PTP ISO-like format (`YYYYMMDDTHHMMSS`).
    pub date_created: String,
    /// Modification timestamp in PTP ISO-like format (`YYYYMMDDTHHMMSS`).
    pub date_modified: String,
    /// Keywords string.
    pub keywords: String,
}

impl ObjectInfo {
    /// Build an `ObjectInfo` suitable for `SendObjectInfo` when uploading a file.
    ///
    /// Files `>= 4 GiB - 1` automatically set `compressed_size = 0xFFFF_FFFF`.
    pub fn new_file(
        storage_id: u32,
        parent_handle: Option<u32>,
        filename: impl Into<String>,
        size: u64,
    ) -> Self {
        let filename = filename.into();
        let format = ObjectFormat::from_filename(&filename);
        let compressed_size = u32::try_from(size).unwrap_or(OBJECT_SIZE_64BIT_SENTINEL);
        Self {
            storage_id,
            format,
            protection_status: 0,
            compressed_size,
            thumb_format: 0,
            thumb_compressed_size: 0,
            thumb_pix_width: 0,
            thumb_pix_height: 0,
            image_pix_width: 0,
            image_pix_height: 0,
            image_bit_depth: 0,
            parent_object: parent_handle.unwrap_or(PARENT_ROOT_FOR_SEND),
            association_type: 0,
            association_desc: 0,
            sequence_number: 0,
            filename,
            date_created: String::new(),
            date_modified: String::new(),
            keywords: String::new(),
        }
    }

    /// Build an `ObjectInfo` suitable for `SendObjectInfo` when creating a folder.
    pub fn new_folder(
        storage_id: u32,
        parent_handle: Option<u32>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            storage_id,
            format: ObjectFormat::Association,
            protection_status: 0,
            compressed_size: 0,
            thumb_format: 0,
            thumb_compressed_size: 0,
            thumb_pix_width: 0,
            thumb_pix_height: 0,
            image_pix_width: 0,
            image_pix_height: 0,
            image_bit_depth: 0,
            parent_object: parent_handle.unwrap_or(PARENT_ROOT_FOR_SEND),
            association_type: 1,
            association_desc: 0,
            sequence_number: 0,
            filename: name.into(),
            date_created: String::new(),
            date_modified: String::new(),
            keywords: String::new(),
        }
    }

    /// Attach creation and modification timestamps in PTP format (`YYYYMMDDTHHMMSS`).
    pub fn with_dates(
        mut self,
        created: impl Into<String>,
        modified: impl Into<String>,
    ) -> Self {
        self.date_created = created.into();
        self.date_modified = modified.into();
        self
    }

    /// Decode an `ObjectInfo` dataset from wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = WireReader::new(bytes);
        Ok(Self {
            storage_id: reader.read_u32()?,
            format: ObjectFormat::from_u16(reader.read_u16()?),
            protection_status: reader.read_u16()?,
            compressed_size: reader.read_u32()?,
            thumb_format: reader.read_u16()?,
            thumb_compressed_size: reader.read_u32()?,
            thumb_pix_width: reader.read_u32()?,
            thumb_pix_height: reader.read_u32()?,
            image_pix_width: reader.read_u32()?,
            image_pix_height: reader.read_u32()?,
            image_bit_depth: reader.read_u32()?,
            parent_object: reader.read_u32()?,
            association_type: reader.read_u16()?,
            association_desc: reader.read_u32()?,
            sequence_number: reader.read_u32()?,
            filename: reader.read_mtp_string()?,
            date_created: reader.read_mtp_string()?,
            date_modified: reader.read_mtp_string()?,
            keywords: reader.read_mtp_string()?,
        })
    }

    /// Encode this `ObjectInfo` dataset into wire bytes.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut writer = WireWriter::with_capacity(64 + self.filename.len() * 2);
        writer.write_u32(self.storage_id);
        writer.write_u16(self.format.as_u16());
        writer.write_u16(self.protection_status);
        writer.write_u32(self.compressed_size);
        writer.write_u16(self.thumb_format);
        writer.write_u32(self.thumb_compressed_size);
        writer.write_u32(self.thumb_pix_width);
        writer.write_u32(self.thumb_pix_height);
        writer.write_u32(self.image_pix_width);
        writer.write_u32(self.image_pix_height);
        writer.write_u32(self.image_bit_depth);
        writer.write_u32(self.parent_object);
        writer.write_u16(self.association_type);
        writer.write_u32(self.association_desc);
        writer.write_u32(self.sequence_number);
        writer.write_mtp_string(&self.filename)?;
        writer.write_mtp_string(&self.date_created)?;
        writer.write_mtp_string(&self.date_modified)?;
        writer.write_mtp_string(&self.keywords)?;
        Ok(writer.into_bytes())
    }
}

/// Typed property value carried in `GetObjectPropValue` / `GetObjectPropList`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropValue {
    Int8(i8),
    Uint8(u8),
    Int16(i16),
    Uint16(u16),
    Int32(i32),
    Uint32(u32),
    Int64(i64),
    Uint64(u64),
    Int128(i128),
    Uint128(u128),
    String(String),
}

impl PropValue {
    /// Return the MTP [`DataType`] corresponding to this value.
    pub const fn data_type(&self) -> DataType {
        match self {
            Self::Int8(_) => DataType::Int8,
            Self::Uint8(_) => DataType::Uint8,
            Self::Int16(_) => DataType::Int16,
            Self::Uint16(_) => DataType::Uint16,
            Self::Int32(_) => DataType::Int32,
            Self::Uint32(_) => DataType::Uint32,
            Self::Int64(_) => DataType::Int64,
            Self::Uint64(_) => DataType::Uint64,
            Self::Int128(_) => DataType::Int128,
            Self::Uint128(_) => DataType::Uint128,
            Self::String(_) => DataType::String,
        }
    }

    /// Decode a property value of `data_type` from `reader`.
    pub fn decode(data_type: DataType, reader: &mut WireReader<'_>) -> Result<Self> {
        Ok(match data_type {
            DataType::Int8 => Self::Int8(reader.read_i8()?),
            DataType::Uint8 => Self::Uint8(reader.read_u8()?),
            DataType::Int16 => Self::Int16(reader.read_i16()?),
            DataType::Uint16 => Self::Uint16(reader.read_u16()?),
            DataType::Int32 => Self::Int32(reader.read_i32()?),
            DataType::Uint32 => Self::Uint32(reader.read_u32()?),
            DataType::Int64 => Self::Int64(reader.read_i64()?),
            DataType::Uint64 => Self::Uint64(reader.read_u64()?),
            DataType::Int128 => Self::Int128(reader.read_i128()?),
            DataType::Uint128 => Self::Uint128(reader.read_u128()?),
            DataType::String => Self::String(reader.read_mtp_string()?),
            DataType::Unknown(code) => {
                return Err(MtpError::Unsupported(format!(
                    "unsupported MTP property data type 0x{code:04X}"
                )));
            }
        })
    }

    /// Encode this property value into `writer`.
    pub fn encode(&self, writer: &mut WireWriter) -> Result<()> {
        match self {
            Self::Int8(v) => writer.write_i8(*v),
            Self::Uint8(v) => writer.write_u8(*v),
            Self::Int16(v) => writer.write_i16(*v),
            Self::Uint16(v) => writer.write_u16(*v),
            Self::Int32(v) => writer.write_i32(*v),
            Self::Uint32(v) => writer.write_u32(*v),
            Self::Int64(v) => writer.write_i64(*v),
            Self::Uint64(v) => writer.write_u64(*v),
            Self::Int128(v) => writer.write_i128(*v),
            Self::Uint128(v) => writer.write_u128(*v),
            Self::String(s) => writer.write_mtp_string(s)?,
        }
        Ok(())
    }

    /// Extract as `u64` if this value is an unsigned integer variant.
    pub const fn as_u64(&self) -> Option<u64> {
        match *self {
            Self::Uint8(v) => Some(v as u64),
            Self::Uint16(v) => Some(v as u64),
            Self::Uint32(v) => Some(v as u64),
            Self::Uint64(v) => Some(v),
            _ => None,
        }
    }

    /// Extract as `&str` if this value is [`PropValue::String`].
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// One `(handle, property, value)` element inside an `ObjectPropList` dataset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropListEntry {
    /// Handle of the object this property describes.
    pub handle: u32,
    /// Property code.
    pub prop_code: ObjectPropCode,
    /// Decoded property value.
    pub value: PropValue,
}

/// Decode an `ObjectPropList` dataset returned by `GetObjectPropList` (`0x9805`).
pub fn decode_object_prop_list(bytes: &[u8]) -> Result<Vec<PropListEntry>> {
    let mut reader = WireReader::new(bytes);
    let count = reader.read_u32()? as usize;
    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let handle = reader.read_u32()?;
        let prop_code = ObjectPropCode::from_u16(reader.read_u16()?);
        let data_type = DataType::from_u16(reader.read_u16()?);
        let value = PropValue::decode(data_type, &mut reader)?;
        out.push(PropListEntry {
            handle,
            prop_code,
            value,
        });
    }
    Ok(out)
}

/// Encode a slice of [`PropListEntry`] items into an `ObjectPropList` dataset.
pub fn encode_object_prop_list(entries: &[PropListEntry]) -> Result<Vec<u8>> {
    let mut writer = WireWriter::with_capacity(4 + entries.len() * 16);
    writer.write_u32(entries.len() as u32);
    for entry in entries {
        writer.write_u32(entry.handle);
        writer.write_u16(entry.prop_code.as_u16());
        writer.write_u16(entry.value.data_type().as_u16());
        entry.value.encode(&mut writer)?;
    }
    Ok(writer.into_bytes())
}

/// High-level file or folder entry produced by directory listings and metadata lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectEntry {
    /// Device-assigned object handle.
    pub handle: u32,
    /// Storage ID containing the object.
    pub storage_id: u32,
    /// Parent folder handle (`0` when at root).
    pub parent_handle: u32,
    /// File or folder name.
    pub name: String,
    /// MTP object format.
    pub format: ObjectFormat,
    /// `true` when this object is a directory (`ObjectFormat::Association`).
    pub is_folder: bool,
    /// Full 64-bit size in bytes.
    pub size: u64,
    /// Creation timestamp if reported by the device.
    pub date_created: Option<String>,
    /// Modification timestamp if reported by the device.
    pub date_modified: Option<String>,
}

impl ObjectEntry {
    /// Construct an [`ObjectEntry`] from a decoded [`ObjectInfo`] and optional 64-bit size override.
    pub fn from_object_info(handle: u32, info: ObjectInfo, size_override: Option<u64>) -> Self {
        let is_folder = info.format.is_folder();
        let size = size_override.unwrap_or(info.compressed_size as u64);
        let date_created = if info.date_created.is_empty() {
            None
        } else {
            Some(info.date_created)
        };
        let date_modified = if info.date_modified.is_empty() {
            None
        } else {
            Some(info.date_modified)
        };
        Self {
            handle,
            storage_id: info.storage_id,
            parent_handle: info.parent_object,
            name: info.filename,
            format: info.format,
            is_folder,
            size,
            date_created,
            date_modified,
        }
    }

    /// Group flat [`PropListEntry`] tuples into [`ObjectEntry`] items.
    pub(crate) fn group_prop_list(
        default_storage_id: u32,
        default_parent_handle: u32,
        entries: Vec<PropListEntry>,
    ) -> Vec<Self> {
        let mut order: Vec<u32> = Vec::new();
        let mut by_handle: HashMap<u32, ObjectEntry> = HashMap::new();

        for item in entries {
            let entry = by_handle.entry(item.handle).or_insert_with(|| {
                order.push(item.handle);
                Self {
                    handle: item.handle,
                    storage_id: default_storage_id,
                    parent_handle: default_parent_handle,
                    name: String::new(),
                    format: ObjectFormat::Undefined,
                    is_folder: false,
                    size: 0,
                    date_created: None,
                    date_modified: None,
                }
            });

            match item.prop_code {
                ObjectPropCode::StorageId => {
                    if let Some(v) = item.value.as_u64() {
                        entry.storage_id = v as u32;
                    }
                }
                ObjectPropCode::ObjectFormat => {
                    if let Some(v) = item.value.as_u64() {
                        let format = ObjectFormat::from_u16(v as u16);
                        entry.format = format;
                        entry.is_folder = format.is_folder();
                    }
                }
                ObjectPropCode::ObjectSize => {
                    if let Some(v) = item.value.as_u64() {
                        entry.size = v;
                    }
                }
                ObjectPropCode::ObjectFileName => {
                    if let Some(s) = item.value.as_str() {
                        entry.name = s.to_owned();
                    }
                }
                ObjectPropCode::Name => {
                    if entry.name.is_empty()
                        && let Some(s) = item.value.as_str()
                    {
                        entry.name = s.to_owned();
                    }
                }
                ObjectPropCode::DateCreated => {
                    if let Some(s) = item.value.as_str()
                        && !s.is_empty()
                    {
                        entry.date_created = Some(s.to_owned());
                    }
                }
                ObjectPropCode::DateModified => {
                    if let Some(s) = item.value.as_str()
                        && !s.is_empty()
                    {
                        entry.date_modified = Some(s.to_owned());
                    }
                }
                ObjectPropCode::ParentObject => {
                    if let Some(v) = item.value.as_u64() {
                        entry.parent_handle = v as u32;
                    }
                }
                _ => {}
            }
        }

        order
            .into_iter()
            .filter_map(|h| by_handle.remove(&h))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_info_round_trip() {
        let info = DeviceInfo {
            standard_version: 100,
            vendor_extension_id: 6,
            vendor_extension_version: 100,
            vendor_extension_desc: "microsoft.com: 1.0;".into(),
            functional_mode: 0,
            operations_supported: vec![0x1001, 0x1002, 0x9805],
            events_supported: vec![0x4002],
            device_properties_supported: vec![0x5001],
            capture_formats: vec![],
            image_formats: vec![0x3001, 0x3801],
            manufacturer: "Google".into(),
            model: "Pixel 9".into(),
            device_version: "15".into(),
            serial_number: "ABC123456".into(),
        };
        let encoded = info.encode().unwrap();
        let decoded = DeviceInfo::decode(&encoded).unwrap();
        assert_eq!(decoded, info);
        assert!(decoded.supports_operation(OperationCode::GetObjectPropList));
        assert!(!decoded.supports_operation(OperationCode::SendObjectPropList));
    }

    #[test]
    fn storage_info_round_trip() {
        let storage = StorageInfo {
            storage_id: 0x0001_0001,
            storage_type: 3,
            filesystem_type: 2,
            access_capability: 0,
            max_capacity: 128 * 1024 * 1024 * 1024,
            free_space_bytes: 64 * 1024 * 1024 * 1024,
            free_space_objects: u32::MAX,
            description: "Internal shared storage".into(),
            volume_label: "Internal".into(),
        };
        let encoded = storage.encode().unwrap();
        let decoded = StorageInfo::decode(0x0001_0001, &encoded).unwrap();
        assert_eq!(decoded, storage);
    }

    #[test]
    fn object_info_large_file_sentinel_round_trip() {
        let large_size: u64 = 6 * 1024 * 1024 * 1024 + 123;
        let info = ObjectInfo::new_file(0x0001_0001, Some(7), "backup.mp4", large_size);
        assert_eq!(info.compressed_size, OBJECT_SIZE_64BIT_SENTINEL);
        assert_eq!(info.format, ObjectFormat::Mp4);

        let encoded = info.encode().unwrap();
        let decoded = ObjectInfo::decode(&encoded).unwrap();
        assert_eq!(decoded, info);

        let entry = ObjectEntry::from_object_info(99, decoded, Some(large_size));
        assert_eq!(entry.size, large_size);
        assert!(!entry.is_folder);
    }

    #[test]
    fn prop_list_encode_decode_and_group() {
        let six_gib: u64 = 6 * 1024 * 1024 * 1024;
        let props = vec![
            PropListEntry {
                handle: 10,
                prop_code: ObjectPropCode::StorageId,
                value: PropValue::Uint32(0x0001_0001),
            },
            PropListEntry {
                handle: 10,
                prop_code: ObjectPropCode::ParentObject,
                value: PropValue::Uint32(0),
            },
            PropListEntry {
                handle: 10,
                prop_code: ObjectPropCode::ObjectFormat,
                value: PropValue::Uint16(ObjectFormat::Association.as_u16()),
            },
            PropListEntry {
                handle: 10,
                prop_code: ObjectPropCode::ObjectFileName,
                value: PropValue::String("Movies".into()),
            },
            PropListEntry {
                handle: 10,
                prop_code: ObjectPropCode::ObjectSize,
                value: PropValue::Uint64(0),
            },
            PropListEntry {
                handle: 11,
                prop_code: ObjectPropCode::StorageId,
                value: PropValue::Uint32(0x0001_0001),
            },
            PropListEntry {
                handle: 11,
                prop_code: ObjectPropCode::ParentObject,
                value: PropValue::Uint32(10),
            },
            PropListEntry {
                handle: 11,
                prop_code: ObjectPropCode::ObjectFormat,
                value: PropValue::Uint16(ObjectFormat::Mp4.as_u16()),
            },
            PropListEntry {
                handle: 11,
                prop_code: ObjectPropCode::ObjectFileName,
                value: PropValue::String("4k_clip.mp4".into()),
            },
            PropListEntry {
                handle: 11,
                prop_code: ObjectPropCode::ObjectSize,
                value: PropValue::Uint64(six_gib),
            },
        ];
        let encoded = encode_object_prop_list(&props).unwrap();
        let decoded = decode_object_prop_list(&encoded).unwrap();
        assert_eq!(decoded, props);

        let grouped = ObjectEntry::group_prop_list(0x0001_0001, 0, decoded);
        assert_eq!(grouped.len(), 2);
        assert!(grouped[0].is_folder);
        assert_eq!(grouped[0].name, "Movies");
        assert!(!grouped[1].is_folder);
        assert_eq!(grouped[1].size, six_gib);
    }
}
