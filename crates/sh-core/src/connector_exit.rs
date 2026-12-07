//! Classifying how a connector process ended (issues #57 and #62).
//!
//! Pure over the raw `(code, signal)` pair so every platform's shapes —
//! Unix signals, Rust's panic exit code, Windows NTSTATUS crash codes — are
//! unit-testable on any host.

use std::path::PathBuf;

/// Exit code of a Rust process whose `main` thread panicked
/// (`std::process::exit(101)` from the default panic runtime).
pub const RUST_PANIC_EXIT_CODE: i32 = 101;

/// How a connector process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExitKind {
    /// Exit code 0. Still unexpected for a connector (it should run until
    /// StrikeHub stops it), but not a crash.
    Clean,
    /// Rust panic (exit code 101).
    Panic,
    /// Non-zero exit code.
    Code(i32),
    /// Killed by a Unix signal.
    Signal { signal: i32, core_dumped: bool },
    /// Windows NTSTATUS crash code (0xC…… range), e.g. access violation.
    WindowsException(u32),
    /// Neither a code nor a signal was available.
    Unknown,
}

impl ExitKind {
    /// Classify the raw `ExitStatus` parts.
    pub fn classify(code: Option<i32>, signal: Option<i32>, core_dumped: bool) -> Self {
        match (code, signal) {
            (_, Some(signal)) => ExitKind::Signal {
                signal,
                core_dumped,
            },
            (Some(0), None) => ExitKind::Clean,
            (Some(RUST_PANIC_EXIT_CODE), None) => ExitKind::Panic,
            // NTSTATUS error severity with the customer/reserved bits clear.
            (Some(c), None) if (c as u32) & 0xF000_0000 == 0xC000_0000 => {
                ExitKind::WindowsException(c as u32)
            }
            (Some(c), None) => ExitKind::Code(c),
            (None, None) => ExitKind::Unknown,
        }
    }

    pub fn from_status(status: &std::process::ExitStatus) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            Self::classify(status.code(), status.signal(), status.core_dumped())
        }
        #[cfg(not(unix))]
        {
            Self::classify(status.code(), None, false)
        }
    }

    /// True for exits that indicate a crash rather than the process
    /// deciding to quit.
    pub fn is_crash(&self) -> bool {
        match self {
            ExitKind::Panic | ExitKind::WindowsException(_) => true,
            ExitKind::Signal { signal, .. } => is_crash_signal(*signal),
            ExitKind::Clean | ExitKind::Code(_) | ExitKind::Unknown => false,
        }
    }

    /// Operator-facing description, e.g. `exited with code 101 (Rust panic)`.
    pub fn describe(&self) -> String {
        match self {
            ExitKind::Clean => "exited with code 0".to_string(),
            ExitKind::Panic => format!("exited with code {RUST_PANIC_EXIT_CODE} (Rust panic)"),
            ExitKind::Code(c) => format!("exited with code {c}"),
            ExitKind::Signal {
                signal,
                core_dumped,
            } => {
                let name = signal_name(*signal)
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default();
                let core = if *core_dumped { ", core dumped" } else { "" };
                format!("killed by signal {signal}{name}{core}")
            }
            ExitKind::WindowsException(code) => {
                let name = ntstatus_name(*code)
                    .map(|n| format!(" ({n})"))
                    .unwrap_or_default();
                format!("crashed with status 0x{code:08X}{name}")
            }
            ExitKind::Unknown => "exited (status unavailable)".to_string(),
        }
    }
}

fn is_crash_signal(signal: i32) -> bool {
    // SIGILL, SIGTRAP, SIGABRT, SIGBUS, SIGFPE, SIGSEGV, SIGSYS — the same
    // numbers on Linux and macOS except SIGBUS/SIGSYS, which differ.
    matches!(signal, 4 | 5 | 6 | 8 | 11) || Some(signal) == sigbus() || Some(signal) == sigsys()
}

