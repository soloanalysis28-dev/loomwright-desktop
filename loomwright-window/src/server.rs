//! A tiny loopback server: static assets plus the JSON endpoints the
//! web application expects (`/api/app-status`, `/api/sync`, `/api/git/*`,
//! `/api/veritas/*`, `/api/focus`).
//!
//! Data-safety rules for `shared.json` (the shared project snapshot):
//! - writes are atomic (temp file in the same folder, fsync, rename over),
//!   so a crash or power cut mid-save leaves either the old or the new
//!   complete file, never a half-written one;
//! - before the first save of a session (and at most hourly after that) the
//!   previous file is copied into a `backups` folder; the newest ten dated
//!   backups are kept;
//! - a damaged `shared.json` is never overwritten: it is moved aside with a
//!   timestamp, the newest readable backup is restored when one exists, and
//!   a warning is surfaced to the user through `/api/app-status`;
//! - write failures are returned to the caller as errors, never swallowed.
//!
//! Loopback hardening: requests must carry a loopback `Host`, a loopback
//! `Origin` when one is present, and API requests must carry the custom
//! `X-Loomwright: 1` header (which a cross-origin web page cannot set
//! without a CORS preflight this server never grants). Bodies are size
//! capped. This stops web pages and casual local callers driving the API;
//! other programs running as the same user can still reach the port — that
//! is an operating-system limit, not something this server can prevent.

use crate::assets::{mime, WEB};
use crate::update::{self, SharedUpdate, UpdateState};
use crate::veritas::Veritas;
use ollama_rs::Ollama;
use serde::Deserialize;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const PORT: u16 = 47832;
/// Generous cap for the shared snapshot: a ~205,000-word manuscript is a
/// few MB of HTML, each project's cover art is capped at ~3 MB of data URL
/// by the frontend, and writers keep several projects. 64 MiB leaves ample
/// headroom while still bounding memory use.
const MAX_SYNC_BODY: usize = 64 * 1024 * 1024;
/// Veritas prompts are capped at 20,000 chars and context at 100,000 chars
/// in `generate_veritas_response`; 2 MiB covers worst-case UTF-8 plus JSON
/// escaping of both.
const MAX_VERITAS_BODY: usize = 2 * 1024 * 1024;
const MAX_API_BODY: usize = 64 * 1024;
const MAX_BACKUPS: usize = 10;
const BACKUP_INTERVAL_SECS: u64 = 3600;

struct Store {
    revision: u64,
    record: Option<serde_json::Value>,
    path: PathBuf,
    /// User-visible warning (damaged file restored, backup failed, ...),
    /// reported through `/api/app-status` and shown as a banner.
    warning: Option<String>,
    /// True when a damaged file could not be moved aside; saves are refused
    /// rather than destroying the only copy of whatever is in it.
    write_blocked: bool,
    last_backup_epoch: Option<u64>,
}

struct Shared {
    store: Mutex<Store>,
    focus: Arc<dyn Fn() + Send + Sync>,
    update: SharedUpdate,
}

pub struct Server {
    pub port: u16,
    #[allow(dead_code)]
    shared: Arc<Shared>,
}

impl Server {
    /// Bind first, then load data: a second launch must fail on the bind
    /// before it touches `shared.json` in any way.
    pub fn start(focus: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", PORT))?;
        let store = load_store(data_dir().join("shared.json"));
        if let Some(warning) = &store.warning {
            eprintln!("Loomwright data warning: {warning}");
        }
        let shared = Arc::new(Shared {
            store: Mutex::new(store),
            focus,
            update: Arc::new(Mutex::new(UpdateState::default())),
        });
        let worker = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let shared = worker.clone();
                        std::thread::spawn(move || {
                            let _ = handle(stream, shared);
                        });
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port: PORT,
            shared,
        })
    }
}

/// Ask an already-running Loomwright to bring its window to the front.
/// Returns true only when the running instance proves it is Loomwright by
/// returning the focus marker; an older version or an unrelated program
/// holding the port returns false.
pub fn request_existing_instance_focus() -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], PORT));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(700)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(700)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(700)));
    let request = format!(
        "POST /api/focus HTTP/1.1\r\nHost: 127.0.0.1:{PORT}\r\nX-Loomwright: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    if stream.read_to_string(&mut response).is_err() {
        return false;
    }
    response.contains("\"app\":\"loomwright\"") && response.contains("\"focused\":true")
}

