use std::process::Command;
use std::sync::{Arc, mpsc};
use std::thread;

use serde::Deserialize;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/VorticonCmdr/rustyMTP/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/VorticonCmdr/rustyMTP/releases/latest";
const TRUSTED_RELEASE_PREFIX: &str = "https://github.com/VorticonCmdr/rustyMTP/";

/// State of the GitHub Releases version check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate { latest: String },
    Available { latest: String, url: String },
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct GithubLatestRelease {
    tag_name: String,
    html_url: Option<String>,
}

/// Parse a `vX.Y.Z` / `X.Y.Z` / `X.Y` version string (stripping any `-pre` or `+build` suffix).
pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns `true` when `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

/// Parse GitHub `/releases/latest` JSON body and compare it against `current_version`.
pub fn parse_release_response(body: &str, current_version: &str) -> UpdateStatus {
    let parsed: GithubLatestRelease = match serde_json::from_str(body) {
        Ok(rel) => rel,
        Err(err) => return UpdateStatus::Failed(format!("Invalid release metadata: {err}")),
    };

    let tag = parsed.tag_name.trim().to_owned();
    if parse_semver(&tag).is_none() {
        return UpdateStatus::Failed(format!("Unrecognized version tag: {tag}"));
    }

    let url = parsed
        .html_url
        .filter(|u| u.starts_with(TRUSTED_RELEASE_PREFIX))
        .unwrap_or_else(|| RELEASES_PAGE_URL.to_owned());

    if is_newer_version(current_version, &tag) {
        UpdateStatus::Available { latest: tag, url }
    } else {
        UpdateStatus::UpToDate { latest: tag }
    }
}

/// Spawn a background thread checking GitHub Releases without blocking the UI thread,
/// optionally invoking `on_done` once the result is queued so the UI wakes immediately.
pub fn check_latest_release_with_wake(
    on_done: Option<Arc<dyn Fn() + Send + Sync>>,
) -> mpsc::Receiver<UpdateStatus> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("rustymtp-updater".into())
        .spawn(move || {
            let status = run_release_query();
            let _ = tx.send(status);
            if let Some(wake) = on_done {
                wake();
            }
        })
        .ok();
    rx
}

fn run_release_query() -> UpdateStatus {
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "8",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: rustyMTP",
            LATEST_RELEASE_API_URL,
        ])
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let body = String::from_utf8_lossy(&out.stdout);
            parse_release_response(&body, CURRENT_VERSION)
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let detail = if stderr.is_empty() {
                format!("HTTP/curl exited with {}", out.status)
            } else {
                stderr
            };
            UpdateStatus::Failed(detail)
        }
        Err(err) => UpdateStatus::Failed(format!("Failed to run curl: {err}")),
    }
}

/// Open a validated GitHub release URL in the user's default browser.
pub fn open_release_url(url: &str) {
    let safe_url = if url.starts_with(TRUSTED_RELEASE_PREFIX) {
        url
    } else {
        RELEASES_PAGE_URL
    };

    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(safe_url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(safe_url).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("cmd").args(["/C", "start", safe_url]).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("1.0.1"), Some((1, 0, 1)));
        assert_eq!(parse_semver("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_semver("V2.4"), Some((2, 4, 0)));
        assert_eq!(parse_semver("v1.2.3-rc.1+meta"), Some((1, 2, 3)));
        assert_eq!(parse_semver("not-a-version"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);

        assert!(is_newer_version("1.0.1", "v1.0.2"));
        assert!(is_newer_version("1.0.1", "v1.1.0"));
        assert!(is_newer_version("1.0.1", "2.0.0"));
        assert!(!is_newer_version("1.0.1", "v1.0.1"));
        assert!(!is_newer_version("1.0.1", "v1.0.0"));
        assert!(!is_newer_version("1.0.1", "invalid"));
    }

    #[test]
    fn release_json_parsing_and_url_validation() {
        let newer_json = r#"{
            "tag_name": "v1.2.0",
            "html_url": "https://github.com/VorticonCmdr/rustyMTP/releases/tag/v1.2.0"
        }"#;
        assert_eq!(
            parse_release_response(newer_json, "1.0.1"),
            UpdateStatus::Available {
                latest: "v1.2.0".into(),
                url: "https://github.com/VorticonCmdr/rustyMTP/releases/tag/v1.2.0".into(),
            }
        );

        let same_json = r#"{
            "tag_name": "v1.0.1",
            "html_url": "https://github.com/VorticonCmdr/rustyMTP/releases/tag/v1.0.1"
        }"#;
        assert_eq!(
            parse_release_response(same_json, "1.0.1"),
            UpdateStatus::UpToDate {
                latest: "v1.0.1".into()
            }
        );

        let untrusted_url_json = r#"{
            "tag_name": "v1.2.0",
            "html_url": "https://evil.example/payload.dmg"
        }"#;
        assert_eq!(
            parse_release_response(untrusted_url_json, "1.0.1"),
            UpdateStatus::Available {
                latest: "v1.2.0".into(),
                url: RELEASES_PAGE_URL.into(),
            }
        );

        assert!(matches!(
            parse_release_response("{broken json", "1.0.1"),
            UpdateStatus::Failed(_)
        ));
    }
}
