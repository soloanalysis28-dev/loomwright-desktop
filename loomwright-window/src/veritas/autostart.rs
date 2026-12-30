//! Starting Ollama for Veritas when it is installed but not running.
//!
//! Veritas talks to a separately installed Ollama program; Loomwright does
//! not bundle the engine or any model. When the connection fails because
//! nothing is listening, we look for the Ollama executable (the standard
//! per-user Windows install location first, then PATH) and spawn
//! `ollama serve` detached, with no console window. The process is left
//! running when Loomwright exits: Ollama is a background service, and
//! killing it would surprise anyone using it from other tools.
//!
//! Attempts are guarded by a cooldown so repeated status checks cannot
//! spawn a pile of processes: at most one start attempt per cooldown
//! window, and callers poll the endpoint while it comes up instead.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long to wait between start attempts. Long enough that a failing
/// Ollama is not respawned on every status refresh, short enough that
/// fixing the problem and refreshing works.
pub const START_COOLDOWN: Duration = Duration::from_secs(30);

/// Outcome of one auto-start attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAttempt {
    /// `ollama serve` was spawned; poll the endpoint for readiness.
    Spawned,
    /// A recent attempt is already in flight (or just failed); poll the
    /// endpoint briefly in case it is still coming up, but do not spawn
    /// another process.
    CoolingDown,
    /// No Ollama executable was found in the install location or PATH.
    NotInstalled,
    /// The executable exists but could not be launched.
    SpawnFailed,
}

static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);

/// Pure decision: may a new start attempt begin at `now`?
fn may_attempt(last: Option<Instant>, now: Instant, cooldown: Duration) -> bool {
    match last {
        None => true,
        Some(previous) => now.duration_since(previous) >= cooldown,
    }
}

/// Claim the right to make a start attempt, recording it. Returns false
/// when a previous attempt is still inside the cooldown window. The lock
/// is held only for the check-and-record, so concurrent callers cannot
/// both claim: exactly one spawns, the rest poll.
fn claim_attempt(now: Instant) -> bool {
    let mut last = LAST_ATTEMPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if may_attempt(*last, now, START_COOLDOWN) {
        *last = Some(now);
        true
    } else {
        false
    }
}

/// Executable file name for this platform.
fn exe_name() -> &'static str {
    if cfg!(windows) {
        "ollama.exe"
    } else {
        "ollama"
    }
}

/// Candidate locations in priority order: the standard per-user Windows
/// install folder, then every PATH entry. Pure given its inputs so the
/// ordering is unit-testable without touching the real environment.
fn candidate_paths(local_app_data: Option<&Path>, path_var: Option<&str>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(windows) {
        if let Some(base) = local_app_data {
            candidates.push(base.join("Programs").join("Ollama").join(exe_name()));
        }
    }
    if let Some(path_var) = path_var {
        let separator = if cfg!(windows) { ';' } else { ':' };
        for entry in path_var.split(separator) {
            let entry = entry.trim().trim_matches('"');
            if !entry.is_empty() {
                candidates.push(Path::new(entry).join(exe_name()));
            }
        }
    }
    candidates
}

/// First candidate that exists, per the supplied existence check.
fn first_existing(candidates: &[PathBuf], exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    candidates.iter().find(|path| exists(path)).cloned()
}

/// Locate the Ollama executable on this machine, if installed.
pub fn locate_ollama() -> Option<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let path_var = std::env::var("PATH").ok();
    let candidates = candidate_paths(local_app_data.as_deref(), path_var.as_deref());
    first_existing(&candidates, |path| path.is_file())
}

/// Try to start Ollama. Never blocks waiting for it to be ready; the
/// caller polls the endpoint. Never kills the spawned process.
pub fn attempt_start() -> StartAttempt {
    let Some(executable) = locate_ollama() else {
        return StartAttempt::NotInstalled;
    };
    if !claim_attempt(Instant::now()) {
        return StartAttempt::CoolingDown;
    }
    let mut command = Command::new(&executable);
    command
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flash when Ollama starts.
        command.creation_flags(0x0800_0000);
    }
    match command.spawn() {
        // Deliberately drop the Child handle without waiting or killing:
        // Ollama keeps running as a background service after we exit.
        Ok(_child) => StartAttempt::Spawned,
        Err(_) => StartAttempt::SpawnFailed,
    }
}

/// Does this error text mean "nothing is listening" (Ollama not running),
/// as opposed to Ollama answering with a real error? Only the former
/// should trigger an auto-start attempt.
pub fn is_connection_failure(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    [
        "connection refused",
        "error sending request",
        "tcp connect error",
        "connection reset",
        "connection closed",
        "os error 10061", // Windows: actively refused
        "os error 111",   // Linux: connection refused
    ]
    .iter()
    .any(|needle| detail.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_location_wins_over_path() {
        let local = Path::new("C:\\Users\\writer\\AppData\\Local");
        if cfg!(windows) {
            let candidates = candidate_paths(Some(local), Some("C:\\tools;D:\\bin"));
            assert_eq!(
                candidates[0],
                local.join("Programs").join("Ollama").join("ollama.exe")
            );
            assert_eq!(candidates[1], Path::new("C:\\tools").join("ollama.exe"));
            assert_eq!(candidates[2], Path::new("D:\\bin").join("ollama.exe"));
        } else {
            // No Windows install folder off Windows; PATH still searched.
            let candidates = candidate_paths(Some(local), Some("/opt/tools:/usr/local/bin"));
            assert_eq!(candidates.len(), 2);
            assert_eq!(candidates[0], Path::new("/opt/tools").join("ollama"));
            assert_eq!(candidates[1], Path::new("/usr/local/bin").join("ollama"));
        }
    }

    #[test]
    fn path_entries_are_trimmed_and_empties_skipped() {
        let separator = if cfg!(windows) { ";" } else { ":" };
        let path_var = format!("{separator}  /opt/ollama  {separator}{separator}");
        let candidates = candidate_paths(None, Some(&path_var));
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].starts_with("/opt/ollama"));
    }

    #[test]
    fn first_existing_picks_in_priority_order() {
        let candidates = vec![
            PathBuf::from("/a/ollama"),
            PathBuf::from("/b/ollama"),
            PathBuf::from("/c/ollama"),
        ];
        assert_eq!(
            first_existing(&candidates, |path| path.starts_with("/b")),
            Some(PathBuf::from("/b/ollama"))
        );
        assert_eq!(first_existing(&candidates, |_| false), None);
        assert_eq!(first_existing(&[], |_| true), None);
    }

    #[test]
    fn cooldown_blocks_repeat_attempts() {
        let start = Instant::now();
        assert!(may_attempt(None, start, START_COOLDOWN));
        assert!(!may_attempt(
            Some(start),
            start + Duration::from_secs(5),
            START_COOLDOWN
        ));
        assert!(may_attempt(
            Some(start),
            start + START_COOLDOWN,
            START_COOLDOWN
        ));
        assert!(may_attempt(
            Some(start),
            start + START_COOLDOWN + Duration::from_secs(1),
            START_COOLDOWN
        ));
    }

    #[test]
    fn only_connection_failures_trigger_autostart() {
        assert!(is_connection_failure(
            "error sending request for url (http://127.0.0.1:11434/api/tags)"
        ));
        assert!(is_connection_failure(
            "tcp connect error: Connection refused (os error 111)"
        ));
        assert!(is_connection_failure(
            "No connection could be made because the target machine actively refused it. (os error 10061)"
        ));
        assert!(!is_connection_failure("model 'x' not found"));
        assert!(!is_connection_failure("Ollama Cloud requires usage credits"));
    }
}
