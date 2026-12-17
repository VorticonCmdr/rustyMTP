//! `nusb` 0.2 USB transport backend supporting both native OS USB and WebUSB (`wasm32`).

use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use std::pin::Pin;
#[cfg(not(target_arch = "wasm32"))]
use std::task::{Context, Poll, Waker};

#[cfg(not(target_arch = "wasm32"))]
use futures_core::Stream;
use nusb::descriptors::TransferType;
use nusb::transfer::{
    Buffer, Bulk, ControlIn, ControlOut, ControlType, Direction, In, Interrupt, Out, Recipient,
    TransferError,
};
use nusb::{Device, DeviceInfo, Endpoint, ErrorKind, Interface, MaybeFuture};

use crate::error::{MtpError, Result};
use crate::transport::MtpTransport;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const NUSB_BULK_CHUNK_SIZE: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const PIPELINE_DEPTH: usize = 4;

async fn resolve_nusb<F: MaybeFuture>(fut: F) -> F::Output {
    #[cfg(not(target_arch = "wasm32"))]
    {
        fut.wait()
    }
    #[cfg(target_arch = "wasm32")]
    {
        fut.await
    }
}

/// Summary metadata for a discovered MTP-capable USB device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtpDeviceDescriptor {
    /// USB Vendor ID.
    pub vendor_id: u16,
    /// USB Product ID.
    pub product_id: u16,
    /// Optional USB manufacturer string.
    pub manufacturer: Option<String>,
    /// Optional USB product string.
    pub product: Option<String>,
    /// Optional USB serial number string.
    pub serial_number: Option<String>,
    /// Selected MTP USB interface number.
    pub interface_number: u8,
    /// Selected alternate setting for the MTP interface.
    pub alt_setting: u8,
}

#[derive(Debug, Clone, Copy)]
struct MtpEndpoints {
    interface_number: u8,
    alt_setting: u8,
    bulk_in_addr: u8,
    bulk_in_mps: usize,
    bulk_out_addr: u8,
    bulk_out_mps: usize,
    interrupt_in: Option<(u8, usize)>,
}

/// Returns `true` if a USB interface class/subclass/protocol or interface string looks like MTP/PTP.
pub fn is_mtp_interface_candidate(
    class: u8,
    subclass: u8,
    protocol: u8,
    interface_string: Option<&str>,
) -> bool {
    if class == 0x06 && subclass == 0x01 && protocol == 0x01 {
        return true;
    }
    if (class == 0xFF || class == 0x06)
        && let Some(name) = interface_string
        && name.to_ascii_lowercase().contains("mtp")
    {
        return true;
    }
    false
}

fn extract_endpoints(
    iface_number: u8,
    alt: &nusb::descriptors::InterfaceDescriptor<'_>,
    require_interrupt_for_vendor: bool,
) -> Option<MtpEndpoints> {
    let mut bulk_in: Option<(u8, usize)> = None;
    let mut bulk_out: Option<(u8, usize)> = None;
    let mut interrupt_in: Option<(u8, usize)> = None;

    for ep in alt.endpoints() {
        match (ep.transfer_type(), ep.direction()) {
            (TransferType::Bulk, Direction::In) if bulk_in.is_none() => {
                bulk_in = Some((ep.address(), ep.max_packet_size().max(64)));
            }
            (TransferType::Bulk, Direction::Out) if bulk_out.is_none() => {
                bulk_out = Some((ep.address(), ep.max_packet_size().max(64)));
            }
            (TransferType::Interrupt, Direction::In) if interrupt_in.is_none() => {
                interrupt_in = Some((ep.address(), ep.max_packet_size().max(16)));
            }
            _ => {}
        }
    }

    let (in_addr, in_mps) = bulk_in?;
    let (out_addr, out_mps) = bulk_out?;
    if require_interrupt_for_vendor
        && !(alt.class() == 0x06 && alt.subclass() == 0x01 && alt.protocol() == 0x01)
        && interrupt_in.is_none()
    {
        return None;
    }

    Some(MtpEndpoints {
        interface_number: iface_number,
        alt_setting: alt.alternate_setting(),
        bulk_in_addr: in_addr,
        bulk_in_mps: in_mps,
        bulk_out_addr: out_addr,
        bulk_out_mps: out_mps,
        interrupt_in,
    })
}