fn sigbus() -> Option<i32> {
    #[cfg(unix)]
    {
        Some(libc::SIGBUS)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn sigsys() -> Option<i32> {
    #[cfg(unix)]
    {
        Some(libc::SIGSYS)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn signal_name(signal: i32) -> Option<&'static str> {
    // Portable POSIX numbers first; platform-varying ones via libc.
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        s if Some(s) == sigbus() => "SIGBUS",
        s if Some(s) == sigsys() => "SIGSYS",
        _ => return None,
    };
    Some(name)
}

fn ntstatus_name(code: u32) -> Option<&'static str> {
    Some(match code {
        0xC000_0005 => "access violation",
        0xC000_001D => "illegal instruction",
        0xC000_0094 => "integer divide by zero",
        0xC000_00FD => "stack overflow",
        0xC000_013A => "terminated by Ctrl+C",
        0xC000_0135 => "DLL not found",
        0xC000_0139 => "entry point not found",
        0xC000_0142 => "DLL initialization failed",
        // Rust's abort (panic=abort, double panic, stack-guard failures)
        // raises __fastfail, which reports as this status.
        0xC000_0409 => "fail-fast / abort",
        _ => return None,
    })
}

/// The output lines to report with an exit, from `lines` (the retained
/// tail, oldest first). Normally the last `plain_n`. When the lines hold a
/// Rust panic report, from a few lines before its header to the end
/// (capped at `panic_cap`): with `RUST_BACKTRACE` set the final lines are
/// backtrace frames, and a plain last-N cut would drop the panic message.
pub fn report_tail(lines: &[String], plain_n: usize, panic_cap: usize) -> Vec<String> {
    const CONTEXT_BEFORE_PANIC: usize = 3;
    let plain_from = lines.len().saturating_sub(plain_n);
    let from = match lines
        .iter()
        .rposition(|l| crate::connector_output::is_panic_line(l))
    {
        Some(p) => p.saturating_sub(CONTEXT_BEFORE_PANIC).min(plain_from),
        None => plain_from,
    };
    lines[from..]
        .iter()
        .take(panic_cap.max(plain_n))
        .cloned()
        .collect()
}

/// An observed connector exit with the context to diagnose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitReport {
    pub kind: ExitKind,
    /// Last lines of the connector's output, oldest first.
    pub tail: Vec<String>,
    /// The per-connector log file holding the full output, if any.
    pub log_path: Option<PathBuf>,
}

