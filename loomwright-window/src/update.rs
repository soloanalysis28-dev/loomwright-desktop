//! In-app streaming updates.
//!
//! The page cannot reach GitHub (its content-security policy only allows
//! the loopback service), so the desktop server does the work: check the
//! public GitHub Releases API for soloanalysis28-dev/loomwright-desktop,
//! stream the EXE installer into the app-data `updates` folder with
//! progress and cancel, verify its SHA-256 against the release
//! `checksums.txt`, and only then offer "Restart to update", which
//! launches the verified installer and exits. No token is ever in the
//! app; the repository is public. GitHub links in the UI are fallback.

use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const RELEASES_API: &str =
    "https://api.github.com/repos/soloanalysis28-dev/loomwright-desktop/releases/latest";
pub const RELEASES_PAGE: &str =
    "https://github.com/soloanalysis28-dev/loomwright-desktop/releases";

/// A check must never leave the button hanging: GitHub gets 8 seconds,
/// then a plain error and the fallback link. (Was 30s, fresh TLS each time.)
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(8);
/// A check result is reused for 5 minutes, so the silent startup check
/// makes the first manual click answer at once. "Check again" forces fresh.
pub const CHECK_CACHE_TTL: Duration = Duration::from_secs(300);

pub fn cache_is_fresh(checked_at: Option<Instant>, now: Instant) -> bool {
    checked_at.is_some_and(|at| now.duration_since(at) < CHECK_CACHE_TTL)
}

pub fn current_version() -> &'static str {
    option_env!("LOOMWRIGHT_DISPLAY_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// "v1.6.2" / "1.6.0.9" -> [1,6,2] / [1,6,0,9].
pub fn parse_version(value: &str) -> Option<Vec<u64>> {
    let trimmed = value.trim().trim_start_matches(['v', 'V']);
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() < 2 || parts.len() > 6 {
        return None;
    }
    parts.iter().map(|part| part.parse::<u64>().ok()).collect()
}

/// Missing parts count as zero: 1.6.1 > 1.6.0.9, 1.7 == 1.7.0.0.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    match (parse_version(a), parse_version(b)) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(left), Some(right)) => {
            for index in 0..left.len().max(right.len()) {
                let order = left
                    .get(index)
                    .copied()
                    .unwrap_or(0)
                    .cmp(&right.get(index).copied().unwrap_or(0));
                if order != Ordering::Equal {
                    return order;
                }
            }
            Ordering::Equal
        }
    }
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    pub notes_url: String,
    pub installer_name: String,
    pub installer_url: String,
    pub installer_size: u64,
    pub checksums_url: String,
}

/// Shape a GitHub "latest release" response; only a Loomwright EXE asset
/// served from github.com is accepted, so a stray asset can never be
/// downloaded or launched.
pub fn parse_release(value: &serde_json::Value) -> Result<Release, String> {
    if value.get("draft").and_then(|v| v.as_bool()) == Some(true) {
        return Err("The latest release is still a draft.".into());
    }
    let tag = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or("The release has no version tag.")?;
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if parse_version(&version).is_none() {
        return Err(format!("The release tag {tag} is not a version Loomwright understands."));
    }
    let assets = value
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or("The release has no downloadable files.")?;
    let find = |predicate: &dyn Fn(&str) -> bool| {
        assets.iter().find(|asset| {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            predicate(name) && url.starts_with("https://github.com/")
        })
    };
    let installer = find(&|name: &str| {
        name.starts_with("Loomwright-Setup-") && name.to_ascii_lowercase().ends_with(".exe")
    })
    .ok_or("The release has no Windows installer yet.")?;
    let checksums = find(&|name: &str| name == "checksums.txt");
    Ok(Release {
        version,
        notes_url: value
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or(RELEASES_PAGE)
            .to_string(),
        installer_name: installer["name"].as_str().unwrap_or_default().to_string(),
        installer_url: installer["browser_download_url"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        installer_size: installer
            .get("size")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        checksums_url: checksums
            .and_then(|asset| asset["browser_download_url"].as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

/// checksums.txt lines: "<sha256>  Loomwright-Setup-1.6.2.exe".
pub fn checksum_for(text: &str, file_name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut parts = line.trim().splitn(2, char::is_whitespace);
        let hash = parts.next()?.trim();
        let name = parts.next()?.trim().trim_start_matches('*').trim();
        if name == file_name
            && hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            Some(hash.to_ascii_lowercase())
        } else {
            None
        }
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[derive(Clone)]
pub struct UpdateState {
    pub phase: String, // idle|checking|up-to-date|available|downloading|verifying|ready|error
    pub latest: Option<String>,
    pub notes_url: Option<String>,
    pub installer_size: u64,
    pub downloaded: u64,
    pub error: Option<String>,
    pub installer: Option<PathBuf>,
    pub cancel: Arc<AtomicBool>,
    pub cached_release: Option<Release>,
    pub checked_at: Option<Instant>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            phase: "idle".into(),
            latest: None,
            notes_url: None,
            installer_size: 0,
            downloaded: 0,
            error: None,
            installer: None,
            cancel: Arc::new(AtomicBool::new(false)),
            cached_release: None,
            checked_at: None,
        }
    }
}

impl UpdateState {
    pub fn to_json(&self) -> serde_json::Value {
        let percent = if self.installer_size > 0 {
            ((self.downloaded as f64 / self.installer_size as f64) * 100.0).min(100.0)
        } else if self.phase == "ready" {
            100.0
        } else {
            0.0
        };
        serde_json::json!({
            "phase": self.phase,
            "current": current_version(),
            "latest": self.latest,
            "notesUrl": self.notes_url,
            "installerSize": self.installer_size,
            "downloaded": self.downloaded,
            "percent": (percent * 10.0).round() / 10.0,
            "error": self.error,
            "releasesPage": RELEASES_PAGE,
        })
    }
}

pub type SharedUpdate = Arc<Mutex<UpdateState>>;

/// One shared client for every update request, so the connection and TLS
/// session to GitHub are reused instead of rebuilt on every click
/// (native-tls client construction also reloads the Windows cert store).
fn client() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .user_agent(format!("Loomwright/{}", current_version()))
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(30))
                .pool_idle_timeout(Duration::from_secs(120))
                .build()
                .map_err(|error| format!("Could not start the update check: {error}"))
        })
        .as_ref()
        .map_err(|error| error.clone())
}

