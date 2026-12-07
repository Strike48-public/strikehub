//! In-app notifications for connector failures (issue #62).
//!
//! Connector deaths, spawn failures and binary-fetch failures used to live
//! in the log (or, at best, in an Offline dot and a line on that connector's
//! offline screen). They now also raise a notice in a stack over the main
//! UI, whatever screen is open, with the exit status, the connector's last
//! output lines and a one-click "Open logs folder" action.
//!
//! The list logic and the notice texts are pure so they are unit-tested
//! without a UI; [`crate::components::NoticeStack`] renders them.

use sh_core::{EnsureResult, ExitReport};

/// Most notices shown at once; the oldest is dropped beyond this.
pub const MAX_NOTICES: usize = 4;

/// Output lines shown in a notice (the log entry carries more).
pub const NOTICE_TAIL_LINES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeLevel {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiNotice {
    /// Identity for replacement: a newer notice with the same key replaces
    /// the older one (a crash-looping connector keeps one notice, updated).
    pub key: String,
    pub level: NoticeLevel,
    pub title: String,
    pub body: String,
    /// Last output lines, oldest first (may be empty).
    pub detail: Vec<String>,
}

/// Add `notice`, replacing one with the same key; the newest goes last and
/// the list keeps at most [`MAX_NOTICES`] (oldest dropped).
pub fn upsert_notice(list: &mut Vec<UiNotice>, notice: UiNotice) {
    list.retain(|n| n.key != notice.key);
    list.push(notice);
    let excess = list.len().saturating_sub(MAX_NOTICES);
    list.drain(..excess);
}

/// Remove the notice with `key`.
pub fn dismiss_notice(list: &mut Vec<UiNotice>, key: &str) {
    list.retain(|n| n.key != key);
}

/// Notice key for "what happened to this connector's process".
pub fn connector_key(id: &str) -> String {
    format!("connector:{id}")
}

const INTERRUPTED: &str = "If an activity was running (a scan, a download), it was interrupted.";

/// Up to `n` lines of `tail` for a notice. When the tail holds a Rust panic
/// message, the excerpt starts at it — with `RUST_BACKTRACE` set the last
/// lines are backtrace frames, and the panic message is what matters at a
/// glance. Otherwise the last `n` lines.
pub fn notice_excerpt(tail: &[String], n: usize) -> Vec<String> {
    let start = tail
        .iter()
        .rposition(|l| sh_core::connector_output::is_panic_line(l))
        .unwrap_or_else(|| tail.len().saturating_sub(n));
    tail[start..].iter().take(n).cloned().collect()
}

/// The connector process exited on its own (crash, panic, kill).
pub fn exit_notice(id: &str, name: &str, report: &ExitReport, at_utc: &str) -> UiNotice {
    let title = if report.kind.is_crash() {
        format!("{name} crashed")
    } else {
        format!("{name} stopped unexpectedly")
    };
    UiNotice {
        key: connector_key(id),
        level: NoticeLevel::Error,
        title,
        body: format!(
            "It {} at {at_utc} UTC. {INTERRUPTED} StrikeHub restarts it automatically.",
            report.kind.describe()
        ),
        detail: notice_excerpt(&report.tail, NOTICE_TAIL_LINES),
    }
}

/// The connector stopped answering health checks (hung, or died between
/// two checks before its exit could be read — a later exit notice for the
/// same connector replaces this one).
pub fn went_offline_notice(id: &str, name: &str, at_utc: &str) -> UiNotice {
    UiNotice {
        key: connector_key(id),
        level: NoticeLevel::Warning,
        title: format!("{name} went offline"),
        body: format!("It stopped responding at {at_utc} UTC. {INTERRUPTED}"),
        detail: Vec::new(),
    }
}

/// StrikeHub could not start the connector (`reason` is the operator-facing
/// start-failure message).
pub fn start_failure_notice(id: &str, name: &str, reason: &str) -> UiNotice {
    UiNotice {
        key: connector_key(id),
        level: NoticeLevel::Error,
        title: format!("{name} could not start"),
        body: format!("{reason}."),
        detail: Vec::new(),
    }
}

/// A failed connector binary download, when it matters to the user.
/// Successful or up-to-date fetches produce no notice.
pub fn fetch_failure_notice(id: &str, result: &EnsureResult) -> Option<UiNotice> {
    let (level, title, body) = match result {
        EnsureResult::Unavailable(reason) => (
            NoticeLevel::Error,
            format!("Could not download the {id} connector"),
            format!(
                "{reason}. StrikeHub will start a bundled copy if this install has one; otherwise {id} stays offline."
            ),
        ),
        EnsureResult::FallbackStale(_, reason) => (
            NoticeLevel::Warning,
            format!("Could not update the {id} connector"),
            format!("{reason}. Using the previously downloaded version."),
        ),
        EnsureResult::AlreadyCurrent(_) | EnsureResult::Downloaded(_) => return None,
    };
    Some(UiNotice {
        key: format!("fetch:{id}"),
        level,
        title,
        body,
        detail: Vec::new(),
    })
}

/// Reveal StrikeHub's log directory (strikehub.log + connector-<id>.log) in
/// the system file manager. Desktop only — in server mode this would open
/// a window on the server, so callers hide the affordance there.
pub fn open_log_dir() {
    let Some(dir) = sh_core::log_dir() else {
        tracing::warn!("could not determine the logs folder");
        return;
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("could not create logs folder {}: {e}", dir.display());
    }
    if let Err(e) = open::that(&dir) {
        tracing::warn!("could not open logs folder {}: {e}", dir.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sh_core::ExitKind;
    use std::path::PathBuf;

    fn notice(key: &str) -> UiNotice {
        UiNotice {
            key: key.into(),
            level: NoticeLevel::Warning,
            title: key.into(),
            body: String::new(),
            detail: vec![],
        }
    }

    #[test]
    fn upsert_replaces_same_key_and_moves_it_newest() {
        let mut list = vec![notice("a"), notice("b")];
        let mut updated = notice("a");
        updated.title = "a again".into();
        upsert_notice(&mut list, updated);
        assert_eq!(
            list.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(),
            ["b", "a again"]
        );
    }

    #[test]
    fn upsert_caps_the_stack_dropping_the_oldest() {
        let mut list = Vec::new();
        for i in 0..MAX_NOTICES + 2 {
            upsert_notice(&mut list, notice(&format!("k{i}")));
        }
        assert_eq!(list.len(), MAX_NOTICES);
        assert_eq!(list[0].key, "k2");
        assert_eq!(list.last().unwrap().key, format!("k{}", MAX_NOTICES + 1));
    }

    #[test]
    fn dismiss_removes_only_that_key() {
        let mut list = vec![notice("a"), notice("b")];
        dismiss_notice(&mut list, "a");
        assert_eq!(list, vec![notice("b")]);
    }

    #[test]
    fn exit_notice_names_the_status_and_shows_the_last_lines() {
        let tail: Vec<String> = (1..=12).map(|i| format!("line {i}")).collect();
        let report = ExitReport {
            kind: ExitKind::Panic,
            tail,
            log_path: Some(PathBuf::from("/logs/connector-pick.log")),
        };
        let n = exit_notice("pick", "Pick", &report, "12:00:01");
        assert_eq!(n.key, "connector:pick");
        assert_eq!(n.level, NoticeLevel::Error);
        assert_eq!(n.title, "Pick crashed");
        assert_eq!(
            n.body,
            "It exited with code 101 (Rust panic) at 12:00:01 UTC. If an activity was running (a scan, a download), it was interrupted. StrikeHub restarts it automatically."
        );
        assert_eq!(n.detail.len(), NOTICE_TAIL_LINES);
        assert_eq!(n.detail.first().unwrap(), "line 5");
        assert_eq!(n.detail.last().unwrap(), "line 12");

        let quit = ExitReport {
            kind: ExitKind::Code(2),
            tail: vec![],
            log_path: None,
        };
        let n = exit_notice("pick", "Pick", &quit, "12:00:01");
        assert_eq!(n.title, "Pick stopped unexpectedly");
        assert!(n.detail.is_empty());
    }

    #[test]
    fn excerpt_starts_at_the_panic_message_when_there_is_one() {
        let lines = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let tail = lines(&[
            "downloading 63%",
            "thread 'main' (4242) panicked at src/main.rs:3:10:",
            "called `Option::unwrap()` on a `None` value",
            "stack backtrace:",
            "   0: rust_begin_unwind",
            "   1: core::panicking::panic_fmt",
        ]);
        assert_eq!(notice_excerpt(&tail, 3), tail[1..4].to_vec());
        // No panic line: the last n lines.
        let plain = lines(&["a", "b", "c", "d"]);
        assert_eq!(notice_excerpt(&plain, 2), lines(&["c", "d"]));
        assert_eq!(notice_excerpt(&plain, 10), plain);
        assert!(notice_excerpt(&[], 3).is_empty());
    }

    #[test]
    fn a_later_exit_notice_replaces_the_went_offline_notice() {
        let mut list = Vec::new();
        upsert_notice(&mut list, went_offline_notice("pick", "Pick", "12:00:00"));
        let report = ExitReport {
            kind: ExitKind::Signal {
                signal: 9,
                core_dumped: false,
            },
            tail: vec![],
            log_path: None,
        };
        upsert_notice(&mut list, exit_notice("pick", "Pick", &report, "12:00:03"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Pick stopped unexpectedly");
        assert!(list[0].body.contains("killed by signal 9 (SIGKILL)"));
    }

    #[test]
    fn start_failure_notice_carries_the_reason() {
        let n = start_failure_notice("pick", "Pick", "launch failed: No such file");
        assert_eq!(n.title, "Pick could not start");
        assert_eq!(n.body, "launch failed: No such file.");
        assert_eq!(n.level, NoticeLevel::Error);
    }

    #[test]
    fn fetch_failures_raise_notices_and_successes_do_not() {
        let unavailable =
            fetch_failure_notice("pick", &EnsureResult::Unavailable("HTTP 503".into())).unwrap();
        assert_eq!(unavailable.key, "fetch:pick");
        assert_eq!(unavailable.level, NoticeLevel::Error);
        assert_eq!(unavailable.title, "Could not download the pick connector");
        assert!(unavailable.body.starts_with("HTTP 503."));

        let stale = fetch_failure_notice(
            "pick",
            &EnsureResult::FallbackStale(PathBuf::from("/c/pick"), "offline".into()),
        )
        .unwrap();
        assert_eq!(stale.level, NoticeLevel::Warning);
        assert_eq!(stale.title, "Could not update the pick connector");

        assert!(
            fetch_failure_notice("pick", &EnsureResult::Downloaded(PathBuf::from("/c/pick")))
                .is_none()
        );
        assert!(
            fetch_failure_notice(
                "pick",
                &EnsureResult::AlreadyCurrent(PathBuf::from("/c/pick"))
            )
            .is_none()
        );
    }
}