fn scan_config_for_mtp(
    config: &nusb::descriptors::ConfigurationDescriptor<'_>,
    preferred_interface: Option<u8>,
    strict_ptp_class: bool,
) -> Option<MtpEndpoints> {
    for iface in config.interfaces() {
        let iface_num = iface.interface_number();
        if let Some(pref) = preferred_interface
            && iface_num != pref
        {
            continue;
        }
        for alt in iface.alt_settings() {
            if preferred_interface.is_none() {
                let class_ok = if strict_ptp_class {
                    alt.class() == 0x06 && alt.subclass() == 0x01 && alt.protocol() == 0x01
                } else {
                    alt.class() == 0xFF || alt.class() == 0x06
                };
                if !class_ok {
                    continue;
                }
            }
            let require_interrupt = preferred_interface.is_none() && !strict_ptp_class;
            if let Some(eps) = extract_endpoints(iface_num, &alt, require_interrupt) {
                return Some(eps);
            }
        }
    }
    None
}

fn find_mtp_interface_endpoints(
    device: &Device,
    preferred_interface: Option<u8>,
) -> Result<MtpEndpoints> {
    let try_config = |config: &nusb::descriptors::ConfigurationDescriptor<'_>| {
        if let Some(pref) = preferred_interface
            && let Some(eps) = scan_config_for_mtp(config, Some(pref), false)
        {
            return Some(eps);
        }
        scan_config_for_mtp(config, None, true)
            .or_else(|| scan_config_for_mtp(config, None, false))
    };

    if let Ok(config) = device.active_configuration()
        && let Some(eps) = try_config(&config)
    {
        return Ok(eps);
    }

    for config in device.configurations() {
        if let Some(eps) = try_config(&config) {
            return Ok(eps);
        }
    }

    Err(MtpError::Unsupported(
        "device does not expose an MTP/PTP bulk interface".into(),
    ))
}

fn map_nusb_error(err: nusb::Error) -> MtpError {
    match err.kind() {
        ErrorKind::Busy => MtpError::InterfaceBusy {
            detail: err.to_string(),
        },
        ErrorKind::PermissionDenied => MtpError::PermissionDenied(err.to_string()),
        ErrorKind::Disconnected => MtpError::Disconnected,
        _ => MtpError::Transport(err.to_string()),
    }
}

fn map_transfer_error(
    err: TransferError,
    dir: &str,
    ep_addr: u8,
    bytes: usize,
    timeout: Duration,
    cancelled_is_timeout: bool,
) -> MtpError {
    match err {
        TransferError::Disconnected => MtpError::Disconnected,
        TransferError::Cancelled if cancelled_is_timeout => MtpError::Timeout(format!(
            "{dir} on ep 0x{ep_addr:02X} ({bytes} B) timed out after {}ms",
            timeout.as_millis()
        )),
        TransferError::Cancelled => MtpError::Cancelled,
        other => MtpError::Transport(other.to_string()),
    }
}

/// Discover connected USB devices that expose an MTP/PTP interface.
///
/// On `wasm32-unknown-unknown`, `nusb::list_devices()` returns WebUSB devices previously
/// granted permission by the user (or use `nusb::request_device` + [`NusbTransport::from_device`]).
pub async fn list_mtp_devices() -> Result<Vec<(MtpDeviceDescriptor, DeviceInfo)>> {
    let devices = resolve_nusb(nusb::list_devices())
        .await
        .map_err(map_nusb_error)?;
    let mut matches = Vec::new();
    for info in devices {
        let matched_iface = info.interfaces().find(|iface| {
            is_mtp_interface_candidate(
                iface.class(),
                iface.subclass(),
                iface.protocol(),
                iface.interface_string(),
            )
        });
        let Some(iface) = matched_iface else {
            continue;
        };
        let desc = MtpDeviceDescriptor {
            vendor_id: info.vendor_id(),
            product_id: info.product_id(),
            manufacturer: info.manufacturer_string().map(str::to_owned),
            product: info.product_string().map(str::to_owned),
            serial_number: info.serial_number().map(str::to_owned),
            interface_number: iface.interface_number(),
            alt_setting: 0,
        };
        matches.push((desc, info));
    }
    Ok(matches)
}