fn fetch_latest() -> Result<Release, String> {
    let response = client()?
        .get(RELEASES_API)
        .timeout(CHECK_TIMEOUT)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|_| {
            "Could not reach GitHub to check for updates. Check your connection and try again."
                .to_string()
        })?;
    match response.status().as_u16() {
        200 => {}
        403 | 429 => {
            return Err(
                "GitHub asked Loomwright to slow down its update checks. Try again in a little while."
                    .into(),
            )
        }
        404 => return Err("No published Loomwright release was found on GitHub yet.".into()),
        status => return Err(format!("GitHub answered the update check with error {status}.")),
    }
    let value: serde_json::Value = response
        .json()
        .map_err(|_| "GitHub's update answer could not be read.".to_string())?;
    parse_release(&value)
}

fn apply_release(guard: &mut UpdateState, release: Release) {
    guard.latest = Some(release.version.clone());
    guard.notes_url = Some(release.notes_url.clone());
    guard.installer_size = release.installer_size;
    guard.phase = if compare_versions(&release.version, current_version()) == Ordering::Greater {
        "available".into()
    } else {
        "up-to-date".into()
    };
    guard.cached_release = Some(release);
    guard.checked_at = Some(Instant::now());
    guard.error = None;
}

/// Check only; never downloads. Returns at once: a fresh cached result
/// answers immediately, otherwise the GitHub call runs in the background
/// and the page polls /api/update/status. Safe to call silently at startup.
pub fn check(state: &SharedUpdate, force: bool, silent: bool) {
    {
        let mut guard = state.lock().unwrap();
        if ["downloading", "verifying", "checking"].contains(&guard.phase.as_str()) {
            return;
        }
        if !force && cache_is_fresh(guard.checked_at, Instant::now()) {
            if let Some(release) = guard.cached_release.clone() {
                let checked_at = guard.checked_at;
                apply_release(&mut guard, release);
                guard.checked_at = checked_at; // reuse does not extend the cache
                return;
            }
        }
        guard.phase = "checking".into();
        guard.error = None;
    }
    let state = state.clone();
    std::thread::spawn(move || match fetch_latest() {
        Ok(release) => apply_release(&mut state.lock().unwrap(), release),
        Err(error) => {
            let mut guard = state.lock().unwrap();
            if silent && guard.cached_release.is_none() {
                guard.phase = "idle".into(); // startup check stays quiet
            } else {
                guard.phase = "error".into();
                guard.error = Some(error);
            }
        }
    });
}

fn clean_old_downloads(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".part") || (name.starts_with("loomwright-setup-") && name.ends_with(".exe")) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn set_error(state: &SharedUpdate, message: String) {
    let mut guard = state.lock().unwrap();
    guard.phase = "error".into();
    guard.error = Some(message);
    guard.installer = None;
}