impl ExitReport {
    /// Multi-line log entry: what happened, then the output tail.
    pub fn log_message(&self, id: &str) -> String {
        let mut msg = format!(
            "connector '{id}' exited unexpectedly: {}",
            self.kind.describe()
        );
        if self.tail.is_empty() {
            msg.push_str(" — it wrote no output before exiting");
        } else {
            msg.push_str(&format!(
                " — last {} line(s) of its output",
                self.tail.len()
            ));
            if let Some(path) = &self.log_path {
                msg.push_str(&format!(" (full output: {})", path.display()));
            }
            msg.push(':');
            for line in &self.tail {
                msg.push_str("\n    | ");
                msg.push_str(line);
            }
        }
        msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_unix_signals_codes_and_panics() {
        assert_eq!(ExitKind::classify(Some(0), None, false), ExitKind::Clean);
        assert_eq!(ExitKind::classify(Some(101), None, false), ExitKind::Panic);
        assert_eq!(ExitKind::classify(Some(3), None, false), ExitKind::Code(3));
        assert_eq!(
            ExitKind::classify(None, Some(11), true),
            ExitKind::Signal {
                signal: 11,
                core_dumped: true
            }
        );
        assert_eq!(ExitKind::classify(None, None, false), ExitKind::Unknown);
    }

    #[test]
    fn classifies_windows_crash_statuses() {
        // ExitStatus::code() on Windows is the NTSTATUS as i32.
        let av = 0xC000_0005u32 as i32;
        assert_eq!(
            ExitKind::classify(Some(av), None, false),
            ExitKind::WindowsException(0xC000_0005)
        );
        assert_eq!(
            ExitKind::WindowsException(0xC000_0005).describe(),
            "crashed with status 0xC0000005 (access violation)"
        );
        assert_eq!(
            ExitKind::WindowsException(0xC000_0409).describe(),
            "crashed with status 0xC0000409 (fail-fast / abort)"
        );
        // A negative code outside the 0xC… range (exit(-1)) is an ordinary code.
        assert_eq!(
            ExitKind::classify(Some(-1), None, false),
            ExitKind::Code(-1)
        );
        assert_eq!(
            ExitKind::classify(Some(0x4000_0000), None, false),
            ExitKind::Code(0x4000_0000)
        );
    }

    #[test]
    fn descriptions_name_the_status() {
        assert_eq!(
            ExitKind::Panic.describe(),
            "exited with code 101 (Rust panic)"
        );
        assert_eq!(ExitKind::Code(3).describe(), "exited with code 3");
        assert_eq!(
            ExitKind::Signal {
                signal: 9,
                core_dumped: false
            }
            .describe(),
            "killed by signal 9 (SIGKILL)"
        );
        assert_eq!(
            ExitKind::Signal {
                signal: 11,
                core_dumped: true
            }
            .describe(),
            "killed by signal 11 (SIGSEGV), core dumped"
        );
        assert_eq!(
            ExitKind::Signal {
                signal: 77,
                core_dumped: false
            }
            .describe(),
            "killed by signal 77"
        );
    }

    #[test]
    fn crash_vs_quit() {
        assert!(ExitKind::Panic.is_crash());
        assert!(ExitKind::WindowsException(0xC000_00FD).is_crash());
        assert!(
            ExitKind::Signal {
                signal: 6,
                core_dumped: false
            }
            .is_crash()
        );
        assert!(
            !ExitKind::Signal {
                signal: 15,
                core_dumped: false
            }
            .is_crash()
        );
        assert!(!ExitKind::Code(1).is_crash());
        assert!(!ExitKind::Clean.is_crash());
    }

    #[cfg(unix)]
    #[test]
    fn from_status_reads_a_real_signal_death() {
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "kill -9 $$"])
            .status()
            .unwrap();
        assert_eq!(
            ExitKind::from_status(&status),
            ExitKind::Signal {
                signal: 9,
                core_dumped: false
            }
        );
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 101"])
            .status()
            .unwrap();
        assert_eq!(ExitKind::from_status(&status), ExitKind::Panic);
    }

    #[test]
    fn report_tail_keeps_the_panic_message_ahead_of_a_long_backtrace() {
        let mut lines: Vec<String> = (0..10).map(|i| format!("activity {i}")).collect();
        lines.push("thread 'main' (7) panicked at src/main.rs:3:10:".into());
        lines.push("called `Option::unwrap()` on a `None` value".into());
        lines.push("stack backtrace:".into());
        lines.extend((0..30).map(|i| format!("   {i}: frame")));

        let tail = report_tail(&lines, 5, 60);
        assert_eq!(tail.first().unwrap(), "activity 7", "3 lines of context");
        assert!(tail.iter().any(|l| l.contains("panicked at")));
        assert_eq!(tail.last().unwrap(), "   29: frame");

        // The cap bounds it (the panic header stays first-ish, the end is cut).
        let capped = report_tail(&lines, 5, 8);
        assert_eq!(capped.len(), 8);
        assert_eq!(capped[3], "thread 'main' (7) panicked at src/main.rs:3:10:");

        // No panic: the last plain_n lines.
        let plain: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
        assert_eq!(report_tail(&plain, 3, 60), vec!["l7", "l8", "l9"]);
        assert!(report_tail(&[], 3, 60).is_empty());
    }

    #[test]
    fn log_message_carries_status_tail_and_log_path() {
        let report = ExitReport {
            kind: ExitKind::Panic,
            tail: vec![
                "thread 'tokio-runtime-worker' panicked at src/liveview.rs:88:41:".into(),
                "called `Option::unwrap()` on a `None` value".into(),
            ],
            log_path: Some(PathBuf::from("/logs/connector-pick.log")),
        };
        assert_eq!(
            report.log_message("pick"),
            "connector 'pick' exited unexpectedly: exited with code 101 (Rust panic) — last 2 line(s) of its output (full output: /logs/connector-pick.log):\n    | thread 'tokio-runtime-worker' panicked at src/liveview.rs:88:41:\n    | called `Option::unwrap()` on a `None` value"
        );
        let silent = ExitReport {
            kind: ExitKind::Code(1),
            tail: vec![],
            log_path: None,
        };
        assert_eq!(
            silent.log_message("pick"),
            "connector 'pick' exited unexpectedly: exited with code 1 — it wrote no output before exiting"
        );
    }
}
