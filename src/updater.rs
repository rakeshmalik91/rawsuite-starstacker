//! GitHub Releases based update checking and downloading.
//!
//! Checks the latest published release of this app's GitHub repository,
//! compares its version tag against the running version, and can download
//! the release MSI (preferred) or zip asset. All network work happens on
//! background threads; progress and results are reported over a channel.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_channel::Sender;
use serde::Deserialize;

pub const GITHUB_REPO: &str = "rakeshmalik91/rawsuite-starstacker";
pub const CURRENT_VERSION: &str = match option_env!("RAWSUITE_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
const USER_AGENT: &str = "RawSuite-StarStacker updater";

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub name: String,
    pub page_url: String,
    pub msi_url: Option<String>,
    pub zip_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdateEvent {
    Checking,
    Available(ReleaseInfo),
    UpToDate,
    DownloadProgress(u64, u64),
    Downloaded(PathBuf),
    Failed(String),
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Splits a version string into numeric components (`"2026.12.09"` ->
/// `[2026, 12, 9]`, `"v0.1.0"` -> `[0, 1, 0]`). Non-digit suffixes of each
/// component are ignored.
pub fn version_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|part| {
            let digits: String = part
                .chars()
                .take_while(|character| character.is_ascii_digit())
                .collect();
            digits.parse::<u64>().unwrap_or(0)
        })
        .collect()
}

/// Returns `true` when `latest` is a strictly newer version than `current`
/// under component-wise numeric comparison.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let latest_parts = version_parts(latest);
    let current_parts = version_parts(current);
    let len = latest_parts.len().max(current_parts.len());
    for index in 0..len {
        let latest_part = latest_parts.get(index).copied().unwrap_or(0);
        let current_part = current_parts.get(index).copied().unwrap_or(0);
        if latest_part != current_part {
            return latest_part > current_part;
        }
    }
    false
}

/// The version to compare against: the compile-time package version, or the
/// `InstallVersion` recorded by the MSI installer when it is newer (release
/// builds are tagged by date while the package version stays `0.1.0`).
pub fn current_version() -> String {
    let current = CURRENT_VERSION.to_string();
    #[cfg(windows)]
    if let Some(installed) = installed_version()
        && is_newer(&installed, &current)
    {
        return installed;
    }
    current
}

#[cfg(windows)]
fn installed_version() -> Option<String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::{HSTRING, PCWSTR};

    let subkey = HSTRING::from(r"Software\RawSuiteStarStacker");
    let mut hkey = Default::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &subkey, Some(0), KEY_READ, &mut hkey) }.is_err()
    {
        return None;
    }
    let name = HSTRING::from("InstallVersion");
    let mut value_type = REG_SZ;
    let mut byte_count: u32 = 0;
    let size_res = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(name.as_ptr()),
            None,
            Some(&mut value_type),
            None,
            Some(&mut byte_count),
        )
    };
    let result = if size_res.is_ok() && byte_count >= 2 && value_type == REG_SZ {
        let mut bytes = vec![0u8; byte_count as usize];
        let query_res = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                Some(&mut value_type),
                Some(bytes.as_mut_ptr()),
                Some(&mut byte_count),
            )
        };
        if query_res.is_ok() {
            let mut units: Vec<u16> = Vec::new();
            let mut index = 0;
            while index + 1 < bytes.len() {
                let unit = u16::from_le_bytes([bytes[index], bytes[index + 1]]);
                if unit == 0 {
                    break;
                }
                units.push(unit);
                index += 2;
            }
            Some(String::from_utf16_lossy(&units))
        } else {
            None
        }
    } else {
        None
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    html_url: String,
    draft: bool,
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

fn hidden_command(program: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new(program);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new(program)
    }
}

pub fn spawn_check(tx: Sender<UpdateEvent>, repaint: Option<eframe::egui::Context>) {
    std::thread::spawn(move || {
        let _ = tx.send(UpdateEvent::Checking);
        if let Some(ctx) = &repaint {
            ctx.request_repaint();
        }
        match fetch_latest() {
            Ok(release) => {
                if is_newer(&release.version, &current_version()) {
                    let _ = tx.send(UpdateEvent::Available(release));
                } else {
                    let _ = tx.send(UpdateEvent::UpToDate);
                }
            }
            Err(error) => {
                let _ = tx.send(UpdateEvent::Failed(error));
            }
        }
        if let Some(ctx) = &repaint {
            ctx.request_repaint();
        }
    });
}

fn fetch_latest() -> Result<ReleaseInfo, String> {
    match fetch_latest_via_api() {
        Ok(release) => Ok(release),
        Err(api_error) => fetch_latest_via_gh().map_err(|gh_error| {
            format!(
                "Update check failed: {api_error} (GitHub CLI fallback also failed: {gh_error}). \
                 If the releases repository is private, sign in with `gh auth login` or make it public."
            )
        }),
    }
}