pub fn data_dir() -> PathBuf {
    let root = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Loomwright");
    let _ = fs::create_dir_all(&root);
    root
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `YYYYMMDD-HHMMSS` in UTC, computed without a date crate.
fn timestamp_label(epoch: u64) -> String {
    let days = (epoch / 86_400) as i64;
    let secs = epoch % 86_400;
    // Civil-from-days algorithm (Howard Hinnant), epoch 1970-01-01.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn backups_dir(path: &Path) -> PathBuf {
    path.parent()
        .map(|parent| parent.join("backups"))
        .unwrap_or_else(|| PathBuf::from("backups"))
}

fn unique_path(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match file_name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), format!(".{ext}")),
        None => (file_name.to_string(), String::new()),
    };
    for n in 2.. {
        let candidate = dir.join(format!("{stem}-{n}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

/// Write `bytes` to `path` atomically: temp file in the same folder,
/// fsync, then rename over the destination.
fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "shared.json".to_string());
    let temp = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        #[cfg(unix)]
        {
            if let Ok(dir_file) = fs::File::open(dir) {
                let _ = dir_file.sync_all();
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn list_backups(path: &Path) -> Vec<PathBuf> {
    let dir = backups_dir(path);
    let mut backups: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .filter(|p| {
                    p.file_name()
                        .map(|n| {
                            let n = n.to_string_lossy();
                            n.starts_with("shared-") && n.ends_with(".json")
                        })
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    backups.sort();
    backups
}

fn rotate_backups(path: &Path) -> std::io::Result<()> {
    let backups = list_backups(path);
    if backups.len() > MAX_BACKUPS {
        for old in &backups[..backups.len() - MAX_BACKUPS] {
            fs::remove_file(old)?;
        }
    }
    Ok(())
}

/// Copy the current `shared.json` into the backups folder (dated name),
/// then keep only the newest `MAX_BACKUPS`. No file yet = nothing to back
/// up, which is not an error.
fn write_backup(path: &Path, epoch: u64) -> std::io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let dir = backups_dir(path);
    fs::create_dir_all(&dir)?;
    let dest = unique_path(&dir, &format!("shared-{}.json", timestamp_label(epoch)));
    fs::copy(path, &dest)?;
    if let Ok(file) = fs::File::open(&dest) {
        let _ = file.sync_all();
    }
    rotate_backups(path)?;
    Ok(Some(dest))
}

/// Persist a snapshot. Returns a backup warning when the save itself
/// succeeded but the dated backup did not; the save error itself is
/// returned as `Err` and nothing in memory has been changed by then.
fn persist_snapshot(store: &mut Store, snapshot: &serde_json::Value) -> std::io::Result<Option<String>> {
    if store.write_blocked {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the damaged library file could not be moved aside, so Loomwright will not overwrite it",
        ));
    }
    let bytes = snapshot.to_string();
    let epoch = now_epoch();
    let backup_due = store
        .last_backup_epoch
        .map(|last| epoch.saturating_sub(last) >= BACKUP_INTERVAL_SECS)
        .unwrap_or(true);
    let mut warning = None;
    if backup_due && store.path.exists() {
        match write_backup(&store.path, epoch) {
            Ok(_) => store.last_backup_epoch = Some(epoch),
            Err(error) => {
                warning = Some(format!(
                    "Your work was saved, but the automatic backup could not be written ({error}). Export a copy from Finalise to be safe."
                ));
            }
        }
    }
    atomic_write(&store.path, bytes.as_bytes())?;
    Ok(warning)
}

fn parse_snapshot(raw: &str) -> Option<(u64, Option<serde_json::Value>)> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    if !value.is_object() {
        return None;
    }
    let revision = value.get("revision").and_then(|v| v.as_u64()).unwrap_or(0);
    let record = value
        .get("record")
        .cloned()
        .and_then(|rec| if rec.is_null() { None } else { purge_demo_data(rec) });
    Some((revision, record))
}

fn newest_good_backup(path: &Path) -> Option<(u64, Option<serde_json::Value>, String)> {
    let mut candidates = list_backups(path);
    candidates.reverse();
    // Legacy single backup written by older versions.
    candidates.push(path.with_extension("json.bak"));
    for candidate in candidates {
        if let Ok(raw) = fs::read_to_string(&candidate) {
            if let Some((revision, record)) = parse_snapshot(&raw) {
                let name = candidate
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                return Some((revision, record, name));
            }
        }
    }
    None
}

/// Load the store from disk, applying the data-safety rules in the module
/// docs. Never destroys an unreadable file.
fn load_store(path: PathBuf) -> Store {
    let mut store = Store {
        revision: 0,
        record: None,
        path,
        warning: None,
        write_blocked: false,
        last_backup_epoch: None,
    };

    let raw = match fs::read_to_string(&store.path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Fresh install: seed an explicit empty snapshot so the web
            // layer never inherits demo or stale data.
            let snapshot = serde_json::json!({ "revision": 0, "record": null });
            if let Err(error) = persist_snapshot(&mut store, &snapshot) {
                store.warning = Some(format!(
                    "Loomwright could not create its library file ({error}). Your work will be kept in the app profile only — export a copy from Finalise."
                ));
            }
            return store;
        }
        Err(error) => {
            // Unreadable for another reason: treat like damage below, but
            // the quarantine rename will likely fail too, which blocks
            // writes instead of overwriting.
            eprintln!("Loomwright could not read {}: {error}", store.path.display());
            String::new()
        }
    };

    if let Some((revision, record)) = parse_snapshot(&raw) {
        store.revision = revision;
        store.record = record;
        // If demo purging changed what is on disk, persist the cleaned
        // snapshot (with a dated backup of the previous file first).
        let cleaned = serde_json::json!({
            "revision": store.revision,
            "record": store.record,
        });
        if cleaned.to_string() != raw {
            match persist_snapshot(&mut store, &cleaned) {
                Ok(warning) => store.warning = warning,
                Err(error) => {
                    store.warning = Some(format!(
                        "Loomwright cleaned up old demo data but could not save the result ({error}). Your projects are loaded; export a copy from Finalise to be safe."
                    ));
                }
            }
        }
        return store;
    }

    // Damaged file: move it aside untouched, then restore the newest
    // readable backup if there is one.
    let dir = store
        .path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let quarantine = unique_path(
        &dir,
        &format!("shared.corrupt-{}.json", timestamp_label(now_epoch())),
    );
    let quarantine_name = quarantine
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Err(error) = fs::rename(&store.path, &quarantine) {
        store.write_blocked = true;
        store.warning = Some(format!(
            "Your saved library file is damaged and could not be moved aside ({error}), so Loomwright has not touched it and saving is paused. Your work may still be in the app profile — export a copy from Finalise, then move shared.json out of the Loomwright data folder and restart."
        ));
        return store;
    }

    match newest_good_backup(&store.path) {
        Some((revision, record, backup_name)) => {
            store.revision = revision;
            store.record = record;
            let snapshot = serde_json::json!({
                "revision": store.revision,
                "record": store.record,
            });
            let mut warning = format!(
                "Your saved library file was damaged, so Loomwright restored the automatic backup {backup_name}. The damaged file was kept as {quarantine_name} and nothing was deleted. Check your most recent writing — anything saved after that backup may need re-typing."
            );
            if let Err(error) = persist_snapshot(&mut store, &snapshot) {
                warning.push_str(&format!(
                    " The restored library could not be written back to disk ({error}); export a copy from Finalise now."
                ));
            }
            store.warning = Some(warning);
        }
        None => {
            let snapshot = serde_json::json!({ "revision": 0, "record": null });
            let mut warning = format!(
                "Your saved library file was damaged and no readable automatic backup was found, so Loomwright started with an empty shared library. The damaged file was kept as {quarantine_name} and nothing was deleted. Your projects may still be in the app profile — check the library, and export a copy from Finalise."
            );
            if let Err(error) = persist_snapshot(&mut store, &snapshot) {
                warning.push_str(&format!(
                    " The new library file could not be written ({error})."
                ));
            }
            store.warning = Some(warning);
        }
    }
    store
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

/// Loopback hardening checks. Returns `(status, message)` on rejection.
fn validate_request(path: &str, headers: &[(String, String)]) -> Result<(), (String, String)> {
    let allowed_hosts = [
        format!("127.0.0.1:{PORT}"),
        format!("localhost:{PORT}"),
    ];
    match header(headers, "host") {
        Some(host) if allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) => {}
        Some(_) => {
            return Err((
                "403 Forbidden".into(),
                "This service only answers to Loomwright on this device.".into(),
            ))
        }
        None if path.starts_with("/api/") => {
            return Err((
                "403 Forbidden".into(),
                "This service only answers to Loomwright on this device.".into(),
            ))
        }
        None => {}
    }
    if let Some(origin) = header(headers, "origin") {
        let allowed_origins = [
            format!("http://127.0.0.1:{PORT}"),
            format!("http://localhost:{PORT}"),
        ];
        if !allowed_origins.iter().any(|o| o.eq_ignore_ascii_case(origin)) {
            return Err((
                "403 Forbidden".into(),
                "This service only answers to Loomwright on this device.".into(),
            ));
        }
    }
    if path.starts_with("/api/") && header(headers, "x-loomwright") != Some("1") {
        return Err((
            "403 Forbidden".into(),
            "This service only answers to Loomwright on this device.".into(),
        ));
    }
    Ok(())
}

fn body_cap(path: &str) -> usize {
    match path {
        "/api/sync" => MAX_SYNC_BODY,
        "/api/veritas/generate" => MAX_VERITAS_BODY,
        _ => MAX_API_BODY,
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    payload: &[u8],
) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

fn handle(mut stream: TcpStream, shared: Arc<Shared>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end;
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_headers_end(&buffer) {
            header_end = position;
            break;
        }
        if buffer.len() > 64 * 1024 {
            return write_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                "application/json",
                br#"{"error":"Request headers are too large."}"#,
            );
        }
    }

    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        })
        .collect();

    let path = target.split(['?', '#']).next().unwrap_or("/").to_string();
    let path = percent_decode(&path);

    if let Err((status, message)) = validate_request(&path, &headers) {
        let payload = serde_json::json!({ "error": message }).to_string();
        return write_response(&mut stream, &status, "application/json", payload.as_bytes());
    }
    if header(&headers, "transfer-encoding").is_some() {
        return write_response(
            &mut stream,
            "400 Bad Request",
            "application/json",
            br#"{"error":"Chunked requests are not supported."}"#,
        );
    }
    let content_length: usize = header(&headers, "content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    if content_length > body_cap(&path) {
        let payload = serde_json::json!({
            "error": "That save is too large for Loomwright to accept. Export a copy from Finalise and check for very large cover images."
        })
        .to_string();
        return write_response(
            &mut stream,
            "413 Payload Too Large",
            "application/json",
            payload.as_bytes(),
        );
    }

    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);

    let (status, content_type, payload) = route(&method, &path, &body, &shared);
    write_response(&mut stream, &status, &content_type, &payload)
}

