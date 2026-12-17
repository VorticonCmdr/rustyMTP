use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use crate::fs_source::{FileEntry, FileKind, format_unix_timestamp};

/// Return the user's home directory (or `/` fallback) as the initial local pane path.
pub fn default_start_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Read entries inside a local directory.
pub fn list_local_dir(dir: &Path) -> Result<Vec<FileEntry>, String> {
    let read_dir =
        fs::read_dir(dir).map_err(|e| format!("Failed to read '{}': {e}", dir.display()))?;

    let mut entries = Vec::new();
    for item in read_dir {
        let Ok(entry) = item else { continue };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_hidden = name.starts_with('.');

        let meta = fs::metadata(&path).or_else(|_| entry.metadata());
        let (is_folder, size, modified) = match meta {
            Ok(m) => {
                let ts = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64);
                (m.is_dir(), if m.is_dir() { 0 } else { m.len() }, ts)
            }
            Err(_) => (path.is_dir(), 0, None),
        };

        let modified_display = modified
            .map(format_unix_timestamp)
            .unwrap_or_else(|| "—".to_owned());
        let (kind, kind_label) = FileKind::from_name(&name, is_folder);

        entries.push(FileEntry {
            id: path.to_string_lossy().into_owned(),
            handle: None,
            name,
            is_folder,
            is_hidden,
            size,
            modified,
            modified_display,
            kind,
            kind_label,
        });
    }
    Ok(entries)
}

fn validate_local_entry_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err("Invalid name".to_owned());
    }
    let mut components = Path::new(trimmed).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => Err("Invalid name".to_owned()),
    }
}

/// Create a subfolder inside `parent`.
pub fn create_local_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let trimmed = validate_local_entry_name(name)?;
    let target = parent.join(trimmed);
    fs::create_dir(&target).map_err(|e| format!("Create folder failed: {e}"))?;
    Ok(target)
}

/// Rename a local file or folder in place.
pub fn rename_local_entry(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let trimmed = validate_local_entry_name(new_name)?;
    let Some(parent) = path.parent() else {
        return Err("Cannot rename root directory".to_owned());
    };
    let target = parent.join(trimmed);
    fs::rename(path, &target).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(target)
}

/// Delete a local file or directory recursively.
pub fn delete_local_entry(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Stat failed: {e}"))?;
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| format!("Delete folder failed: {e}"))
    } else {
        fs::remove_file(path).map_err(|e| format!("Delete file failed: {e}"))
    }
}

/// Build breadcrumb segments `(label, full_path)` from `/` down to `path`.
pub fn local_breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut crumbs = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        let label = match comp {
            std::path::Component::RootDir => "/".to_owned(),
            _ => comp.as_os_str().to_string_lossy().into_owned(),
        };
        crumbs.push((label, acc.clone()));
    }
    if crumbs.is_empty() {
        crumbs.push(("/".to_owned(), PathBuf::from("/")));
    }
    crumbs
}

/// Reveal `path` in Finder on macOS (or open parent directory on Linux/Windows).
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_crud_round_trip() {
        let root = std::env::temp_dir().join(format!("rustymtp_local_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let sub = create_local_folder(&root, "Album").unwrap();
        let file = root.join("hello.txt");
        fs::write(&file, b"world").unwrap();

        for bad in ["", "  ", ".", "..", "a/b", "a\\b"] {
            assert!(create_local_folder(&root, bad).is_err());
            assert!(rename_local_entry(&file, bad).is_err());
        }

        let listed = list_local_dir(&root).unwrap();
        assert_eq!(listed.len(), 2);

        let renamed = rename_local_entry(&file, "notes.md").unwrap();
        assert!(renamed.exists());
        assert!(!file.exists());

        delete_local_entry(&sub).unwrap();
        delete_local_entry(&renamed).unwrap();
        assert!(list_local_dir(&root).unwrap().is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
