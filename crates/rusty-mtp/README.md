# rusty-mtp

A small, pure-Rust, zero-C-dependency Media Transfer Protocol (MTP/PTP) crate designed to run both natively (macOS, Linux, Windows via `nusb`) and in the browser (`wasm32-unknown-unknown` via WebUSB).

## Features

- `nusb` *(default)*: async USB transport backed by `nusb` 0.2 (native OS backends + `wasm32` WebUSB)
- `mock`: wire-level in-memory MTP device simulator (`MockTransport`) for offline development and tests
- `--no-default-features`: zero-dependency protocol + `MtpSession` core (`MtpTransport` trait only)

## Native Usage

```rust
use rusty_mtp::{MtpSession, open_first_device};

async fn list_root() -> rusty_mtp::Result<()> {
    let transport = open_first_device().await?;
    let mut session = MtpSession::open(transport).await?;
    for storage in session.storages().await? {
        let entries = session.list_dir(storage.storage_id, None).await?;
        println!("{}: {} items", storage.description, entries.len());
    }
    let _ = session.close().await?;
    Ok(())
}
```

## Browser / WebUSB (`wasm32-unknown-unknown`) Usage

WebUSB bindings in `web-sys` require `--cfg=web_sys_unstable_apis` (already configured in the workspace `.cargo/config.toml`).

```rust
use rusty_mtp::{MtpSession, request_mtp_device};

// Must be called from a user gesture (e.g. button click) in the browser:
async fn connect_via_webusb() -> rusty_mtp::Result<()> {
    let Some(transport) = request_mtp_device().await? else {
        return Ok(()); // User cancelled the browser picker
    };
    let mut session = MtpSession::open(transport).await?;
    let storages = session.storages().await?;
    println!("Found {} storage(s)", storages.len());
    Ok(())
}
```

If you already hold a `web_sys::UsbDevice` from JS, wrap it with:

```rust
let dev = nusb::Device::from_js(js_usb_device).await?;
let transport = rusty_mtp::NusbTransport::from_device(dev).await?;
```

## Large (>4 GiB) Files & USB Framing

- `ObjectInfo` and `GetObjectPropValue(ObjectSize)` automatically handle the `0xFFFF_FFFF` 32-bit sentinel to report full `u64` file sizes.
- `upload_stream` / `download_stream` pack the 12-byte Data container header with the initial payload bytes and handle USB Zero-Length Packets (ZLPs) on exact `max_packet_size` boundaries.

## Verification for WASM

```bash
cargo check -p rusty-mtp --target wasm32-unknown-unknown
cargo check -p rusty-mtp --no-default-features --target wasm32-unknown-unknown
```