fn route(
    method: &str,
    path: &str,
    body: &[u8],
    shared: &Arc<Shared>,
) -> (String, String, Vec<u8>) {
    match (method, path) {
        ("POST", "/api/focus") => {
            (shared.focus)();
            json_response(
                "200 OK",
                serde_json::json!({ "app": "loomwright", "focused": true }),
            )
        }
        ("GET", "/api/veritas/status") => match veritas_models() {
            Ok(models) => json_response(
                "200 OK",
                serde_json::json!({ "connected": true, "models": models }),
            ),
            Err(error) => json_response(
                "503 Service Unavailable",
                serde_json::json!({ "connected": false, "error": error }),
            ),
        },
        ("POST", "/api/veritas/generate") => match generate_veritas_response(body) {
            Ok(response) => json_response("200 OK", serde_json::json!({ "response": response })),
            Err((status, error)) => json_response(&status, serde_json::json!({ "error": error })),
        },
        ("GET", "/api/app-status") => {
            let version = option_env!("LOOMWRIGHT_DISPLAY_VERSION")
                .unwrap_or(env!("CARGO_PKG_VERSION"));
            let warning = shared
                .store
                .lock()
                .map(|store| store.warning.clone())
                .unwrap_or(None);
            json_response(
                "200 OK",
                serde_json::json!({
                    "name": "loomwright",
                    "version": version,
                    "warning": warning,
                }),
            )
        }
        ("GET", "/api/update/status") => {
            json_response("200 OK", shared.update.lock().unwrap().to_json())
        }
        ("POST", "/api/update/check") => {
            let flags = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
            let flag = |name: &str| {
                flags.get(name).and_then(|v| v.as_bool()).unwrap_or(false)
            };
            update::check(&shared.update, flag("force"), flag("silent"));
            json_response("200 OK", shared.update.lock().unwrap().to_json())
        }
        ("POST", "/api/update/download") => {
            update::start_download(shared.update.clone(), data_dir());
            json_response("200 OK", shared.update.lock().unwrap().to_json())
        }
        ("POST", "/api/update/cancel") => {
            update::cancel_download(&shared.update);
            json_response("200 OK", shared.update.lock().unwrap().to_json())
        }
        ("POST", "/api/update/install") => match update::install(&shared.update) {
            Ok(()) => json_response(
                "200 OK",
                serde_json::json!({ "installing": true }),
            ),
            Err(error) => json_response(
                "409 Conflict",
                serde_json::json!({ "error": error }),
            ),
        },
        ("GET", "/api/sync") => {
            let store = shared.store.lock().unwrap();
            let value = serde_json::json!({
                "revision": store.revision,
                "record": store.record,
            });
            ("200 OK".into(), "application/json".into(), value.to_string().into_bytes())
        }
        ("PUT", "/api/sync") => match serde_json::from_slice::<serde_json::Value>(body) {
            Ok(value) => {
                let expected = value
                    .get("expectedRevision")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(u64::MAX);
                let mut store = shared.store.lock().unwrap();
                if expected != store.revision {
                    let value = serde_json::json!({
                        "revision": store.revision,
                        "record": store.record,
                    });
                    return ("409 Conflict".into(), "application/json".into(), value.to_string().into_bytes());
                }
                let record = value.get("record").cloned().unwrap_or(serde_json::Value::Null);
                let next_revision = store.revision + 1;
                let snapshot = serde_json::json!({
                    "revision": next_revision,
                    "record": record,
                });
                // Persist first; only a save that reached disk counts.
                match persist_snapshot(&mut store, &snapshot) {
                    Ok(backup_warning) => {
                        store.revision = next_revision;
                        store.record = snapshot.get("record").cloned();
                        if backup_warning.is_some() {
                            store.warning = backup_warning.clone();
                        }
                        let mut response = snapshot;
                        if let Some(warning) = backup_warning {
                            response["backupWarning"] = serde_json::json!(warning);
                        }
                        ("200 OK".into(), "application/json".into(), response.to_string().into_bytes())
                    }
                    Err(error) => {
                        eprintln!("Loomwright save failed: {error}");
                        json_response(
                            "500 Internal Server Error",
                            serde_json::json!({
                                "error": format!("Your work could not be saved to disk ({error}). It is still in the app — export a copy from Finalise, then try saving again.")
                            }),
                        )
                    }
                }
            }
            Err(_) => (
                "400 Bad Request".into(),
                "application/json".into(),
                br#"{"error":"Invalid project record."}"#.to_vec(),
            ),
        },
        _ => {
            let relative = path.trim_start_matches('/');
            let relative = if relative.is_empty() { "index.html" } else { relative };
            if let Some(file) = WEB.get_file(relative) {
                return ("200 OK".into(), mime(relative).into(), file.contents().to_vec());
            }
            // Single-page navigation: unknown paths fall back to the shell.
            if !relative.contains('.') {
                if let Some(index) = WEB.get_file("index.html") {
                    return ("200 OK".into(), "text/html; charset=utf-8".into(), index.contents().to_vec());
                }
            }
            ("404 Not Found".into(), "text/plain".into(), b"Not found".to_vec())
        }
    }
}

