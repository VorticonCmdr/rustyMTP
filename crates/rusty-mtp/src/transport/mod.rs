//! Async USB bulk/interrupt transport abstraction for native and WebUSB (`wasm32`) targets.

use std::future::Future;

use crate::error::Result;

#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(feature = "nusb")]
pub mod nusb_transport;

#[cfg(all(feature = "nusb", not(target_arch = "wasm32")))]
pub use nusb_transport::{MtpHotplugEvent, MtpHotplugWatcher};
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

    /// Preferred bulk-IN read buffer size in bytes.
    fn bulk_in_chunk_size(&self) -> usize {
        64 * 1024
    }

    /// Preferred bulk-OUT write buffer size in bytes.
    fn bulk_out_chunk_size(&self) -> usize {
        64 * 1024
    }

    /// Send an out-of-band USB MTP class-specific `CancelRequest` (`0x64`) + `GetDeviceStatus`
    /// (`0x67`) poll to cleanly abort an in-flight Data phase on `tx_id`.
    fn cancel_transaction<'a>(
        &'a mut self,
        _tx_id: u32,
    ) -> impl Future<Output = Result<()>> + MaybeSend + 'a {
        async { Ok(()) }
    }

    /// Read the next chunk during a fixed-length bulk-IN Data phase, optionally pipelining ahead
    /// within `remaining_bytes` on backends with async USB queues.
    fn bulk_in_pipelined<'a>(
        &'a mut self,
        remaining_bytes: u64,
    ) -> impl Future<Output = Result<Vec<u8>>> + MaybeSend + 'a {
        async move {
            let chunk_size = self.bulk_in_chunk_size().max(self.max_packet_size()).max(1);
            let want = (remaining_bytes.min(chunk_size as u64) as usize).max(1);
            self.bulk_in(want).await
        }
    }

    /// Cancel and drain any pre-queued bulk-IN transfers from [`Self::bulk_in_pipelined`].
    fn bulk_in_pipeline_abort(&mut self) {}

    /// Submit a bulk-OUT buffer into the backend's async write queue (flushing once the pipeline is
    /// full). Callers must follow with [`Self::bulk_out_flush`] or [`Self::bulk_out_abort`].
    fn bulk_out_submit<'a>(
        &'a mut self,
        data: Vec<u8>,
    ) -> impl Future<Output = Result<()>> + MaybeSend + 'a {
        async move {
            self.bulk_out(&data).await?;
            Ok(())
        }
    }

    /// Wait for all queued bulk-OUT buffers from [`Self::bulk_out_submit`] to finish on the bus.
    fn bulk_out_flush<'a>(&'a mut self) -> impl Future<Output = Result<()>> + MaybeSend + 'a {
        async { Ok(()) }
    }

    /// Cancel and drain any pending bulk-OUT transfers on error or cancellation.
    fn bulk_out_abort(&mut self) {}
}