/// Stream the installer in a background thread with progress + cancel,
/// verify the checksum, and only then mark it ready to install.
pub fn start_download(state: SharedUpdate, data_dir: PathBuf) {
    {
        let mut guard = state.lock().unwrap();
        if guard.phase == "downloading" || guard.phase == "verifying" {
            return;
        }
        guard.phase = "downloading".into();
        guard.downloaded = 0;
        guard.error = None;
        guard.installer = None;
        guard.cancel.store(false, AtomicOrdering::SeqCst);
    }
    std::thread::spawn(move || {
        // Reuse the release the check already found; re-asking GitHub here
        // left the progress bar sitting at 0% for seconds. The checksum
        // verification below still guards what gets installed.
        let cached = state.lock().unwrap().cached_release.clone();
        let release = match cached {
            Some(release) => release,
            None => match fetch_latest() {
                Ok(release) => release,
                Err(error) => return set_error(&state, error),
            },
        };
        if compare_versions(&release.version, current_version()) != Ordering::Greater {
            let mut guard = state.lock().unwrap();
            guard.phase = "up-to-date".into();
            guard.latest = Some(release.version);
            return;
        }
        if release.checksums_url.is_empty() {
            return set_error(
                &state,
                "That release has no checksum file, so Loomwright will not install it automatically. Use the GitHub fallback link instead.".into(),
            );
        }
        let dir = data_dir.join("updates");
        if fs::create_dir_all(&dir).is_err() {
            return set_error(&state, "Loomwright could not create its updates folder.".into());
        }
        clean_old_downloads(&dir);
        let part_path = dir.join(format!("{}.part", release.installer_name));
        let final_path = dir.join(&release.installer_name);
        {
            let mut guard = state.lock().unwrap();
            guard.latest = Some(release.version.clone());
            guard.notes_url = Some(release.notes_url.clone());
            guard.installer_size = release.installer_size;
        }
        let cancel = state.lock().unwrap().cancel.clone();
        let download = (|| -> Result<(), String> {
            let mut response = client()?
                .get(&release.installer_url)
                .timeout(Duration::from_secs(600))
                .send()
                .map_err(|_| "The update download could not start. Check your connection.".to_string())?;
            if !response.status().is_success() {
                return Err(format!(
                    "GitHub answered the update download with error {}.",
                    response.status().as_u16()
                ));
            }
            if let Some(total) = response.content_length() {
                state.lock().unwrap().installer_size = total;
            }
            let mut file = fs::File::create(&part_path)
                .map_err(|_| "Loomwright could not write the update download.".to_string())?;
            let mut buffer = [0u8; 64 * 1024];
            let mut downloaded: u64 = 0;
            loop {
                if cancel.load(AtomicOrdering::SeqCst) {
                    drop(file);
                    let _ = fs::remove_file(&part_path);
                    let mut guard = state.lock().unwrap();
                    guard.phase = "available".into();
                    guard.downloaded = 0;
                    guard.error = Some("Download cancelled. Nothing was installed.".into());
                    return Ok(());
                }
                let read = response
                    .read(&mut buffer)
                    .map_err(|_| "The update download was interrupted. Try again.".to_string())?;
                if read == 0 {
                    break;
                }
                file.write_all(&buffer[..read])
                    .map_err(|_| "Loomwright could not write the update download.".to_string())?;
                downloaded += read as u64;
                state.lock().unwrap().downloaded = downloaded;
            }
            file.sync_all().ok();
            Ok(())
        })();
        if let Err(error) = download {
            let _ = fs::remove_file(&part_path);
            return set_error(&state, error);
        }
        if state.lock().unwrap().phase != "downloading" {
            return; // cancelled above
        }
        state.lock().unwrap().phase = "verifying".into();
        let verify = (|| -> Result<(), String> {
            let text = client()?
                .get(&release.checksums_url)
                .send()
                .and_then(|response| response.text())
                .map_err(|_| "Could not fetch the release checksum to verify the download.".to_string())?;
            let expected = checksum_for(&text, &release.installer_name).ok_or(
                "The release checksum file does not list this installer, so it will not be installed.",
            )?;
            let actual = sha256_file(&part_path)
                .map_err(|_| "Could not read the downloaded installer to verify it.".to_string())?;
            if actual != expected {
                return Err(
                    "The downloaded installer did not match its checksum, so it was deleted. Try the download again, or use the GitHub fallback link."
                        .into(),
                );
            }
            fs::rename(&part_path, &final_path)
                .map_err(|_| "Could not finish preparing the verified installer.".to_string())
        })();
        match verify {
            Ok(()) => {
                let mut guard = state.lock().unwrap();
                guard.phase = "ready".into();
                guard.installer = Some(final_path);
                guard.error = None;
            }
            Err(error) => {
                let _ = fs::remove_file(&part_path);
                set_error(&state, error);
            }
        }
    });
}

pub fn cancel_download(state: &SharedUpdate) {
    state
        .lock()
        .unwrap()
        .cancel
        .store(true, AtomicOrdering::SeqCst);
}