/// Open the first detected MTP/PTP USB device.
pub async fn open_first_device() -> Result<NusbTransport> {
    let devices = list_mtp_devices().await?;
    let Some((desc, info)) = devices.into_iter().next() else {
        return Err(MtpError::Disconnected);
    };
    NusbTransport::open_device_info_with_interface(&info, Some(desc.interface_number)).await
}

/// Prompt the user (on WebUSB `wasm32`) or select a matching MTP device (on native)
/// and open its MTP interface.
///
/// Returns `Ok(None)` if the user cancelled the WebUSB chooser or no matching device was found.
pub async fn request_mtp_device() -> Result<Option<NusbTransport>> {
    let Some(info) = resolve_nusb(nusb::request_device(&[nusb::DeviceSelector::all()]))
        .await
        .map_err(map_nusb_error)?
    else {
        return Ok(None);
    };
    let transport = NusbTransport::open_device_info(&info).await?;
    Ok(Some(transport))
}

/// Async USB transport backed by `nusb` (works natively and on `wasm32-unknown-unknown` WebUSB).
pub struct NusbTransport {
    _device: Device,
    _interface: Interface,
    interface_number: u8,
    alt_setting: u8,
    ep_out: Endpoint<Bulk, Out>,
    ep_in: Endpoint<Bulk, In>,
    ep_interrupt: Option<Endpoint<Interrupt, In>>,
    out_max_packet_size: usize,
    in_max_packet_size: usize,
    interrupt_max_packet_size: usize,
    timeout: Duration,
}

impl NusbTransport {
    /// Open a discovered [`nusb::DeviceInfo`] and claim its MTP interface.
    pub async fn open_device_info(info: &DeviceInfo) -> Result<Self> {
        Self::open_device_info_with_interface(info, None).await
    }

    /// Open a discovered [`nusb::DeviceInfo`] and claim `preferred_interface` if provided.
    pub async fn open_device_info_with_interface(
        info: &DeviceInfo,
        preferred_interface: Option<u8>,
    ) -> Result<Self> {
        let device = resolve_nusb(info.open()).await.map_err(map_nusb_error)?;
        Self::from_device_with_interface(device, preferred_interface).await
    }

    /// Wrap an already-opened [`nusb::Device`] (including `nusb::Device::from_js` on WebUSB)
    /// and claim its MTP interface.
    pub async fn from_device(device: Device) -> Result<Self> {
        Self::from_device_with_interface(device, None).await
    }