fn fetch_latest_via_api() -> Result<ReleaseInfo, String> {
    let url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases?per_page=5");
    let response = ureq::get(&url)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|error| format!("{error}"))?;
    let body = response
        .into_string()
        .map_err(|error| format!("Could not read update response: {error}"))?;
    parse_latest_release(&body)
}

/// Fallback for private repositories: ask the GitHub CLI (already
/// authenticated via `gh auth login`) for the same releases JSON.
fn fetch_latest_via_gh() -> Result<ReleaseInfo, String> {
    let output = hidden_command("gh")
        .args(["api", &format!("repos/{GITHUB_REPO}/releases?per_page=5")])
        .output()
        .map_err(|error| format!("could not run `gh`: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "`gh api` exited with {}",
            output.status
        ));
    }
    let body = String::from_utf8_lossy(&output.stdout);
    parse_latest_release(&body)
}

fn parse_latest_release(body: &str) -> Result<ReleaseInfo, String> {
    let releases: Vec<GhRelease> =
        serde_json::from_str(body).map_err(|error| format!("Could not parse releases: {error}"))?;
    let release = releases
        .iter()
        .find(|candidate| !candidate.draft)
        .ok_or_else(|| "No published releases found.".to_string())?;
    let version = release.tag_name.trim().trim_start_matches('v').to_string();
    let (msi_url, zip_url) = select_release_asset_urls(&release.assets);
    Ok(ReleaseInfo {
        version,
        name: release
            .name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| release.tag_name.clone()),
        page_url: release.html_url.clone(),
        msi_url,
        zip_url,
    })
}

/// Downloads `url` to the temp directory, reporting progress over `tx`.
pub fn spawn_download_with_progress(
    tx: Sender<UpdateEvent>,
    url: String,
    file_name: String,
    repaint: Option<eframe::egui::Context>,
) {
    std::thread::spawn(move || {
        let dest = std::env::temp_dir().join(&file_name);
        let part = std::env::temp_dir().join(format!("{file_name}.part"));
        let agent = ureq::AgentBuilder::new()
            .timeout_read(std::time::Duration::from_secs(60))
            .build();
        let result = (|| -> Result<(), String> {
            let response = agent
                .get(&url)
                .set("User-Agent", USER_AGENT)
                .call()
                .map_err(|error| format!("Download failed: {error}"))?;
            let total: u64 = response
                .header("Content-Length")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let mut reader = response.into_reader();
            let mut file = std::fs::File::create(&part)
                .map_err(|error| format!("Could not create {}: {error}", part.display()))?;
            let mut buffer = [0u8; 64 * 1024];
            let mut downloaded: u64 = 0;
            loop {
                let read = reader
                    .read(&mut buffer)
                    .map_err(|error| format!("Download failed: {error}"))?;
                if read == 0 {
                    break;
                }
                file.write_all(&buffer[..read])
                    .map_err(|error| format!("Could not write download: {error}"))?;
                downloaded += read as u64;
                let _ = tx.send(UpdateEvent::DownloadProgress(downloaded, total));
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
            }
            drop(file);
            if total > 0 && downloaded != total {
                let _ = std::fs::remove_file(&part);
                return Err(format!(
                    "Incomplete download ({downloaded} of {total} bytes)."
                ));
            }
            if dest.exists() {
                let _ = std::fs::remove_file(&dest);
            }
            std::fs::rename(&part, &dest)
                .map_err(|error| format!("Could not finalize {}: {error}", dest.display()))?;
            Ok(())
        })();
        let result = match result {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&part);
                download_via_gh(&url, &dest).map_err(|gh_error| {
                    format!("{error} (GitHub CLI fallback download also failed: {gh_error})")
                })
            }
        };
        match result {
            Ok(()) => {
                let _ = tx.send(UpdateEvent::Downloaded(dest));
            }
            Err(error) => {
                let _ = tx.send(UpdateEvent::Failed(error));
            }
        }
        if let Some(ctx) = &repaint {
            ctx.request_repaint();
        }
    });
}

/// Fallback download through the GitHub CLI for private repositories, where
/// the asset URL itself requires authentication.
fn download_via_gh(url: &str, dest: &Path) -> Result<(), String> {
    let marker = "/releases/download/";
    let pos = url
        .find(marker)
        .ok_or_else(|| "Could not parse asset URL for GitHub CLI download.".to_string())?;
    let rest = &url[pos + marker.len()..];
    let (tag, name) = rest
        .split_once('/')
        .ok_or_else(|| "Could not parse asset URL for GitHub CLI download.".to_string())?;
    let dir = dest
        .parent()
        .map(|parent| parent.to_path_buf())
        .unwrap_or_else(std::env::temp_dir);
    let status = hidden_command("gh")
        .args([
            "release",
            "download",
            tag,
            "--repo",
            GITHUB_REPO,
            "--pattern",
            name,
            "--dir",
            &dir.to_string_lossy(),
            "--clobber",
        ])
        .status()
        .map_err(|error| format!("could not run `gh`: {error}"))?;
    if status.success() && dest.exists() {
        Ok(())
    } else {
        Err(format!("`gh release download` exited with {status}"))
    }
}