/// Launch the verified installer and exit so it can replace the app.
/// The frontend flushes autosave before calling this.
pub fn install(state: &SharedUpdate) -> Result<(), String> {
    let installer = {
        let guard = state.lock().unwrap();
        if guard.phase != "ready" {
            return Err("No verified update is ready to install yet.".into());
        }
        guard
            .installer
            .clone()
            .ok_or("No verified update is ready to install yet.")?
    };
    if !installer.is_file() {
        return Err("The verified installer is no longer on disk. Download it again.".into());
    }
    std::process::Command::new(&installer)
        .spawn()
        .map_err(|error| format!("Could not start the installer: {error}"))?;
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(700));
        std::process::exit(0);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare_handles_the_loomwright_scheme() {
        assert_eq!(compare_versions("1.6.1", "1.6.0.9"), Ordering::Greater);
        assert_eq!(compare_versions("1.6.2", "1.6.1"), Ordering::Greater);
        assert_eq!(compare_versions("1.7", "1.6.9"), Ordering::Greater);
        assert_eq!(compare_versions("1.7", "1.7.0.0"), Ordering::Equal);
        assert_eq!(compare_versions("v1.6.2", "1.6.2"), Ordering::Equal);
        assert_eq!(compare_versions("1.6.0.9", "1.6.1"), Ordering::Less);
        assert_eq!(parse_version("banana"), None);
    }

    #[test]
    fn release_fixture_parses_to_exe_plus_checksums() {
        let value = serde_json::json!({
            "tag_name": "v1.6.2", "draft": false,
            "html_url": "https://github.com/soloanalysis28-dev/loomwright-desktop/releases/tag/v1.6.2",
            "assets": [
                {"name": "Loomwright-Setup-1.6.2.msi", "size": 8200000,
                 "browser_download_url": "https://github.com/soloanalysis28-dev/loomwright-desktop/releases/download/v1.6.2/Loomwright-Setup-1.6.2.msi"},
                {"name": "Loomwright-Setup-1.6.2.exe", "size": 8000000,
                 "browser_download_url": "https://github.com/soloanalysis28-dev/loomwright-desktop/releases/download/v1.6.2/Loomwright-Setup-1.6.2.exe"},
                {"name": "checksums.txt", "size": 180,
                 "browser_download_url": "https://github.com/soloanalysis28-dev/loomwright-desktop/releases/download/v1.6.2/checksums.txt"}
            ]
        });
        let release = parse_release(&value).unwrap();
        assert_eq!(release.version, "1.6.2");
        assert_eq!(release.installer_name, "Loomwright-Setup-1.6.2.exe");
        assert!(release.checksums_url.ends_with("checksums.txt"));
        let mut draft = value.clone();
        draft["draft"] = serde_json::json!(true);
        assert!(parse_release(&draft).is_err());
    }

    #[test]
    fn check_cache_is_fresh_only_inside_the_ttl() {
        let now = Instant::now();
        assert!(!cache_is_fresh(None, now));
        assert!(cache_is_fresh(Some(now), now));
        assert!(cache_is_fresh(
            Some(now - CHECK_CACHE_TTL + Duration::from_secs(1)),
            now
        ));
        assert!(!cache_is_fresh(Some(now - CHECK_CACHE_TTL), now));
        assert!(CHECK_TIMEOUT <= Duration::from_secs(8));
    }

    #[test]
    fn fresh_cached_check_answers_without_the_network() {
        let state: SharedUpdate = Arc::new(Mutex::new(UpdateState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.cached_release = Some(Release {
                version: "99.0.0".into(),
                notes_url: RELEASES_PAGE.into(),
                installer_name: "Loomwright-Setup-99.0.0.exe".into(),
                installer_url: "https://github.com/example.exe".into(),
                installer_size: 1,
                checksums_url: "https://github.com/checksums.txt".into(),
            });
            guard.checked_at = Some(Instant::now());
        }
        let started = Instant::now();
        check(&state, false, false);
        assert!(started.elapsed() < Duration::from_millis(500));
        let guard = state.lock().unwrap();
        assert_eq!(guard.phase, "available");
        assert_eq!(guard.latest.as_deref(), Some("99.0.0"));
    }

    #[test]
    fn checksum_lookup_and_hash_vector() {
        let hash = "a".repeat(64);
        let text = format!("{}  Loomwright-Setup-1.6.2.msi\n{hash} *Loomwright-Setup-1.6.2.exe\n", "b".repeat(64));
        assert_eq!(
            checksum_for(&text, "Loomwright-Setup-1.6.2.exe").as_deref(),
            Some(hash.as_str())
        );
        assert_eq!(checksum_for(&text, "missing.exe"), None);
        // SHA-256("abc") known vector.
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