#[derive(Deserialize)]
struct VeritasRequest {
    model: String,
    prompt: String,
    #[serde(default)]
    context: String,
    #[serde(default = "default_veritas_view")]
    view: String,
}

fn default_veritas_view() -> String {
    "write".into()
}

#[derive(serde::Serialize)]
struct VeritasModel {
    name: String,
    size: u64,
    offline: bool,
}

fn list_ollama_models(
    runtime: &tokio::runtime::Runtime,
) -> Result<Vec<ollama_rs::models::LocalModel>, String> {
    runtime
        .block_on(Ollama::default().list_local_models())
        .map_err(|error| ollama_error_detail(&error))
}

/// Ollama is not answering. Start it if it is installed, wait for it to
/// come up, and retry once. Every failure path is a plain message: no
/// silent failure, no raw error dump.
fn recover_ollama(
    runtime: &tokio::runtime::Runtime,
) -> Result<Vec<ollama_rs::models::LocalModel>, String> {
    use crate::veritas::autostart::{attempt_start, StartAttempt};
    let wait = match attempt_start() {
        StartAttempt::NotInstalled => {
            return Err(
                "Veritas needs Ollama, which is not installed on this computer yet. \
                 Install it once from https://ollama.com/download, add a model, then \
                 refresh Veritas status. The rest of Loomwright works without it."
                    .to_string(),
            );
        }
        StartAttempt::SpawnFailed => {
            return Err(
                "Loomwright found Ollama but could not start it. Open Ollama once \
                 yourself, then refresh Veritas status."
                    .to_string(),
            );
        }
        StartAttempt::Spawned => Duration::from_secs(15),
        // A start attempt is already in flight; give it a shorter grace
        // period instead of spawning another copy.
        StartAttempt::CoolingDown => Duration::from_secs(5),
    };
    let deadline = std::time::Instant::now() + wait;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(models) = list_ollama_models(runtime) {
            return Ok(models);
        }
        if std::time::Instant::now() >= deadline {
            return Err(
                "Loomwright tried to start Ollama, but it did not come up. Open \
                 Ollama once yourself, then refresh Veritas status."
                    .to_string(),
            );
        }
    }
}