    /// Wrap an already-opened [`nusb::Device`] and claim `preferred_interface` if provided.
    pub async fn from_device_with_interface(
        device: Device,
        preferred_interface: Option<u8>,
    ) -> Result<Self> {
        let eps = find_mtp_interface_endpoints(&device, preferred_interface)?;
        let interface = resolve_nusb(device.claim_interface(eps.interface_number))
            .await
            .map_err(map_nusb_error)?;

        if eps.alt_setting != 0 {
            resolve_nusb(interface.set_alt_setting(eps.alt_setting))
                .await
                .map_err(map_nusb_error)?;
        }

        let ep_out = interface
            .endpoint::<Bulk, Out>(eps.bulk_out_addr)
            .map_err(map_nusb_error)?;
        let ep_in = interface
            .endpoint::<Bulk, In>(eps.bulk_in_addr)
            .map_err(map_nusb_error)?;

        let out_max_packet_size = ep_out.max_packet_size().max(eps.bulk_out_mps).max(64);
        let in_max_packet_size = ep_in.max_packet_size().max(eps.bulk_in_mps).max(64);

        let (ep_interrupt, interrupt_max_packet_size) = match eps.interrupt_in {
            Some((addr, mps)) => {
                let ep = interface
                    .endpoint::<Interrupt, In>(addr)
                    .map_err(map_nusb_error)?;
                let real_mps = ep.max_packet_size().max(mps).max(16);
                (Some(ep), real_mps)
            }
            None => (None, 0),
        };

        Ok(Self {
            _device: device,
            _interface: interface,
            interface_number: eps.interface_number,
            alt_setting: eps.alt_setting,
            ep_out,
            ep_in,
            ep_interrupt,
            out_max_packet_size,
            in_max_packet_size,
            interrupt_max_packet_size,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Return a summary of the claimed interface and endpoint configuration for diagnostics.
    pub fn diagnostic_info(&self) -> String {
        let intr = match self.ep_interrupt.as_ref() {
            Some(ep) => format!(
                "0x{:02X} (MPS {})",
                ep.endpoint_address(),
                self.interrupt_max_packet_size
            ),
            None => "none".to_string(),
        };
        format!(
            "iface {}, alt {}, ep_out 0x{:02X} (MPS {}), ep_in 0x{:02X} (MPS {}), ep_intr {intr}",
            self.interface_number,
            self.alt_setting,
            self.ep_out.endpoint_address(),
            self.out_max_packet_size,
            self.ep_in.endpoint_address(),
            self.in_max_packet_size,
        )
    }

    /// Explicitly clear halt/stall conditions on the bulk OUT and IN endpoints.
    pub async fn clear_halt(&mut self) -> Result<()> {
        resolve_nusb(self.ep_out.clear_halt())
            .await
            .map_err(map_nusb_error)?;
        resolve_nusb(self.ep_in.clear_halt())
            .await
            .map_err(map_nusb_error)?;
        Ok(())
    }

    /// Return the USB transfer timeout used on native platforms.
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Set the USB transfer timeout used on native platforms.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn drain_pending_in(ep: &mut Endpoint<Bulk, In>) {
    ep.cancel_all();
    while ep.pending() > 0 {
        let _ = ep.wait_next_complete(Duration::from_secs(1));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn drain_pending_out(ep: &mut Endpoint<Bulk, Out>) {
    ep.cancel_all();
    while ep.pending() > 0 {
        let _ = ep.wait_next_complete(Duration::from_secs(1));
    }
}

/// Cross-platform native USB hot-plug event emitted by [`MtpHotplugWatcher`].
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone)]
pub enum MtpHotplugEvent {
    /// A USB device was attached (with [`MtpDeviceDescriptor`] if an MTP/PTP interface is present).
    Connected(Option<MtpDeviceDescriptor>),
    /// A USB device was detached.
    Disconnected,
}

#[cfg(not(target_arch = "wasm32"))]
fn map_hotplug_event(event: nusb::hotplug::HotplugEvent) -> MtpHotplugEvent {
    match event {
        nusb::hotplug::HotplugEvent::Connected(info) => {
            let matched_desc = info
                .interfaces()
                .find(|iface| {
                    is_mtp_interface_candidate(
                        iface.class(),
                        iface.subclass(),
                        iface.protocol(),
                        iface.interface_string(),
                    )
                })
                .map(|iface| MtpDeviceDescriptor {
                    vendor_id: info.vendor_id(),
                    product_id: info.product_id(),
                    manufacturer: info.manufacturer_string().map(str::to_owned),
                    product: info.product_string().map(str::to_owned),
                    serial_number: info.serial_number().map(str::to_owned),
                    interface_number: iface.interface_number(),
                    alt_setting: 0,
                });
            MtpHotplugEvent::Connected(matched_desc)
        }
        nusb::hotplug::HotplugEvent::Disconnected(_) => MtpHotplugEvent::Disconnected,
    }
}

/// Async watcher for native USB hot-plug events backed by `nusb::watch_devices()`.
#[cfg(not(target_arch = "wasm32"))]
pub struct MtpHotplugWatcher {
    watch: nusb::hotplug::HotplugWatch,
}

#[cfg(not(target_arch = "wasm32"))]
impl MtpHotplugWatcher {
    /// Start watching OS USB attach/detach notifications.
    pub fn new() -> Result<Self> {
        let watch = nusb::watch_devices().map_err(map_nusb_error)?;
        Ok(Self { watch })
    }

    /// Poll for an already-queued USB hot-plug event without waiting.
    pub fn try_next_event(&mut self) -> Option<MtpHotplugEvent> {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        match Pin::new(&mut self.watch).poll_next(&mut cx) {
            Poll::Ready(Some(event)) => Some(map_hotplug_event(event)),
            _ => None,
        }
    }

    /// Wait for the next USB hot-plug event.
    pub async fn next_event(&mut self) -> Option<MtpHotplugEvent> {
        std::future::poll_fn(|cx| match Pin::new(&mut self.watch).poll_next(cx) {
            Poll::Ready(Some(event)) => Poll::Ready(Some(map_hotplug_event(event))),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        })
        .await
    }
}

impl MtpTransport for NusbTransport {
    fn max_packet_size(&self) -> usize {
        self.out_max_packet_size.max(self.in_max_packet_size)
    }

    fn bulk_in_chunk_size(&self) -> usize {
        NUSB_BULK_CHUNK_SIZE
    }

    fn bulk_out_chunk_size(&self) -> usize {
        NUSB_BULK_CHUNK_SIZE
    }

    async fn cancel_transaction(&mut self, tx_id: u32) -> Result<()> {
        // USB Still Image Capture / MTP class-specific CancelRequest (bRequest = 0x64):
        // wCancellationCode = 0x4001 (Cancel Transaction) + 32-bit TransactionID.
        let mut payload = [0u8; 6];
        payload[..2].copy_from_slice(&0x4001u16.to_le_bytes());
        payload[2..6].copy_from_slice(&tx_id.to_le_bytes());

        let _ = resolve_nusb(self._interface.control_out(
            ControlOut {
                control_type: ControlType::Class,
                recipient: Recipient::Interface,
                request: 0x64,
                value: 0,
                index: self.interface_number as u16,
                data: &payload,
            },
            Duration::from_secs(2),
        ))
        .await;

        // Poll GetDeviceStatus (bRequest = 0x67) until device leaves DeviceBusy (0x2019).
        for _ in 0..10 {
            match resolve_nusb(self._interface.control_in(
                ControlIn {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: 0x67,
                    value: 0,
                    index: self.interface_number as u16,
                    length: 64,
                },
                Duration::from_secs(1),
            ))
            .await
            {
                Ok(status) if status.len() >= 4 => {
                    let code = u16::from_le_bytes([status[2], status[3]]);
                    if code != 0x2019 {
                        break;
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => break,
            }
        }

        // Briefly drain any stale packets lingering in the bulk-IN pipe after cancellation.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mps = self.in_max_packet_size.max(64);
            for _ in 0..4 {
                let buf = self.ep_in.allocate(mps);
                let comp = self.ep_in.transfer_blocking(buf, Duration::from_millis(80));
                match comp.status {
                    Ok(_) if comp.actual_len > 0 => continue,
                    Err(TransferError::Stall) => {
                        let _ = resolve_nusb(self.ep_in.clear_halt()).await;
                        break;
                    }
                    _ => break,
                }
            }
        }

        Ok(())
    }

    async fn bulk_out<'a>(&'a mut self, data: &'a [u8]) -> Result<usize> {
        let bytes = data.len();
        let ep_addr = self.ep_out.endpoint_address();
        let timeout = self.timeout;
        let buf = Buffer::from(data.to_vec());
        #[cfg(not(target_arch = "wasm32"))]
        let (completion, cancelled_is_timeout) =
            (self.ep_out.transfer_blocking(buf, timeout), true);
        #[cfg(target_arch = "wasm32")]
        let (completion, cancelled_is_timeout) = {
            self.ep_out.submit(buf);
            (self.ep_out.next_complete().await, false)
        };
        let actual_len = completion.actual_len;
        if let Err(err) = completion.status {
            if matches!(err, TransferError::Stall) {
                let _ = resolve_nusb(self.ep_out.clear_halt()).await;
            }
            return Err(map_transfer_error(
                err,
                "bulk OUT",
                ep_addr,
                bytes,
                timeout,
                cancelled_is_timeout,
            ));
        }
        Ok(actual_len)
    }

    async fn bulk_in(&mut self, max_len: usize) -> Result<Vec<u8>> {
        let mps = self.in_max_packet_size.max(1);
        let req_len = max_len.max(mps).div_ceil(mps) * mps;
        let ep_addr = self.ep_in.endpoint_address();
        let timeout = self.timeout;
        let buf = self.ep_in.allocate(req_len);
        #[cfg(not(target_arch = "wasm32"))]
        let (completion, cancelled_is_timeout) =
            (self.ep_in.transfer_blocking(buf, timeout), true);
        #[cfg(target_arch = "wasm32")]
        let (completion, cancelled_is_timeout) = {
            self.ep_in.submit(buf);
            (self.ep_in.next_complete().await, false)
        };
        match completion.into_result() {
            Ok(buf) => Ok(buf.into_vec()),
            Err(err) => {
                if matches!(err, TransferError::Stall) {
                    let _ = resolve_nusb(self.ep_in.clear_halt()).await;
                }
                Err(map_transfer_error(
                    err,
                    "bulk IN",
                    ep_addr,
                    req_len,
                    timeout,
                    cancelled_is_timeout,
                ))
            }
        }
    }

    async fn interrupt_in(&mut self, max_len: usize) -> Result<Vec<u8>> {
        let Some(ep) = self.ep_interrupt.as_mut() else {
            return Err(MtpError::Unsupported(
                "device does not expose an interrupt-IN endpoint".into(),
            ));
        };
        let mps = self.interrupt_max_packet_size.max(1);
        let req_len = max_len.max(mps).div_ceil(mps) * mps;
        let ep_addr = ep.endpoint_address();
        let timeout = self.timeout;
        let buf = ep.allocate(req_len);
        #[cfg(not(target_arch = "wasm32"))]
        let (completion, cancelled_is_timeout) = (ep.transfer_blocking(buf, timeout), true);
        #[cfg(target_arch = "wasm32")]
        let (completion, cancelled_is_timeout) = {
            ep.submit(buf);
            (ep.next_complete().await, false)
        };
        match completion.into_result() {
            Ok(buf) => Ok(buf.into_vec()),
            Err(err) => {
                if matches!(err, TransferError::Stall) {
                    let _ = resolve_nusb(ep.clear_halt()).await;
                }
                Err(map_transfer_error(
                    err,
                    "interrupt IN",
                    ep_addr,
                    req_len,
                    timeout,
                    cancelled_is_timeout,
                ))
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn bulk_in_pipelined(&mut self, remaining_bytes: u64) -> Result<Vec<u8>> {
        let mps = self.in_max_packet_size.max(1);
        let chunk_size = (NUSB_BULK_CHUNK_SIZE / mps).max(1) * mps;
        let ep_addr = self.ep_in.endpoint_address();
        let timeout = self.timeout;

        // Keep up to PIPELINE_DEPTH full `chunk_size` reads queued while they fit inside `remaining_bytes`.
        while self.ep_in.pending() < PIPELINE_DEPTH
            && (self.ep_in.pending() as u64 + 1).saturating_mul(chunk_size as u64)
                <= remaining_bytes
        {
            let buf = self.ep_in.allocate(chunk_size);
            self.ep_in.submit(buf);
        }

        if self.ep_in.pending() == 0 && remaining_bytes > 0 {
            let rem = remaining_bytes.min(chunk_size as u64) as usize;
            let req_len = rem.max(mps).div_ceil(mps) * mps;
            let buf = self.ep_in.allocate(req_len);
            self.ep_in.submit(buf);
        }

        let Some(comp) = self.ep_in.wait_next_complete(timeout) else {
            drain_pending_in(&mut self.ep_in);
            return Err(MtpError::Timeout(format!(
                "bulk IN on ep 0x{ep_addr:02X} ({chunk_size} B) timed out after {}ms",
                timeout.as_millis()
            )));
        };

        let req_len = comp.buffer.requested_len();
        match comp.into_result() {
            Ok(buf) => Ok(buf.into_vec()),
            Err(err) => {
                drain_pending_in(&mut self.ep_in);
                if matches!(err, TransferError::Stall) {
                    let _ = resolve_nusb(self.ep_in.clear_halt()).await;
                }
                Err(map_transfer_error(
                    err,
                    "bulk IN",
                    ep_addr,
                    req_len,
                    timeout,
                    true,
                ))
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn bulk_in_pipeline_abort(&mut self) {
        if self.ep_in.pending() > 0 {
            drain_pending_in(&mut self.ep_in);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn bulk_out_submit(&mut self, data: Vec<u8>) -> Result<()> {
        let ep_addr = self.ep_out.endpoint_address();
        let timeout = self.timeout;
        while self.ep_out.pending() >= PIPELINE_DEPTH {
            let Some(comp) = self.ep_out.wait_next_complete(timeout) else {
                drain_pending_out(&mut self.ep_out);
                return Err(MtpError::Timeout(format!(
                    "bulk OUT on ep 0x{ep_addr:02X} ({} B) timed out after {}ms",
                    data.len(),
                    timeout.as_millis()
                )));
            };
            let req_len = comp.buffer.len();
            if let Err(err) = comp.status {
                drain_pending_out(&mut self.ep_out);
                if matches!(err, TransferError::Stall) {
                    let _ = resolve_nusb(self.ep_out.clear_halt()).await;
                }
                return Err(map_transfer_error(
                    err,
                    "bulk OUT",
                    ep_addr,
                    req_len,
                    timeout,
                    true,
                ));
            }
        }

        self.ep_out.submit(Buffer::from(data));
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn bulk_out_flush(&mut self) -> Result<()> {
        let ep_addr = self.ep_out.endpoint_address();
        let timeout = self.timeout;
        while self.ep_out.pending() > 0 {
            let Some(comp) = self.ep_out.wait_next_complete(timeout) else {
                drain_pending_out(&mut self.ep_out);
                return Err(MtpError::Timeout(format!(
                    "bulk OUT flush on ep 0x{ep_addr:02X} timed out after {}ms",
                    timeout.as_millis()
                )));
            };
            let req_len = comp.buffer.len();
            if let Err(err) = comp.status {
                drain_pending_out(&mut self.ep_out);
                if matches!(err, TransferError::Stall) {
                    let _ = resolve_nusb(self.ep_out.clear_halt()).await;
                }
                return Err(map_transfer_error(
                    err,
                    "bulk OUT",
                    ep_addr,
                    req_len,
                    timeout,
                    true,
                ));
            }
        }
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn bulk_out_abort(&mut self) {
        if self.ep_out.pending() > 0 {
            drain_pending_out(&mut self.ep_out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mtp_interface_candidate_matching() {
        assert!(is_mtp_interface_candidate(0x06, 0x01, 0x01, None));
        assert!(is_mtp_interface_candidate(0xFF, 0xFF, 0x00, Some("MTP")));
        assert!(is_mtp_interface_candidate(
            0xFF,
            0x42,
            0x01,
            Some("Android mtp interface")
        ));
        assert!(!is_mtp_interface_candidate(
            0x08,
            0x06,
            0x50,
            Some("Mass Storage")
        ));
        assert!(!is_mtp_interface_candidate(
            0xFF,
            0x42,
            0x01,
            Some("ADB Interface")
        ));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn nusb_transport_and_session_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<NusbTransport>();
        assert_send::<crate::MtpSession<NusbTransport>>();
    }
}
