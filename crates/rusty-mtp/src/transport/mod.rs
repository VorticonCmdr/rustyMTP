//! Async USB bulk/interrupt transport abstraction for native and WebUSB (`wasm32`) targets.

use std::future::Future;

use crate::error::Result;

#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(feature = "nusb")]
pub mod nusb_transport;

#[cfg(feature = "nusb")]
pub use nusb_transport::{
    MtpDeviceDescriptor, NusbTransport, list_mtp_devices, open_first_device, request_mtp_device,
};

/// Conditional `Send` bound: required on native multi-threaded targets, relaxed on single-threaded `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}

/// Conditional `Send` bound: relaxed on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// Low-level USB transport for PTP/MTP bulk and interrupt endpoints.
pub trait MtpTransport: MaybeSend {
    /// Maximum bulk endpoint packet size in bytes (typically `512` for USB 2.0 or `1024` for USB 3.0).
    fn max_packet_size(&self) -> usize;

    /// Write bytes to the USB bulk-OUT endpoint.
    ///
    /// Passing an empty slice (`&[]`) sends a USB Zero-Length Packet (ZLP).
    fn bulk_out<'a>(
        &'a mut self,
        data: &'a [u8],
    ) -> impl Future<Output = Result<usize>> + MaybeSend + 'a;

    /// Read up to `max_len` bytes from the USB bulk-IN endpoint.
    ///
    /// Returning an empty `Vec` represents a USB Zero-Length Packet (ZLP).
    fn bulk_in<'a>(
        &'a mut self,
        max_len: usize,
    ) -> impl Future<Output = Result<Vec<u8>>> + MaybeSend + 'a;

    /// Read up to `max_len` bytes from the optional USB interrupt-IN endpoint.
    fn interrupt_in<'a>(
        &'a mut self,
        max_len: usize,
    ) -> impl Future<Output = Result<Vec<u8>>> + MaybeSend + 'a;
}