fn veritas_models() -> Result<Vec<VeritasModel>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start Veritas: {error}"))?;
    veritas_models_with_runtime(&runtime)
}

fn veritas_models_with_runtime(
    runtime: &tokio::runtime::Runtime,
) -> Result<Vec<VeritasModel>, String> {
    let models = match list_ollama_models(runtime) {
        Ok(models) => models,
        Err(detail) if crate::veritas::autostart::is_connection_failure(&detail) => {
            // Nothing is listening: Ollama is installed but not running,
            // or not installed at all. Try to start it ourselves.
            recover_ollama(runtime)?
        }
        Err(detail) => {
            return Err(format!(
                "Ollama is running but could not list its models. Details: {detail}"
            ));
        }
    };
    Ok(models
        .into_iter()
        .map(|model| {
            let name = model.name.to_ascii_lowercase();
            let offline = model.size >= 1024 * 1024
                && !name.contains("-cloud")
                && !name.contains(":cloud");
            VeritasModel {
                name: model.name,
                size: model.size,
                offline,
            }
        })
        .collect())
}

fn generate_veritas_response(body: &[u8]) -> Result<String, (String, String)> {
    let request: VeritasRequest = serde_json::from_slice(body)
        .map_err(|_| ("400 Bad Request".into(), "The Veritas request was invalid. Check the prompt and selected model.".to_string()))?;
    let model = request.model.trim();
    let prompt = request.prompt.trim();
    if model.is_empty() || model.len() > 200 {
        return Err(("400 Bad Request".into(), "Choose a valid model in Settings → Veritas.".into()));
    }
    if prompt.is_empty() || prompt.chars().count() > 20_000 {
        return Err(("400 Bad Request".into(), "Enter a prompt no longer than 20,000 characters.".into()));
    }
    if request.context.chars().count() > 100_000 {
        return Err(("400 Bad Request".into(), "The selected writing context is too large (maximum 100,000 characters).".into()));
    }
    if !matches!(request.view.as_str(), "write" | "metrics" | "characters" | "web") {
        return Err(("400 Bad Request".into(), "Choose a supported Veritas view.".into()));
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| ("500 Internal Server Error".into(), format!("Could not start Veritas: {error}")))?;
    let models = veritas_models_with_runtime(&runtime)
        .map_err(|error| ("503 Service Unavailable".into(), error))?;
    if !models.iter().any(|available| available.name == model) {
        return Err((
            "422 Unprocessable Entity".into(),
            format!("The model “{model}” is not installed in Ollama. Install it with `ollama pull {model}`, then refresh Veritas status."),
        ));
    }

    runtime
        .block_on(Veritas::new(model).generate_response(prompt, &request.context, &request.view))
        .map_err(|error| {
            let detail = ollama_error_detail(error.as_ref());
            let message = if detail.to_lowercase().contains("credits") || detail.to_lowercase().contains("subscribe") {
                format!("Ollama Cloud requires usage credits or a subscription to use “{model}”. You can add credits at https://ollama.com/plans or install a local model. Details: {detail}")
            } else {
                format!("Ollama could not finish that reply using “{model}”. If Ollama stopped, refresh Veritas status and Loomwright will try to start it again. Details: {detail}")
            };
            ("502 Bad Gateway".into(), message)
        })
}

