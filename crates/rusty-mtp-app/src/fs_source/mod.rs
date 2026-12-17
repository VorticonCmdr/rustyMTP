pub mod local;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use rusty_mtp::ObjectEntry;
use serde::{Deserialize, Serialize};

/// Semantic file classification for compact icons, sorting, and Kind column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileKind {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Other,
}

impl FileKind {
    pub fn from_name(name: &str, is_folder: bool) -> (Self, String) {
        if is_folder {
            return (Self::Folder, "Folder".to_owned());
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let kind = match ext.as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "bmp" | "svg" | "raw" | "dng" => {
                Self::Image
            }
            "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" => Self::Video,
            "mp3" | "flac" | "wav" | "aac" | "m4a" | "ogg" | "opus" | "wma" => Self::Audio,
            "pdf" | "txt" | "md" | "doc" | "docx" | "xls" | "xlsx" | "csv" | "rtf" | "epub" => {
                Self::Document
            }
            "zip" | "tar" | "gz" | "xz" | "7z" | "rar" | "zst" | "apk" | "dmg" | "iso" => {
                Self::Archive
            }
            "rs" | "ts" | "tsx" | "js" | "py" | "go" | "c" | "cpp" | "h" | "json" | "toml"
            | "yaml" | "yml" | "html" | "css" | "xml" | "sh" => Self::Code,
            _ => Self::Other,
        };
        let label = if ext.is_empty() {
            "File".to_owned()
        } else {
            ext.to_ascii_uppercase()
        };
        (kind, label)
    }

    pub const fn badge_text(self) -> &'static str {
        match self {
            Self::Folder => "",
            Self::Image => "IM",
            Self::Video => "VD",
            Self::Audio => "AU",
            Self::Document => "TX",
            Self::Archive => "ZP",
            Self::Code => "<>",
            Self::Other => "··",
        }
    }
}

/// Unified directory item across local filesystem and MTP devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub id: String,
    pub handle: Option<u32>,
    pub name: String,
    pub is_folder: bool,
    pub is_hidden: bool,
    pub size: u64,
    pub modified: Option<i64>,
    pub modified_display: String,
    pub kind: FileKind,
    pub kind_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Size,
    Modified,
    Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortOrder {
    Asc,
    Desc,
}

impl SortOrder {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }

    pub const fn arrow(self) -> &'static str {
        match self {
            Self::Asc => "▲",
            Self::Desc => "▼",
        }
    }
}

/// Filter and sort entries cleanly without mutating the source slice.
pub fn sort_and_filter_entries(
    entries: &[FileEntry],
    query: &str,
    show_hidden: bool,
    folders_first: bool,
    sort_key: SortKey,
    sort_order: SortOrder,
) -> Vec<FileEntry> {
    let q = query.trim().to_ascii_lowercase();
    let mut out: Vec<FileEntry> = entries
        .iter()
        .filter(|e| show_hidden || !e.is_hidden)
        .filter(|e| q.is_empty() || e.name.to_ascii_lowercase().contains(&q))
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        if folders_first && a.is_folder != b.is_folder {
            return b.is_folder.cmp(&a.is_folder);
        }
        let primary = match sort_key {
            SortKey::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name)),
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Kind => a.kind_label.cmp(&b.kind_label),
        };
        let ordered = match sort_order {
            SortOrder::Asc => primary,
            SortOrder::Desc => primary.reverse(),
        };
        ordered.then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.name.cmp(&b.name))
        })
    });

    out
}

/// Format byte sizes compactly for tabular alignment.
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TB: f64 = 1024.0 * 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Format a Unix epoch seconds timestamp in local time (`YYYY-MM-DD HH:MM`).
pub fn format_unix_timestamp(ts: i64) -> String {
    match DateTime::from_timestamp(ts, 0) {
        Some(utc) => {
            let local: DateTime<Local> = utc.with_timezone(&Local);
            local.format("%Y-%m-%d %H:%M").to_string()
        }
        None => "—".to_owned(),
    }
}

/// Parse PTP/MTP timestamp (`YYYYMMDDTHHMMSS[.s][Z]`) into `(unix_ts, formatted_display)`.
pub fn parse_mtp_timestamp(raw: &str) -> (Option<i64>, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, "—".to_owned());
    }
    let core = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('Z');
    if let Ok(naive) = NaiveDateTime::parse_from_str(core, "%Y%m%dT%H%M%S") {
        let display = naive.format("%Y-%m-%d %H:%M").to_string();
        let ts = Local
            .from_local_datetime(&naive)
            .single()
            .map(|dt| dt.timestamp());
        return (ts, display);
    }
    (None, trimmed.to_owned())
}

/// Convert a protocol [`ObjectEntry`] into a UI-ready [`FileEntry`].
pub fn object_to_file_entry(obj: ObjectEntry) -> FileEntry {
    let (kind, kind_label) = FileKind::from_name(&obj.name, obj.is_folder);
    let (modified, modified_display) = obj
        .date_modified
        .as_deref()
        .or(obj.date_created.as_deref())
        .map(parse_mtp_timestamp)
        .unwrap_or((None, "—".to_owned()));
    let is_hidden = obj.name.starts_with('.');

    FileEntry {
        id: format!("mtp:{}", obj.handle),
        handle: Some(obj.handle),
        name: obj.name,
        is_folder: obj.is_folder,
        is_hidden,
        size: if obj.is_folder { 0 } else { obj.size },
        modified,
        modified_display,
        kind,
        kind_label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(name: &str, is_folder: bool, size: u64, hidden: bool) -> FileEntry {
        let (kind, kind_label) = FileKind::from_name(name, is_folder);
        FileEntry {
            id: name.to_owned(),
            handle: None,
            name: name.to_owned(),
            is_folder,
            is_hidden: hidden,
            size,
            modified: Some(1_700_000_000),
            modified_display: "2023-11-14 22:13".into(),
            kind,
            kind_label,
        }
    }

    #[test]
    fn sort_and_filter_respects_folders_hidden_and_query() {
        let entries = vec![
            mk_entry("zebra.txt", false, 200, false),
            mk_entry("Alpha", true, 0, false),
            mk_entry(".hidden_dir", true, 0, true),
            mk_entry("beta.mp4", false, 5_000_000_000, false),
        ];

        let filtered =
            sort_and_filter_entries(&entries, "", false, true, SortKey::Name, SortOrder::Asc);
        let names: Vec<&str> = filtered.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "beta.mp4", "zebra.txt"]);

        let by_size_desc =
            sort_and_filter_entries(&entries, "", true, true, SortKey::Size, SortOrder::Desc);
        let names_size: Vec<&str> = by_size_desc.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names_size, vec![".hidden_dir", "Alpha", "beta.mp4", "zebra.txt"]);

        let q = sort_and_filter_entries(&entries, "MP4", false, true, SortKey::Name, SortOrder::Asc);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].name, "beta.mp4");
    }

    #[test]
    fn size_and_mtp_timestamp_formatting() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(6 * 1024 * 1024 * 1024), "6.00 GB");

        let (ts, disp) = parse_mtp_timestamp("20261217T143059");
        assert!(ts.is_some());
        assert_eq!(disp, "2026-12-17 14:30");
    }
}
