//! End-to-end pins for connector output capture (issues #57 and #62),
//! driven through the real [`sh_core::IpcConnectorRunner::start`] path:
//!
//! - the child's stdout AND stderr land in `connector-<id>.log` in
//!   StrikeHub's log directory (not an inherited terminal, not a null sink),
//!   framed by StrikeHub's start/exit markers;
//! - the same lines reach StrikeHub's tracing subscriber (= strikehub.log)
//!   under the `connector` target, which the Sentry layer filters out;
//! - the child gets `RUST_BACKTRACE=1`;
//! - an exit during startup is detected (start returns early instead of
//!   sitting out the 15 s readiness deadline) and reported with the exit
//!   status and the output tail.
//!
//! This lives in its own test target (its own process) so it can point
//! `XDG_DATA_HOME` at a private temp dir — `dirs::data_local_dir()` honours
//! it on Linux — without clobbering that variable for the parallel unit
//! tests in the lib target. Hence the Linux-only gate: on macOS and Windows
//! the log dir comes from the OS-specific data dir, not XDG_DATA_HOME, and
//! this test could neither steer it nor run hermetically.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tracing_subscriber::layer::SubscriberExt;

/// What reached the process-global subscriber: the formatted log text (as
/// strikehub.log's fmt layer would write it) and, per event, its target,
/// message and whether the Sentry filter predicate flags it as connector
/// output.
#[derive(Clone, Default)]
struct HostLog {
    text: Arc<Mutex<Vec<u8>>>,
    events: Arc<Mutex<Vec<(String, String, bool)>>>,
}

impl Write for HostLog {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.text.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for HostLog {
    type Writer = HostLog;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

struct EventTargets(HostLog);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for EventTargets {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Msg(String);
        impl tracing::field::Visit for Msg {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = format!("{v:?}");
                }
            }
        }
        let mut msg = Msg(String::new());
        event.record(&mut msg);
        let md = event.metadata();
        #[cfg(feature = "sentry")]
        let filtered = sh_core::sentry_init::is_connector_output(md);
        #[cfg(not(feature = "sentry"))]
        let filtered = md.target() == sh_core::connector_output::LOG_TARGET;
        self.0
            .events
            .lock()
            .unwrap()
            .push((md.target().to_string(), msg.0, filtered));
    }
}

/// The process-global subscriber, installed once (the only dispatcher in
/// this test binary, so no callsite-interest races with scoped ones).
fn host_log() -> &'static HostLog {
    static LOG: OnceLock<HostLog> = OnceLock::new();
    LOG.get_or_init(|| {
        let log = HostLog::default();
        let sub = tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(log.clone()),
            )
            .with(EventTargets(log.clone()));
        tracing::subscriber::set_global_default(sub).unwrap();
        log
    })
}

/// Private `XDG_DATA_HOME` for this test process; set exactly once so
/// `sh_core::log_dir()` (`dirs::data_local_dir()/StrikeHub/logs`) resolves
/// into a temp dir the test owns. `RUST_BACKTRACE` is removed from this
/// process so the backtrace assertion proves StrikeHub sets it (CI often
/// exports it globally, which the child would otherwise just inherit).
fn private_data_home() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("strikehub-log-route-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Process-private: this target runs in its own test binary, and the
        // OnceLock guarantees the writes happen exactly once — every test
        // calls this first, before reading either variable (SAFETY for the
        // unsafe env mutation).
        unsafe {
            std::env::set_var("XDG_DATA_HOME", &dir);
            std::env::remove_var("RUST_BACKTRACE");
        }
        dir
    })
}

