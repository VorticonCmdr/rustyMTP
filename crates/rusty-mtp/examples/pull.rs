//! Stream-download a file from an MTP device to the local filesystem.
//!
//! Usage:
//!   cargo run -p rusty-mtp --example pull -- <remote-path-or-handle> <local-output-path>
//!   cargo run -p rusty-mtp --example pull --features mock -- --mock <remote-path-or-handle> <local-output-path>

#[cfg(any(feature = "nusb", feature = "mock"))]
use std::fs::File;
#[cfg(any(feature = "nusb", feature = "mock"))]
use std::io::Write;
#[cfg(any(feature = "nusb", feature = "mock"))]
use std::time::Instant;

#[cfg(any(feature = "nusb", feature = "mock"))]
use rusty_mtp::{CancelToken, MtpSession, MtpTransport, ObjectEntry};
use rusty_mtp::{MtpError, Result};

#[cfg(any(feature = "nusb", feature = "mock"))]
async fn find_entry<T: MtpTransport>(
    session: &mut MtpSession<T>,
    storage_id: u32,
    spec: &str,
) -> Result<ObjectEntry> {
    if let Ok(handle) = spec.parse::<u32>() {
        return session.object_info(handle).await;
    }
    let parts: Vec<&str> = spec.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return Err(MtpError::InvalidArgument("empty remote path".into()));
    }
    let mut parent: Option<u32> = None;
    for dir in &parts[..parts.len() - 1] {
        let entries = session.list_dir(storage_id, parent).await?;
        let folder = entries
            .into_iter()
            .find(|e| e.is_folder && e.name == *dir)
            .ok_or_else(|| MtpError::InvalidArgument(format!("folder not found: {dir}")))?;
        parent = Some(folder.handle);
    }
    let filename = parts[parts.len() - 1];
    session
        .list_dir(storage_id, parent)
        .await?
        .into_iter()
        .find(|e| !e.is_folder && e.name == filename)
        .ok_or_else(|| MtpError::InvalidArgument(format!("file not found: {filename}")))
}

#[cfg(any(feature = "nusb", feature = "mock"))]
async fn run_with_transport<T: MtpTransport>(
    transport: T,
    remote: &str,
    local_out: &str,
) -> Result<()> {
    let mut session = MtpSession::open(transport).await?;
    let storages = session.storages().await?;
    let storage_id = storages
        .first()
        .ok_or(MtpError::Disconnected)?
        .storage_id;

    let entry = find_entry(&mut session, storage_id, remote).await?;
    let mut file = File::create(local_out)
        .map_err(|e| MtpError::Transport(format!("failed to create {local_out}: {e}")))?;

    let started = Instant::now();
    let cancel = CancelToken::new();
    let bytes = session
        .download_stream(entry.handle, Some(entry.size), &cancel, |chunk, _prog| {
            file.write_all(chunk)
                .map_err(|e| MtpError::Transport(format!("local write failed: {e}")))
        })
        .await?;

    let elapsed = started.elapsed().as_secs_f64().max(0.000_001);
    let mb_s = (bytes as f64 / (1024.0 * 1024.0)) / elapsed;
    println!("Pulled '{}' ({bytes} bytes) -> '{local_out}' in {elapsed:.2}s ({mb_s:.2} MiB/s)", entry.name);

    let _ = session.close().await?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let use_mock = args.iter().any(|a| a == "--mock");
    let positional: Vec<&str> = args
        .iter()
        .filter(|a| *a != "--mock")
        .map(String::as_str)
        .collect();

    if positional.len() != 2 {
        return Err(MtpError::InvalidArgument(
            "usage: pull [--mock] <remote-path-or-handle> <local-output-path>".into(),
        ));
    }

    let (remote, local_out) = (positional[0], positional[1]);

    pollster::block_on(async {
        if use_mock {
            #[cfg(feature = "mock")]
            {
                use rusty_mtp::transport::mock::{MockOptions, MockTransport};
                let transport = MockTransport::sample_android(MockOptions::default());
                return run_with_transport(transport, remote, local_out).await;
            }
            #[cfg(not(feature = "mock"))]
            {
                return Err(MtpError::InvalidArgument(
                    "--mock requires compiling with `--features mock`".into(),
                ));
            }
        }

        #[cfg(feature = "nusb")]
        {
            let transport = rusty_mtp::open_first_device().await?;
            return run_with_transport(transport, remote, local_out).await;
        }
        #[cfg(not(feature = "nusb"))]
        {
            let _ = (remote, local_out);
            Err(MtpError::Unsupported(
                "live USB requires `--features nusb` (or pass `--mock` with `--features mock`)"
                    .into(),
            ))
        }
    })
}