fn ollama_error_detail(error: &(dyn std::error::Error + 'static)) -> String {
    use ollama_rs::error::OllamaError;

    if let Some(error) = error.downcast_ref::<OllamaError>() {
        return match error {
            OllamaError::Other(body) => serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|value| value.get("error").and_then(|message| message.as_str()).map(str::to_owned))
                .unwrap_or_else(|| body.clone()),
            OllamaError::InternalError(error) => error.message.clone(),
            OllamaError::ReqwestError(error) => error.to_string(),
            other => other.to_string(),
        };
    }
    error.to_string()
}


fn json_response(status: &str, value: serde_json::Value) -> (String, String, Vec<u8>) {
    (
        status.into(),
        "application/json".into(),
        value.to_string().into_bytes(),
    )
}

/// Remove any demo / test projects from a shared-sync record and return
/// `None` when the record becomes empty (so the web layer starts fresh).
///
/// The bundled demo project was stored under the sentinel id `"p-demo"`.
/// Any install that ran while that data was present in `shared.json` will
/// carry it forward on upgrade; this function ensures it is never surfaced
/// to real users.
fn purge_demo_data(mut record: serde_json::Value) -> Option<serde_json::Value> {
    const DEMO_IDS: &[&str] = &["p-demo"];

    if let Some(projects) = record.get_mut("projects").and_then(|v| v.as_array_mut()) {
        projects.retain(|project| {
            let id = project.get("id").and_then(|v| v.as_str()).unwrap_or("");
            !DEMO_IDS.contains(&id)
        });
    }

    // If the active project was one of the demo sentinels, clear it so the
    // web layer falls back to the first real project (or creates a new one).
    let active_is_demo = record
        .get("activeProjectId")
        .and_then(|v| v.as_str())
        .map_or(false, |id| DEMO_IDS.contains(&id));
    if active_is_demo {
        if let Some(obj) = record.as_object_mut() {
            obj.remove("activeProjectId");
        }
    }

    // Return None when there is nothing left — the web layer will create a
    // brand-new blank project on its own.
    let is_empty = record
        .get("projects")
        .and_then(|v| v.as_array())
        .map_or(true, |arr| arr.is_empty());

    if is_empty { None } else { Some(record) }
}