fn fake_connector(name: &str, body: &str) -> PathBuf {
    let script = private_data_home().join(name);
    std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[tokio::test]
async fn start_captures_output_backtrace_env_and_the_startup_exit() {
    private_data_home();
    let host = host_log();
    // A fake connector that writes "activity" to stdout, a panic-style
    // message to stderr, echoes the backtrace setting it was given, then
    // exits like a Rust panic.
    let script = fake_connector(
        "fake-connector",
        "echo 'downloading 42%'\n\
         echo \"backtrace=$RUST_BACKTRACE\"\n\
         echo \"thread 'main' panicked at src/main.rs:1:1:\" >&2\n\
         exit 101",
    );

    let id = "pick-log-route";
    let started = Instant::now();
    let runner = sh_core::IpcConnectorRunner::start(id, &script, &[])
        .await
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "a connector that exits during startup must not hold start() for the whole readiness deadline (took {:?})",
        started.elapsed()
    );

    // The exit is classified and carries the output tail.
    let report = runner.exit_report().expect("the child has exited");
    // The health loop's once-only take: the first call surfaces the exit,
    // later ticks get nothing (one log entry + one UI notice per death).
    assert_eq!(runner.take_exit_report().await, Some(report.clone()));
    assert_eq!(runner.take_exit_report().await, None);
    assert_eq!(report.kind, sh_core::ExitKind::Panic);
    assert!(
        report
            .tail
            .iter()
            .any(|l| l == "thread 'main' panicked at src/main.rs:1:1:"),
        "exit report tail must include the final stderr line, got {:?}",
        report.tail
    );
    drop(runner);

    let log = sh_core::log_dir()
        .expect("log dir")
        .join(format!("connector-{id}.log"));
    assert_eq!(report.log_path.as_deref(), Some(log.as_path()));
    let body = std::fs::read_to_string(&log)
        .unwrap_or_else(|e| panic!("connector log file missing at {}: {e}", log.display()));
    assert!(
        body.contains("downloading 42%"),
        "the child's stdout must land in the per-connector log file, got: {body:?}"
    );
    assert!(
        body.contains("thread 'main' panicked at src/main.rs:1:1:"),
        "the child's stderr must land in the same per-connector log file, got: {body:?}"
    );
    // One pipe for both streams: the stdout line written before the stderr
    // panic line precedes it in the file.
    assert!(
        body.find("downloading 42%") < body.find("thread 'main' panicked"),
        "stdout and stderr lines must keep the order the connector wrote them, got: {body:?}"
    );
    assert!(
        body.contains("backtrace=1"),
        "the connector must be started with RUST_BACKTRACE=1, got: {body:?}"
    );
    assert!(
        body.starts_with("[strikehub] connector started at "),
        "the run must open with StrikeHub's start marker, got: {body:?}"
    );
    assert!(
        body.trim_end()
            .ends_with("[strikehub] run ended: exited with code 101 (Rust panic)"),
        "the run must close with the recorded exit, got: {body:?}"
    );

    // strikehub.log half: the connector's lines reach StrikeHub's own
    // subscriber, tagged with the connector, stderr at WARN.
    let text = String::from_utf8(host.text.lock().unwrap().clone()).unwrap();
    assert!(
        text.contains("WARN connector: thread 'main' panicked at src/main.rs:1:1: connector=\"pick-log-route\""),
        "the panic line must reach the host log attributed to the connector, got: {text}"
    );
    assert!(
        text.contains("INFO connector: downloading 42% connector=\"pick-log-route\""),
        "stdout lines must reach the host log, got: {text}"
    );
    // The startup exit is reported in the host log with status and tail.
    assert!(
        text.contains(
            "connector 'pick-log-route' exited unexpectedly: exited with code 101 (Rust panic)"
        ),
        "the startup exit must be logged with its status, got: {text}"
    );

    // Sentry filter: forwarded output is flagged (dropped from Sentry),
    // StrikeHub's own events are not.
    let events = host.events.lock().unwrap().clone();
    let forwarded: Vec<_> = events.iter().filter(|(t, _, _)| t == "connector").collect();
    assert!(
        forwarded.len() >= 3,
        "expected the forwarded lines as connector-target events, got: {events:?}"
    );
    assert!(forwarded.iter().all(|(_, _, f)| *f), "{events:?}");
    assert!(
        events
            .iter()
            .any(|(t, m, f)| t != "connector" && m.contains("exited unexpectedly") && !*f),
        "StrikeHub's own exit report must not be filtered as connector output: {events:?}"
    );
}
