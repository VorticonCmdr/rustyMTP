//! List MTP devices, storages, and directory contents.
//!
//! Usage:
//!   cargo run -p rusty-mtp --example ls -- [remote/path]
//!   cargo run -p rusty-mtp --example ls --features mock -- --mock [remote/path]

#[cfg(any(feature = "nusb", feature = "mock"))]
use rusty_mtp::{MtpSession, MtpTransport, ObjectEntry};
use rusty_mtp::Result;

#[cfg(any(feature = "nusb", feature = "mock"))]
fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = (1024 * 1024 * 1024) as f64;
    const MIB: f64 = (1024 * 1024) as f64;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(any(feature = "nusb", feature = "mock"))]
async fn resolve_path<T: MtpTransport>(
    session: &mut MtpSession<T>,
    storage_id: u32,
    path: &str,
) -> Result<(Option<u32>, Vec<ObjectEntry>)> {
    let mut parent: Option<u32> = None;
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        let entries = session.list_dir(storage_id, parent).await?;
        let folder = entries
            .into_iter()
            .find(|e| e.is_folder && e.name == segment)
            .ok_or_else(|| {
                rusty_mtp::MtpError::InvalidArgument(format!("folder not found: {segment}"))
            })?;
        parent = Some(folder.handle);
    }
    let entries = session.list_dir(storage_id, parent).await?;
    Ok((parent, entries))
}

#[cfg(any(feature = "nusb", feature = "mock"))]
async fn run_with_transport<T: MtpTransport>(transport: T, path: &str) -> Result<()> {
    let mut session = MtpSession::open(transport).await?;
    let info = session.device_info().clone();
    println!(
        "Device: {} {} (fw: {}, serial: {})",
        info.manufacturer, info.model, info.device_version, info.serial_number
    );

    let storages = session.storages().await?;
    if storages.is_empty() {
        println!("No storages exposed by device.");
        let _ = session.close().await?;
        return Ok(());
    }

    for st in &storages {
        println!(
            "Storage 0x{:08X}: {} ({} free / {} total)",
            st.storage_id,
            st.description,
            format_bytes(st.free_space_bytes),
            format_bytes(st.max_capacity)
        );
    }

    let target_storage = storages[0].storage_id;
    let (_, entries) = resolve_path(&mut session, target_storage, path).await?;
    println!("\nListing {} ({} items):", if path.is_empty() { "/" } else { path }, entries.len());
    for entry in entries {
        let kind = if entry.is_folder { "<DIR>" } else { "     " };
        println!(
            "  [{kind}] #{:<6} {:>10}  {}",
            entry.handle,
            if entry.is_folder {
                "-".to_string()
            } else {
                format_bytes(entry.size)
            },
            entry.name
        );
    }

    let _ = session.close().await?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let use_mock = args.iter().any(|a| a == "--mock");
    let path = args
        .iter()
        .find(|a| *a != "--mock")
        .map(String::as_str)
        .unwrap_or("");

    pollster::block_on(async {
        if use_mock {
            #[cfg(feature = "mock")]
            {
                use rusty_mtp::transport::mock::{MockOptions, MockTransport};
                let transport = MockTransport::sample_android(MockOptions::default());
                return run_with_transport(transport, path).await;
            }
            #[cfg(not(feature = "mock"))]
            {
                return Err(rusty_mtp::MtpError::InvalidArgument(
                    "--mock requires compiling with `--features mock`".into(),
                ));
            }
        }

        #[cfg(feature = "nusb")]
        {
            let devices = rusty_mtp::list_mtp_devices().await?;
            println!("Found {} MTP USB device(s):", devices.len());
            for (desc, _) in &devices {
                println!(
                    "  {:04x}:{:04x} {} {} (iface {})",
                    desc.vendor_id,
                    desc.product_id,
                    desc.manufacturer.as_deref().unwrap_or(""),
                    desc.product.as_deref().unwrap_or(""),
                    desc.interface_number
                );
            }
            let transport = rusty_mtp::open_first_device().await?;
            println!("Transport: {}", transport.diagnostic_info());
            return run_with_transport(transport, path).await;
        }
        #[cfg(not(feature = "nusb"))]
        {
            let _ = path;
            Err(rusty_mtp::MtpError::Unsupported(
                "live USB requires `--features nusb` (or pass `--mock` with `--features mock`)"
                    .into(),
            ))
        }
    })
}
