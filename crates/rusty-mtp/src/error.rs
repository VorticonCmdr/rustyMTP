use std::fmt;

use crate::protocol::codes::{OperationCode, ResponseCode};

/// Error type returned by `rusty-mtp` protocol, transport, and session operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MtpError {
    /// Low-level USB or transport I/O failure.
    Transport(String),
    /// USB interface could not be claimed exclusively (e.g. macOS `ptpcamerad` or Image Capture).
    InterfaceBusy {
        /// Diagnostic details about why the interface is busy.
        detail: String,
    },
    /// OS or browser denied USB device permission.
    PermissionDenied(String),
    /// Device disconnected during or before an operation.
    Disconnected,
    /// USB bulk or interrupt transfer timed out.
    Timeout(String),
    /// Operation was cancelled via [`crate::CancelToken`].
    Cancelled,
    /// Malformed or unexpected PTP/MTP wire framing or dataset.
    Protocol(String),
    /// Device returned a non-OK MTP response code.
    Response {
        /// Response code returned by the device.
        code: ResponseCode,
        /// Operation code that triggered this response.
        operation: OperationCode,
        /// Any trailing response parameters.
        params: Vec<u32>,
    },
    /// Operation requires an open MTP session.
    SessionNotOpen,
    /// Requested operation or dataset variant is not supported by the device or crate.
    Unsupported(String),
    /// Caller supplied an invalid argument (e.g. oversized MTP string or bad parameter).
    InvalidArgument(String),
}

impl fmt::Display for MtpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(msg) => write!(f, "transport error: {msg}"),
            Self::InterfaceBusy { detail } => {
                write!(
                    f,
                    "USB interface is busy ({detail}); close Image Capture/Photos or stop ptpcamerad"
                )
            }
            Self::PermissionDenied(msg) => write!(f, "USB permission denied: {msg}"),
            Self::Disconnected => write!(f, "MTP device disconnected"),
            Self::Timeout(msg) => write!(f, "USB transfer timed out: {msg}"),
            Self::Cancelled => write!(f, "operation cancelled"),
            Self::Protocol(msg) => write!(f, "MTP protocol error: {msg}"),
            Self::Response {
                code,
                operation,
                params,
            } => {
                if params.is_empty() {
                    write!(f, "MTP response error {code} for {operation}")
                } else {
                    write!(
                        f,
                        "MTP response error {code} for {operation} (params: {params:?})"
                    )
                }
            }
            Self::SessionNotOpen => write!(f, "MTP session is not open"),
            Self::Unsupported(msg) => write!(f, "unsupported MTP operation: {msg}"),
            Self::InvalidArgument(msg) => write!(f, "invalid argument: {msg}"),
        }
    }
}

impl std::error::Error for MtpError {}

/// Convenience result alias for `rusty-mtp`.
pub type Result<T> = std::result::Result<T, MtpError>;
