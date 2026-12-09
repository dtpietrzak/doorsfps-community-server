//! Coordinated release lock and host-agent scale-in drain signal.
//!
//! Port of `server-community/runtime/releaseLock.ts` and
//! `server-community/shared/fleet/runtimeDrain.ts`.
//!
//! Community builds stay authority-free: this module contains only pure
//! helpers and filesystem/env checks. The HTTP poller for authority's
//! public `/api/status` endpoint lives in the official host.

use std::path::Path;

/// Shared drain signal filename written by the host agent (`{workDir}/.doors-draining`).
pub const RUNTIME_DRAIN_FLAG_FILENAME: &str = ".doors-draining";

/// Default poll interval for authority `/api/status` (5 seconds, matches TS).
pub const RELEASE_LOCK_POLL_INTERVAL_MS: u64 = 5_000;

/// Per-request timeout for authority `/api/status` (4 seconds, matches TS).
pub const RELEASE_LOCK_POLL_TIMEOUT_MS: u64 = 4_000;

/// True when authority `/api/status` reports a non-ready release state
/// (`draining`, `deploying`, or `maintenance`).
pub fn release_locked_from_authority_status(value: &serde_json::Value) -> bool {
    matches!(
        value.get("state").and_then(|v| v.as_str()),
        Some("draining" | "deploying" | "maintenance")
    )
}

/// No rematch: hold intermission, then return remaining humans to the menu.
#[inline]
pub fn should_hold_match_restart(release_locked: bool) -> bool {
    release_locked
}

/// Combined admission gate: either a scale-in drain or a coordinated release
/// locks new admissions (reconnect reclaim is still allowed).
#[inline]
pub fn admission_locked(runtime_draining: bool, release_locked: bool) -> bool {
    runtime_draining || release_locked
}

/// Build `{base}/api/status` from an authority base URL.
pub fn authority_status_url(base_url: Option<&str>) -> Option<String> {
    let trimmed = base_url?.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("{trimmed}/api/status"))
    }
}

/// True when `DOORS_DRAINING` env value is a truthy strict flag (`1|true|yes|on`).
pub fn env_requests_draining_from(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// True when `DOORS_DRAINING` in the process environment is truthy.
pub fn env_requests_draining() -> bool {
    env_requests_draining_from(std::env::var("DOORS_DRAINING").ok().as_deref())
}

/// True when `{dir}/.doors-draining` exists on disk.
/// Missing / unreadable path fails open (false), matching TS `isDrainFlagPresent`.
pub fn is_drain_flag_present(dir: &Path) -> bool {
    dir.join(RUNTIME_DRAIN_FLAG_FILENAME).exists()
}

/// Combined scale-in drain check: `DOORS_DRAINING` env or `.doors-draining` file.
pub fn is_runtime_draining(dir: Option<&Path>) -> bool {
    if env_requests_draining() {
        return true;
    }
    dir.is_some_and(is_drain_flag_present)
}

/// Build SHA / release version for `/api/status` `buildSha`.
/// Checks `RELEASE_VERSION`, then `DOORS_BUILD_SHA` (matches `server-game/releaseVersion.ts`
/// so `/api/status` `buildSha` and the host heartbeat `buildVersion` agree).
pub fn resolve_build_sha_from(
    release_version: Option<&str>,
    build_sha: Option<&str>,
) -> Option<String> {
    release_version
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| build_sha.map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_owned)
}

pub fn resolve_build_sha() -> Option<String> {
    resolve_build_sha_from(
        std::env::var("RELEASE_VERSION").ok().as_deref(),
        std::env::var("DOORS_BUILD_SHA").ok().as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn authority_status_locks_play_except_when_ready() {
        assert!(!release_locked_from_authority_status(&json!(null)));
        assert!(!release_locked_from_authority_status(
            &json!({ "version": "a", "state": "ready" })
        ));
        assert!(release_locked_from_authority_status(
            &json!({ "version": "a", "state": "draining" })
        ));
        assert!(release_locked_from_authority_status(
            &json!({ "version": "a", "state": "deploying" })
        ));
        assert!(release_locked_from_authority_status(
            &json!({ "version": "a", "state": "maintenance" })
        ));
        assert!(!release_locked_from_authority_status(
            &json!({ "version": "a", "state": "nope" })
        ));
    }

    #[test]
    fn release_lock_holds_rematch_and_locks_admission() {
        assert!(should_hold_match_restart(true));
        assert!(!should_hold_match_restart(false));
        assert!(!admission_locked(false, false));
        assert!(admission_locked(true, false));
        assert!(admission_locked(false, true));
    }

    #[test]
    fn authority_status_url_strips_trailing_slash() {
        assert_eq!(authority_status_url(None), None);
        assert_eq!(authority_status_url(Some("  ")), None);
        assert_eq!(
            authority_status_url(Some("http://127.0.0.1:4000/")),
            Some("http://127.0.0.1:4000/api/status".to_owned())
        );
    }

    #[test]
    fn drain_flag_env_and_file() {
        assert!(env_requests_draining_from(Some("1")));
        assert!(env_requests_draining_from(Some(" TRUE ")));
        assert!(env_requests_draining_from(Some("yes")));
        assert!(env_requests_draining_from(Some("on")));
        assert!(!env_requests_draining_from(Some("0")));
        assert!(!env_requests_draining_from(Some("false")));
        assert!(!env_requests_draining_from(None));

        let tmp = std::env::temp_dir().join(format!(
            "doors-drain-flag-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(!is_drain_flag_present(&tmp));
        std::fs::write(tmp.join(RUNTIME_DRAIN_FLAG_FILENAME), "1").unwrap();
        assert!(is_drain_flag_present(&tmp));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_build_sha_prefers_release_version_then_build_sha() {
        assert_eq!(
            resolve_build_sha_from(Some(" rel-9 "), Some("abc")),
            Some("rel-9".to_owned())
        );
        assert_eq!(
            resolve_build_sha_from(Some("  "), Some("abc")),
            Some("abc".to_owned())
        );
        assert_eq!(resolve_build_sha_from(None, None), None);
    }
}
