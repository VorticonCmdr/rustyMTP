//! Stream-upload a local file to an MTP device.
//!
//! Usage:
//!   cargo run -p rusty-mtp --example push -- <local-input-path> [remote-dir-path]
//!   cargo run -p rusty-mtp --example push --features mock -- --mock <local-input-path> [remote-dir-path]

#[cfg(any(feature = "nusb", feature = "mock"))]
use std::fs::File;
#[cfg(any(feature = "nusb", feature = "mock"))]
use std::io::Read;
#[cfg(any(feature = "nusb", feature = "mock"))]
use std::path::Path;
#[cfg(any(feature = "nusb", feature = "mock"))]
use std::time::Instant;

#[cfg(any(feature = "nusb", feature = "mock"))]
use rusty_mtp::{CancelToken, MtpSession, MtpTransport};
use rusty_mtp::{MtpError, Result};

#[cfg(any(feature = "nusb", feature = "mock"))]
async fn resolve_dir<T: MtpTransport>(
    session: &mut MtpSession<T>,
    storage_id: u32,
    path: &str,
) -> Result<Option<u32>> {
    let mut parent: Option<u32> = None;
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        let entries = session.list_dir(storage_id, parent).await?;
        let folder = entries
            .into_iter()
            .find(|e| e.is_folder && e.name == segment)
            .ok_or_else(|| MtpError::InvalidArgument(format!("folder not found: {segment}")))?;
        parent = Some(folder.handle);
    }
    Ok(parent)
}

#[cfg(any(feature = "nusb", feature = "mock"))]
async fn run_with_transport<T: MtpTransport>(
    transport: T,
    local_in: &str,
    remote_dir: &str,
) -> Result<()> {
    let path = Path::new(local_in);
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| MtpError::InvalidArgument(format!("invalid filename: {local_in}")))?
        .to_owned();

    let mut file = File::open(path)
        .map_err(|e| MtpError::Transport(format!("failed to open {local_in}: {e}")))?;
    let total_size = file
        .metadata()
        .map_err(|e| MtpError::Transport(format!("failed to stat {local_in}: {e}")))?
        .len();

    let mut session = MtpSession::open(transport).await?;
    let storages = session.storages().await?;
    let storage_id = storages
        .first()
        .ok_or(MtpError::Disconnected)?
        .storage_id;
    let parent = resolve_dir(&mut session, storage_id, remote_dir).await?;

    let started = Instant::now();
    let cancel = CancelToken::new();
    let handle = session
        .upload_stream(
            storage_id,
            parent,
            &filename,
            total_size,
            &cancel,
            |buf, _prog| {
                file.read(buf)
                    .map_err(|e| MtpError::Transport(format!("local read failed: {e}")))
            },
        )
        .await?;

    let elapsed = started.elapsed().as_secs_f64().max(0.000_001);
    let mb_s = (total_size as f64 / (1024.0 * 1024.0)) / elapsed;
    println!("Pushed '{local_in}' ({total_size} bytes) -> handle #{handle} in {elapsed:.2}s ({mb_s:.2} MiB/s)");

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

    if positional.is_empty() || positional.len() > 2 {
        return Err(MtpError::InvalidArgument(
            "usage: push [--mock] <local-input-path> [remote-dir-path]".into(),
        ));
    }

    let local_in = positional[0];
    let remote_dir = positional.get(1).copied().unwrap_or("");

    pollster::block_on(async {
        if use_mock {
            #[cfg(feature = "mock")]
            {
                use rusty_mtp::transport::mock::{MockOptions, MockTransport};
                let transport = MockTransport::sample_android(MockOptions::default());
                return run_with_transport(transport, local_in, remote_dir).await;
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
            return run_with_transport(transport, local_in, remote_dir).await;
        }
        #[cfg(not(feature = "nusb"))]
        {
            let _ = (local_in, remote_dir);
            Err(MtpError::Unsupported(
                "live USB requires `--features nusb` (or pass `--mock` with `--features mock`)"
                    .into(),
            ))
        }
    })
}
