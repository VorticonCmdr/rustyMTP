use std::fmt;

/// Sentinel placed in `ObjectInfo::compressed_size` when a file is `>= 4 GiB - 1`.
pub const OBJECT_SIZE_64BIT_SENTINEL: u32 = 0xFFFF_FFFF;

/// Sentinel placed in a Data container header when total payload length exceeds 32 bits
/// or is streamed with unknown upfront length.
pub const CONTAINER_LEN_STREAMING: u32 = 0xFFFF_FFFF;

/// `GetObjectHandles` parent parameter meaning direct children of the storage root.
pub const PARENT_ROOT_FOR_LIST: u32 = 0xFFFF_FFFF;

/// `GetObjectHandles` parent parameter meaning all objects across the entire storage.
pub const PARENT_ALL_OBJECTS: u32 = 0x0000_0000;

/// `SendObjectInfo` parent parameter meaning the storage root directory.
pub const PARENT_ROOT_FOR_SEND: u32 = 0x0000_0000;

/// `GetObjectHandles` storage parameter meaning all storages on the device.
pub const ALL_STORAGES: u32 = 0xFFFF_FFFF;

/// `GetObjectHandles` format parameter meaning all object formats.
pub const ALL_FORMATS: u32 = 0x0000_0000;

macro_rules! u16_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($variant:ident = $val:expr),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant,)*
            /// Unrecognized raw wire value preserved verbatim.
            Unknown(u16),
        }

        impl $name {
            /// Convert a raw little-endian wire `u16` into the enum variant.
            pub const fn from_u16(value: u16) -> Self {
                match value {
                    $($val => Self::$variant,)*
                    other => Self::Unknown(other),
                }
            }

            /// Return the raw wire `u16` value.
            pub const fn as_u16(self) -> u16 {
                match self {
                    $(Self::$variant => $val,)*
                    Self::Unknown(other) => other,
                }
            }
        }
    };
}

u16_enum! {
    /// USB/PTP container packet type.
    pub enum ContainerType {
        Command = 0x0001,
        Data = 0x0002,
        Response = 0x0003,
        Event = 0x0004,
    }
}

u16_enum! {
    /// Standard PTP/MTP operation codes.
    pub enum OperationCode {
        GetDeviceInfo = 0x1001,
        OpenSession = 0x1002,
        CloseSession = 0x1003,
        GetStorageIds = 0x1004,
        GetStorageInfo = 0x1005,
        GetNumObjects = 0x1006,
        GetObjectHandles = 0x1007,
        GetObjectInfo = 0x1008,
        GetObject = 0x1009,
        DeleteObject = 0x100B,
        SendObjectInfo = 0x100C,
        SendObject = 0x100D,
        GetPartialObject = 0x101B,
        GetPartialObject64 = 0x95C1,
        GetObjectPropsSupported = 0x9801,
        GetObjectPropDesc = 0x9802,
        GetObjectPropValue = 0x9803,
        SetObjectPropValue = 0x9804,
        GetObjectPropList = 0x9805,
        SetObjectPropList = 0x9806,
        SendObjectPropList = 0x9808,
    }
}

impl fmt::Display for OperationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(code) => write!(f, "Operation(0x{code:04X})"),
            _ => write!(f, "{self:?}(0x{:04X})", self.as_u16()),
        }
    }
}

u16_enum! {
    /// Standard PTP/MTP response codes.
    pub enum ResponseCode {
        Ok = 0x2001,
        GeneralError = 0x2002,
        SessionNotOpen = 0x2003,
        InvalidTransactionId = 0x2004,
        OperationNotSupported = 0x2005,
        ParameterNotSupported = 0x2006,
        IncompleteTransfer = 0x2007,
        InvalidStorageId = 0x2008,
        InvalidObjectHandle = 0x2009,
        StoreFull = 0x200C,
        ObjectWriteProtected = 0x200D,
        StoreReadOnly = 0x200E,
        AccessDenied = 0x200F,
        StoreNotAvailable = 0x2014,
        DeviceBusy = 0x2019,
        SessionAlreadyOpen = 0x201E,
        TransactionCancelled = 0x201F,
        InvalidObjectPropCode = 0xA801,
        InvalidObjectPropFormat = 0xA802,
        InvalidObjectPropValue = 0xA803,
        InvalidObjectReference = 0xA804,
        ObjectPropNotSupported = 0xA80A,
    }
}

impl fmt::Display for ResponseCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(code) => write!(f, "Response(0x{code:04X})"),
            _ => write!(f, "{self:?}(0x{:04X})", self.as_u16()),
        }
    }
}

u16_enum! {
    /// Common PTP/MTP object format codes.
    pub enum ObjectFormat {
        Undefined = 0x3000,
        Association = 0x3001,
        Text = 0x3004,
        Html = 0x3005,
        Wav = 0x3008,
        Mp3 = 0x3009,
        Avi = 0x300A,
        Mpeg = 0x300B,
        Jpeg = 0x3801,
        Bmp = 0x3804,
        Gif = 0x3807,
        Png = 0x380B,
        Wma = 0xB901,
        Ogg = 0xB902,
        Aac = 0xB903,
        Flac = 0xB906,
        Mp4 = 0xB982,
        Xml = 0xBA82,
    }
}

impl ObjectFormat {
    /// Returns `true` when this object represents a folder/association.
    pub const fn is_folder(self) -> bool {
        matches!(self, Self::Association)
    }

    /// Infer a reasonable MTP [`ObjectFormat`] from a filename extension.
    pub fn from_filename(name: &str) -> Self {
        let ext = match name.rsplit_once('.') {
            Some((_, ext)) => ext.to_ascii_lowercase(),
            None => return Self::Undefined,
        };
        match ext.as_str() {
            "txt" | "md" | "log" | "csv" => Self::Text,
            "html" | "htm" => Self::Html,
            "wav" => Self::Wav,
            "mp3" => Self::Mp3,
            "avi" => Self::Avi,
            "mpg" | "mpeg" => Self::Mpeg,
            "jpg" | "jpeg" => Self::Jpeg,
            "bmp" => Self::Bmp,
            "gif" => Self::Gif,
            "png" => Self::Png,
            "wma" => Self::Wma,
            "ogg" | "oga" => Self::Ogg,
            "aac" | "m4a" => Self::Aac,
            "flac" => Self::Flac,
            "mp4" | "m4v" | "mov" => Self::Mp4,
            "xml" => Self::Xml,
            _ => Self::Undefined,
        }
    }
}

u16_enum! {
    /// Common MTP object property codes.
    pub enum ObjectPropCode {
        StorageId = 0xDC01,
        ObjectFormat = 0xDC02,
        ProtectionStatus = 0xDC03,
        ObjectSize = 0xDC04,
        ObjectFileName = 0xDC07,
        DateCreated = 0xDC08,
        DateModified = 0xDC09,
        ParentObject = 0xDC0B,
        PersistentUid = 0xDC41,
        Name = 0xDC44,
    }
}

u16_enum! {
    /// MTP property value wire data types.
    pub enum DataType {
        Int8 = 0x0001,
        Uint8 = 0x0002,
        Int16 = 0x0003,
        Uint16 = 0x0004,
        Int32 = 0x0005,
        Uint32 = 0x0006,
        Int64 = 0x0007,
        Uint64 = 0x0008,
        Int128 = 0x0009,
        Uint128 = 0x000A,
        String = 0xFFFF,
    }
}