/// Launches the downloaded OS installer/package (interactive per-user MSI on
/// Windows, or opens `.dmg`/`.AppImage` via the OS handler on macOS/Linux).
pub fn launch_msi(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("msiexec")
            .arg("/i")
            .arg(path.as_os_str())
            .arg("/passive")
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not launch the installer: {error}"))
    }
    #[cfg(not(windows))]
    {
        open::that(path).map_err(|error| format!("Could not open downloaded update: {error}"))
    }
}

fn select_release_asset_urls(assets: &[GhAsset]) -> (Option<String>, Option<String>) {
    let installer_url = {
        #[cfg(target_os = "windows")]
        {
            assets
                .iter()
                .find(|asset| asset.name.to_ascii_lowercase().ends_with(".msi"))
                .map(|asset| asset.browser_download_url.clone())
        }
        #[cfg(target_os = "macos")]
        {
            assets
                .iter()
                .find(|asset| asset.name.to_ascii_lowercase().ends_with(".dmg"))
                .map(|asset| asset.browser_download_url.clone())
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assets
                .iter()
                .find(|asset| asset.name.to_ascii_lowercase().ends_with(".appimage"))
                .map(|asset| asset.browser_download_url.clone())
        }
    };
    let archive_url = {
        #[cfg(target_os = "windows")]
        {
            assets
                .iter()
                .find(|asset| asset.name.to_ascii_lowercase().ends_with("-win64.zip"))
                .map(|asset| asset.browser_download_url.clone())
        }
        #[cfg(target_os = "macos")]
        {
            assets
                .iter()
                .find(|asset| {
                    let n = asset.name.to_ascii_lowercase();
                    n.contains("macos") && n.ends_with(".tar.gz")
                })
                .map(|asset| asset.browser_download_url.clone())
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            assets
                .iter()
                .find(|asset| {
                    let n = asset.name.to_ascii_lowercase();
                    n.contains("linux") && n.ends_with(".tar.gz")
                })
                .map(|asset| asset.browser_download_url.clone())
        }
    };
    (installer_url, archive_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parts_parses_dates_and_semver() {
        assert_eq!(version_parts("2026.12.09"), vec![2026, 12, 9]);
        assert_eq!(version_parts("v0.1.0"), vec![0, 1, 0]);
        assert_eq!(version_parts("1.2"), vec![1, 2]);
    }

    #[test]
    fn is_newer_compares_componentwise() {
        assert!(is_newer("2026.12.10", "2026.12.09"));
        assert!(is_newer("2027.1.1", "2026.12.31"));
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0.1", "1.0"));
        assert!(!is_newer("2026.12.09", "2026.12.09"));
        assert!(!is_newer("2026.12.09", "2026.12.10"));
        assert!(!is_newer("0.1.0", "2026.12.09"));
    }

    #[test]
    fn select_release_asset_urls_picks_os_appropriate_packages() {
        let assets = vec![
            GhAsset {
                name: "rawsuite-starstacker-v1-win64.zip".to_string(),
                browser_download_url: "https://example.com/win64.zip".to_string(),
            },
            GhAsset {
                name: "rawsuite-starstacker-v1.msi".to_string(),
                browser_download_url: "https://example.com/win.msi".to_string(),
            },
            GhAsset {
                name: "rawsuite-starstacker-v1-macos-arm64.dmg".to_string(),
                browser_download_url: "https://example.com/mac.dmg".to_string(),
            },
            GhAsset {
                name: "rawsuite-starstacker-v1-macos-arm64.tar.gz".to_string(),
                browser_download_url: "https://example.com/mac.tar.gz".to_string(),
            },
            GhAsset {
                name: "rawsuite-starstacker-v1-linux-x64.AppImage".to_string(),
                browser_download_url: "https://example.com/linux.AppImage".to_string(),
            },
            GhAsset {
                name: "rawsuite-starstacker-v1-linux-x64.tar.gz".to_string(),
                browser_download_url: "https://example.com/linux.tar.gz".to_string(),
            },
        ];
        let (installer, archive) = select_release_asset_urls(&assets);
        #[cfg(target_os = "windows")]
        assert_eq!(
            (installer.as_deref(), archive.as_deref()),
            (
                Some("https://example.com/win.msi"),
                Some("https://example.com/win64.zip")
            )
        );
        #[cfg(target_os = "macos")]
        assert_eq!(
            (installer.as_deref(), archive.as_deref()),
            (
                Some("https://example.com/mac.dmg"),
                Some("https://example.com/mac.tar.gz")
            )
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(
            (installer.as_deref(), archive.as_deref()),
            (
                Some("https://example.com/linux.AppImage"),
                Some("https://example.com/linux.tar.gz")
            )
        );
    }

    #[test]
    #[ignore = "hits the network (and needs `gh auth` for private repos)"]
    fn fetch_latest_live() {
        let release = fetch_latest().expect("fetch_latest should find a published release");
        assert!(!release.version.is_empty());
        assert!(release.msi_url.is_some() || release.zip_url.is_some());
    }
}
