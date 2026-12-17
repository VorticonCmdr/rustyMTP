//! Pure-Rust, zero-C-dependency, WASM-compatible Media Transfer Protocol (MTP/PTP) core.
//!
//! `rusty-mtp` is designed around an async [`transport::MtpTransport`] trait so the exact same
//! protocol and session logic can run natively (e.g. via `nusb`) and in the browser on
//! `wasm32-unknown-unknown` (via WebUSB).

pub mod cancel;
pub mod error;
pub mod protocol;
pub mod session;
pub mod transport;

pub use cancel::CancelToken;
pub use error::{MtpError, Result};
pub use protocol::{
    DeviceInfo, ObjectEntry, ObjectFormat, ObjectInfo, ObjectPropCode, OperationCode,
    ResponseCode, StorageInfo,
};
pub use session::{MtpSession, TransferProgress};
pub use transport::MtpTransport;
#[cfg(all(feature = "nusb", not(target_arch = "wasm32")))]
pub use transport::{MtpHotplugEvent, MtpHotplugWatcher};
#[cfg(feature = "nusb")]
pub use transport::{
    MtpDeviceDescriptor, NusbTransport, list_mtp_devices, open_first_device, request_mtp_device,
};