fn find_headers_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n").map(|position| position + 4)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(&input[index + 1..index + 3], 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store_path(test: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "loomwright-test-{}-{test}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("shared.json")
    }

    fn snapshot(revision: u64, title: &str) -> serde_json::Value {
        serde_json::json!({
            "revision": revision,
            "record": {
                "activeProjectId": "p1",
                "projects": [{ "id": "p1", "name": title }],
            },
        })
    }

    #[test]
    fn timestamp_label_is_sortable_utc() {
        assert_eq!(timestamp_label(0), "19700101-000000");
        // 2026-12-30 13:53:22 UTC
        assert_eq!(timestamp_label(1_798_638_802), "20261230-135322");
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp() {
        let path = temp_store_path("atomic");
        atomic_write(&path, b"first").unwrap();
        atomic_write(&path, b"second-longer").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second-longer");
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn backup_rotation_keeps_newest_ten() {
        let path = temp_store_path("rotation");
        for i in 0..12u64 {
            fs::write(&path, snapshot(i, "Book").to_string()).unwrap();
            write_backup(&path, 1_700_000_000 + i * 3600).unwrap();
        }
        let backups = list_backups(&path);
        assert_eq!(backups.len(), MAX_BACKUPS);
        // Oldest two rotated away; newest kept.
        let names: Vec<String> = backups
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.contains(&timestamp_label(1_700_000_000))));
        assert!(names.iter().any(|n| n.contains(&timestamp_label(1_700_000_000 + 11 * 3600))));
    }

    #[test]
    fn fresh_install_seeds_empty_snapshot() {
        let path = temp_store_path("fresh");
        let store = load_store(path.clone());
        assert_eq!(store.revision, 0);
        assert!(store.record.is_none());
        assert!(store.warning.is_none());
        assert!(parse_snapshot(&fs::read_to_string(&path).unwrap()).is_some());
    }

    #[test]
    fn corrupt_file_is_quarantined_and_backup_restored() {
        let path = temp_store_path("corrupt-restore");
        fs::write(&path, snapshot(7, "Real Book").to_string()).unwrap();
        write_backup(&path, 1_700_000_000).unwrap();
        fs::write(&path, "{not json, half a save").unwrap();

        let store = load_store(path.clone());
        assert_eq!(store.revision, 7);
        assert_eq!(
            store.record.as_ref().unwrap()["projects"][0]["name"],
            "Real Book"
        );
        assert!(store.warning.as_deref().unwrap().contains("restored the automatic backup"));
        // Damaged file preserved, live file is the restored snapshot.
        let quarantined: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("shared.corrupt-"))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(
            fs::read_to_string(&quarantined[0]).unwrap(),
            "{not json, half a save"
        );
        assert_eq!(
            parse_snapshot(&fs::read_to_string(&path).unwrap()).unwrap().0,
            7
        );
    }

    #[test]
    fn corrupt_file_without_backup_starts_empty_with_warning() {
        let path = temp_store_path("corrupt-empty");
        fs::write(&path, "garbage").unwrap();
        let store = load_store(path.clone());
        assert_eq!(store.revision, 0);
        assert!(store.record.is_none());
        assert!(!store.write_blocked);
        assert!(store
            .warning
            .as_deref()
            .unwrap()
            .contains("no readable automatic backup"));
        // Quarantined original still exists with its bytes intact.
        let kept = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .any(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().starts_with("shared.corrupt-"))
                    .unwrap_or(false)
                    && fs::read_to_string(&p).map(|c| c == "garbage").unwrap_or(false)
            });
        assert!(kept);
    }

    #[test]
    fn demo_purge_still_works() {
        let record = serde_json::json!({
            "activeProjectId": "p-demo",
            "projects": [
                { "id": "p-demo", "name": "The Glass Orchard" },
                { "id": "p1", "name": "Real Book" },
            ],
        });
        let cleaned = purge_demo_data(record).unwrap();
        assert_eq!(cleaned["projects"].as_array().unwrap().len(), 1);
        assert_eq!(cleaned["projects"][0]["name"], "Real Book");
        assert!(cleaned.get("activeProjectId").is_none());

        let only_demo = serde_json::json!({
            "activeProjectId": "p-demo",
            "projects": [{ "id": "p-demo", "name": "Demo" }],
        });
        assert!(purge_demo_data(only_demo).is_none());
    }

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn request_validation_blocks_foreign_callers() {
        let good = headers(&[
            ("host", "127.0.0.1:47832"),
            ("origin", "http://127.0.0.1:47832"),
            ("x-loomwright", "1"),
        ]);
        assert!(validate_request("/api/sync", &good).is_ok());
        assert!(validate_request("/index.html", &headers(&[("host", "localhost:47832")])).is_ok());

        // DNS-rebinding style Host.
        let bad_host = headers(&[("host", "evil.example"), ("x-loomwright", "1")]);
        assert!(validate_request("/api/sync", &bad_host).is_err());
        assert!(validate_request("/index.html", &bad_host).is_err());

        // Cross-origin web page: foreign Origin, and no custom header.
        let cross_origin = headers(&[
            ("host", "127.0.0.1:47832"),
            ("origin", "https://evil.example"),
            ("x-loomwright", "1"),
        ]);
        assert!(validate_request("/api/sync", &cross_origin).is_err());
        let no_header = headers(&[("host", "127.0.0.1:47832")]);
        assert!(validate_request("/api/sync", &no_header).is_err());
        assert!(validate_request("/api/focus", &no_header).is_err());
        // Static assets stay loadable by the window itself.
        assert!(validate_request("/app.js", &no_header).is_ok());
        // API without any Host is refused.
        assert!(validate_request("/api/sync", &headers(&[("x-loomwright", "1")])).is_err());
    }

    #[test]
    fn body_caps_are_sized_for_manuscripts() {
        assert_eq!(body_cap("/api/sync"), 64 * 1024 * 1024);
        assert_eq!(body_cap("/api/veritas/generate"), 2 * 1024 * 1024);
        assert_eq!(body_cap("/api/focus"), 64 * 1024);
        assert_eq!(body_cap("/index.html"), 64 * 1024);
    }
}
