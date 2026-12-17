use std::collections::HashSet;
use std::path::PathBuf;

use rusty_mtp::CancelToken;

use crate::config::ConflictPolicy;

/// Transfer direction between local Mac and MTP device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

impl TransferDirection {
    pub const fn arrow(self) -> &'static str {
        match self {
            Self::Upload => "↑",
            Self::Download => "↓",
        }
    }
}

/// Lifecycle state of one queued or finished transfer job.
#[derive(Debug, Clone, PartialEq)]
pub enum TransferStatus {
    Queued,
    InProgress {
        bytes_transferred: u64,
        total_bytes: u64,
        speed_bps: f64,
    },
    Completed {
        bytes: u64,
    },
    Skipped {
        reason: String,
    },
    Cancelled,
    Failed {
        error: String,
    },
}

impl TransferStatus {
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::InProgress { .. })
    }

    pub const fn is_finished(&self) -> bool {
        !self.is_active()
    }
}

/// UI-tracked job in the transfer queue drawer.
#[derive(Debug, Clone)]
pub struct TransferJob {
    pub id: u64,
    pub direction: TransferDirection,
    pub name: String,
    pub source_display: String,
    pub dest_display: String,
    pub total_bytes: u64,
    pub status: TransferStatus,
    pub cancel_token: CancelToken,
    pub retry_template: Option<TransferRequest>,
}

impl TransferJob {
    /// Clone the original request template with a fresh `CancelToken` and `new_job_id` for retry.
    pub fn build_retry_request(&self, new_job_id: u64) -> Option<(TransferRequest, CancelToken)> {
        let cancel = CancelToken::new();
        let req = match self.retry_template.as_ref()? {
            TransferRequest::Upload {
                local_path,
                target_storage_id,
                target_parent,
                conflict_policy,
                ..
            } => TransferRequest::Upload {
                job_id: new_job_id,
                local_path: local_path.clone(),
                target_storage_id: *target_storage_id,
                target_parent: *target_parent,
                conflict_policy: *conflict_policy,
                cancel: cancel.clone(),
            },
            TransferRequest::Download {
                handle,
                name,
                is_folder,
                size,
                modified,
                storage_id,
                dest_dir,
                conflict_policy,
                ..
            } => TransferRequest::Download {
                job_id: new_job_id,
                handle: *handle,
                name: name.clone(),
                is_folder: *is_folder,
                size: *size,
                modified: *modified,
                storage_id: *storage_id,
                dest_dir: dest_dir.clone(),
                conflict_policy: *conflict_policy,
                cancel: cancel.clone(),
            },
        };
        Some((req, cancel))
    }
}

/// Command payload dispatched to the background MTP worker.
#[derive(Debug, Clone)]
pub enum TransferRequest {
    Upload {
        job_id: u64,
        local_path: PathBuf,
        target_storage_id: u32,
        target_parent: Option<u32>,
        conflict_policy: ConflictPolicy,
        cancel: CancelToken,
    },
    Download {
        job_id: u64,
        handle: u32,
        name: String,
        is_folder: bool,
        size: u64,
        modified: Option<i64>,
        storage_id: u32,
        dest_dir: PathBuf,
        conflict_policy: ConflictPolicy,
        cancel: CancelToken,
    },
}

/// Generate a collision-free filename or folder name preserving extensions (`photo (1).jpg`).
pub fn unique_renamed_name(original: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(original) {
        return original.to_owned();
    }

    let (stem, ext) = match original.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (original, None),
    };

    for idx in 1usize..10_000 {
        let candidate = match ext {
            Some(e) => format!("{stem} ({idx}).{e}"),
            None => format!("{stem} ({idx})"),
        };
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    format!("{original}.copy")
}

/// Format bytes/sec into a compact human-readable rate string.
pub fn format_speed(bps: f64) -> String {
    if bps <= 0.0 {
        return "0 B/s".to_owned();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if bps >= GB {
        format!("{:.2} GB/s", bps / GB)
    } else if bps >= MB {
        format!("{:.1} MB/s", bps / MB)
    } else if bps >= KB {
        format!("{:.0} KB/s", bps / KB)
    } else {
        format!("{bps:.0} B/s")
    }
}

/// Estimate remaining time given remaining bytes and current throughput.
pub fn format_eta(remaining_bytes: u64, speed_bps: f64) -> Option<String> {
    if remaining_bytes == 0 || speed_bps < 1024.0 {
        return None;
    }
    let secs = (remaining_bytes as f64 / speed_bps).ceil() as u64;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        Some(format!("{}m {:02}s", secs / 60, secs % 60))
    } else {
        Some(format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_rename_preserves_extensions_and_handles_dotfiles() {
        let mut existing = HashSet::new();
        existing.insert("photo.jpg".into());
        existing.insert("photo (1).jpg".into());
        assert_eq!(unique_renamed_name("photo.jpg", &existing), "photo (2).jpg");

        existing.insert(".gitignore".into());
        assert_eq!(
            unique_renamed_name(".gitignore", &existing),
            ".gitignore (1)"
        );

        existing.insert("Folder".into());
        assert_eq!(unique_renamed_name("Folder", &existing), "Folder (1)");
    }

    #[test]
    fn speed_and_eta_formatting() {
        assert_eq!(format_speed(0.0), "0 B/s");
        assert_eq!(format_speed(512.0 * 1024.0), "512 KB/s");
        assert_eq!(format_speed(42.5 * 1024.0 * 1024.0), "42.5 MB/s");

        assert_eq!(format_eta(1024 * 1024 * 10, 1024.0 * 1024.0), Some("10s".into()));
        assert_eq!(format_eta(1024 * 125, 1024.0), Some("2m 05s".into()));
        assert_eq!(format_eta(1000, 100.0), None);
    }
}
