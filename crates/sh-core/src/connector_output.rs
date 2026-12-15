//! Connector stdout/stderr capture (issues #57 and #62).
//!
//! Every managed connector's stdout and stderr are piped into StrikeHub (on
//! every platform — no more `Stdio::null()` on Windows or `Stdio::inherit()`
//! on Linux/macOS). Both streams share ONE pipe, so their lines keep the
//! order the connector wrote them in (what it was doing right before a
//! panic is the point). Each line is fanned out to three places:
//!
//! 1. StrikeHub's own `tracing` subscriber (target [`LOG_TARGET`], field
//!    `connector`), so a connector panic and its backtrace land in
//!    `strikehub.log` — the log customers already send us.
//! 2. A per-connector, size-capped log file next to `strikehub.log`
//!    (`connector-<id>.log`, previous part in `connector-<id>.prev.log`).
//! 3. An in-memory [`TailBuffer`], so an unexpected exit can be reported
//!    with the connector's last lines of output.
//!
//! StrikeHub also writes its own `[strikehub] …` marker lines into the
//! per-connector file (start, exit, stop), so the file alone tells how a run
//! ended — or that it never got an exit recorded because StrikeHub itself
//! was closed or killed while the connector was running.

use std::collections::VecDeque;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// `tracing` target for forwarded connector output lines.
pub const LOG_TARGET: &str = "connector";

/// Size cap of one connector log file. When a write would push the current
/// file past this, it is rotated to `connector-<id>.prev.log` and a fresh
/// file is started, so one connector never uses more than ~2× this on disk.
pub const LOG_CAP_BYTES: u64 = 10 * 1024 * 1024;

/// Lines kept in memory per connector for exit reports.
pub const TAIL_KEEP_LINES: usize = 200;

/// A line longer than this (no newline in sight) is split, so a connector
/// writing a huge unterminated blob cannot grow StrikeHub's memory unbounded.
pub const MAX_LINE_BYTES: usize = 8 * 1024;

/// Prefix of every line StrikeHub itself writes into a connector log file.
pub const HOST_MARKER: &str = "[strikehub]";

/// Marker text written when StrikeHub starts a connector run.
const MARK_STARTED: &str = "connector started";
/// Marker text written when a size-cap rotation continues a run in a new file.
const MARK_CONTINUED: &str = "log continued";
/// Marker text written when StrikeHub observed the run's end.
const MARK_ENDED: &str = "run ended";

/// True for the first line of a Rust panic report
/// (`thread 'main' (1234) panicked at src/main.rs:3:10:`).
pub fn is_panic_line(line: &str) -> bool {
    line.starts_with("thread '") && line.contains(" panicked at ")
}

// ── Line splitting ─────────────────────────────────────────────────────

/// Incremental byte → line splitter for a child stream.
///
/// Handles lines split across reads, `\r\n` endings, invalid UTF-8 (lossy)
/// and overlong lines (split at [`MAX_LINE_BYTES`]-style `max`).
#[derive(Debug)]
pub struct LineSplitter {
    buf: Vec<u8>,
    max: usize,
}

impl LineSplitter {
    pub fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            max: max.max(1),
        }
    }

    /// Feed a chunk; returns every line completed by it.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == b'\n' {
                out.push(self.take());
            } else {
                self.buf.push(b);
                if self.buf.len() >= self.max {
                    out.push(self.take());
                }
            }
        }
        out
    }

    /// End of stream: the unterminated remainder, if any.
    pub fn finish(&mut self) -> Option<String> {
        if self.buf.is_empty() {
            None
        } else {
            Some(self.take())
        }
    }

    fn take(&mut self) -> String {
        let mut s = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        if s.ends_with('\r') {
            s.pop();
        }
        s
    }
}

/// Remove ANSI escape sequences (colors from a connector's `tracing` fmt
/// layer, cursor movement) and other control characters except tab, so
/// `strikehub.log` and the connector file stay clean for grep/tail.
pub fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                // CSI: ESC [ params… final byte in '@'..='~'
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if ('@'..='~').contains(&n) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] … terminated by BEL or ESC \
                Some(']') => {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n == '\u{7}' {
                            break;
                        }
                        if n == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Two-character escape (ESC c, ESC 7, …)
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out
}

// ── Tail buffer ─────────────────────────────────────────────────────────

/// Bounded ring of a connector's most recent output lines.
#[derive(Debug, Clone)]
pub struct TailBuffer {
    lines: VecDeque<String>,
    cap: usize,
}

impl TailBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(cap.min(1024)),
            cap: cap.max(1),
        }
    }

    pub fn push(&mut self, line: String) {
        if self.lines.len() == self.cap {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    /// The last `n` lines, oldest first.
    pub fn last(&self, n: usize) -> Vec<String> {
        let skip = self.lines.len().saturating_sub(n);
        self.lines.iter().skip(skip).cloned().collect()
    }
}

// ── Size-capped per-connector log file ─────────────────────────────────

/// `connector-<id>.log` / `connector-<id>.prev.log` in `dir`, with the id
/// sanitized so a hostile or odd id can never escape the directory.
pub fn connector_log_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf) {
    let safe_id: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    (
        dir.join(format!("connector-{safe_id}.log")),
        dir.join(format!("connector-{safe_id}.prev.log")),
    )
}

/// True when a log ends inside a run StrikeHub started but never recorded an
/// end for — StrikeHub was closed or killed while the connector was running
/// (so any in-flight activity was interrupted). `log_tail` is the end of the
/// file; only the last host marker in it matters.
pub fn run_ended_without_exit_record(log_tail: &str) -> bool {
    let last_marker = log_tail
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix(HOST_MARKER).map(str::trim_start));
    matches!(last_marker, Some(m) if m.starts_with(MARK_STARTED) || m.starts_with(MARK_CONTINUED))
}

/// What opening a connector log for a new run found about the previous run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviousRun {
    /// No previous log, or the previous run's end was recorded.
    Recorded,
    /// The previous run has no recorded end (see
    /// [`run_ended_without_exit_record`]); a marker saying so was appended
    /// and the file rotated to this path.
    Unrecorded(PathBuf),
}

/// Size-capped connector log file. Opening it for a run rotates the previous
/// run's file to `.prev.log` (never truncating it — that is the crash
/// evidence); writing past [`LOG_CAP_BYTES`]-style `cap` rotates again.
///
/// StrikeHub owns the file handle (the child only has a pipe), which is what
/// makes mid-run rotation possible — including on Windows, where an open file
/// cannot be renamed.
#[derive(Debug)]
pub struct CappedLogFile {
    path: PathBuf,
    prev: PathBuf,
    file: Option<std::fs::File>,
    written: u64,
    cap: u64,
}

impl CappedLogFile {
    /// Open `connector-<id>.log` in `dir` for a new run. Errors are returned
    /// to the caller, which then keeps forwarding output to `strikehub.log`
    /// only.
    pub fn open_for_run(dir: &Path, id: &str, cap: u64) -> std::io::Result<(Self, PreviousRun)> {
        std::fs::create_dir_all(dir)?;
        let (path, prev) = connector_log_paths(dir, id);

        let mut previous = PreviousRun::Recorded;
        if path.exists() {
            if run_ended_without_exit_record(&read_end(&path, 4096)) {
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&path) {
                    let _ = writeln!(
                        f,
                        "{HOST_MARKER} {MARK_ENDED} without a recorded exit: StrikeHub was closed or stopped while this connector was running; any activity in progress was interrupted"
                    );
                }
                previous = PreviousRun::Unrecorded(prev.clone());
            }
            if let Err(e) = std::fs::rename(&path, &prev) {
                tracing::warn!(
                    "could not rotate previous connector log {} → {} ({e}); appending to the existing file",
                    path.display(),
                    prev.display()
                );
                if previous != PreviousRun::Recorded {
                    previous = PreviousRun::Unrecorded(path.clone());
                }
            }
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok((
            Self {
                path,
                prev,
                file: Some(file),
                written,
                cap: cap.max(1),
            },
            previous,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one line (a newline is added). Rotates first when the line
    /// would push a non-empty file past the cap.
    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        let needed = line.len() as u64 + 1;
        if self.written > 0 && self.written + needed > self.cap {
            self.rotate_for_cap()?;
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("connector log file is closed"))?;
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        self.written += needed;
        Ok(())
    }

    fn rotate_for_cap(&mut self) -> std::io::Result<()> {
        // Close before renaming: Windows cannot rename an open file.
        self.file = None;
        let renamed = std::fs::rename(&self.path, &self.prev);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)?;
        self.file = Some(file);
        self.written = 0;
        let prev_name = self
            .prev
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let note = match renamed {
            Ok(()) => format!(
                "{HOST_MARKER} {MARK_CONTINUED}: the earlier part of this run was moved to {prev_name} (size cap {} bytes)",
                self.cap
            ),
            // The cap is a hard bound: if the rename failed the file was
            // truncated above rather than allowed to grow.
            Err(e) => format!(
                "{HOST_MARKER} {MARK_CONTINUED}: size cap {} bytes reached and the earlier part could not be moved to {prev_name} ({e}); it was discarded",
                self.cap
            ),
        };
        let file = self.file.as_mut().expect("just opened");
        file.write_all(note.as_bytes())?;
        file.write_all(b"\n")?;
        self.written = note.len() as u64 + 1;
        Ok(())
    }
}

/// Up to the last `max` bytes of `path` as (lossy) text.
fn read_end(path: &Path, max: u64) -> String {
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

// ── Shared per-run capture state ────────────────────────────────────────

#[derive(Debug)]
struct OutputState {
    tail: TailBuffer,
    log: Option<CappedLogFile>,
    log_write_failed: bool,
    end_recorded: bool,
}

/// Capture state of one connector run, shared between the reader tasks and
/// the [`crate::IpcConnectorRunner`].
#[derive(Debug, Clone)]
pub struct ConnectorOutput {
    id: Arc<str>,
    log_path: Option<PathBuf>,
    state: Arc<Mutex<OutputState>>,
    readers: Arc<Mutex<Vec<std::thread::JoinHandle<()>>>>,
}

impl ConnectorOutput {
    /// Capture for connector `id`, persisting to `log` when one could be
    /// opened (`None` → `strikehub.log` + tail only).
    pub fn new(id: &str, log: Option<CappedLogFile>) -> Self {
        Self {
            id: Arc::from(id),
            log_path: log.as_ref().map(|l| l.path().to_path_buf()),
            state: Arc::new(Mutex::new(OutputState {
                tail: TailBuffer::new(TAIL_KEEP_LINES),
                log,
                log_write_failed: false,
                end_recorded: false,
            })),
            readers: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Open the per-connector log in `dir` for a new run and wrap it. A
    /// failure to open is logged and capture continues without the file.
    pub fn open_in(dir: Option<&Path>, id: &str) -> Self {
        let log = dir.and_then(|dir| match CappedLogFile::open_for_run(dir, id, LOG_CAP_BYTES) {
            Ok((log, previous)) => {
                if let PreviousRun::Unrecorded(prev) = previous {
                    tracing::warn!(
                        "connector '{id}': its previous run ended without a recorded exit — StrikeHub was closed or stopped while it was running, so any activity in progress was interrupted; that run's output is in {}",
                        prev.display()
                    );
                }
                Some(log)
            }
            Err(e) => {
                tracing::warn!(
                    "could not open the connector log for '{id}' in {}: {e} — its output goes to strikehub.log only",
                    dir.display()
                );
                None
            }
        });
        Self::new(id, log)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The per-connector log file, when one is being written.
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// Record one line of connector output: `strikehub.log` (via tracing),
    /// the per-connector file and the tail buffer. Lines are INFO; a Rust
    /// panic header is WARN so it stands out in strikehub.log.
    pub fn record(&self, raw: &str) {
        let line = strip_ansi(raw);
        // Target literal == LOG_TARGET (the macro needs a literal here).
        // Blank lines go to the file (they are part of the output's shape)
        // but not to strikehub.log, where they would be empty entries.
        if is_panic_line(&line) {
            tracing::warn!(target: "connector", connector = &*self.id, "{}", line)
        } else if !line.trim().is_empty() {
            tracing::info!(target: "connector", connector = &*self.id, "{}", line)
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(log) = st.log.as_mut()
            && let Err(e) = log.write_line(&line)
            && !st.log_write_failed
        {
            st.log_write_failed = true;
            tracing::warn!(
                "connector '{}': writing its log file failed ({e}); output continues in strikehub.log",
                self.id
            );
        }
        st.tail.push(line);
    }

    /// Write a `[strikehub] …` marker line into the per-connector file only.
    pub fn note(&self, text: &str) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(log) = st.log.as_mut() {
            let _ = log.write_line(&format!("{HOST_MARKER} {text}"));
        }
    }

    /// Mark the start of a run in the per-connector file.
    pub fn note_started(&self, detail: &str) {
        self.note(&format!("{MARK_STARTED} {detail}"));
    }

    /// Record how the run ended (once; later calls are no-ops and return
    /// `false`).
    pub fn note_ended(&self, how: &str) -> bool {
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.end_recorded {
                return false;
            }
            st.end_recorded = true;
        }
        self.note(&format!("{MARK_ENDED}: {how}"));
        true
    }

    /// The last `n` output lines, oldest first.
    pub fn tail(&self, n: usize) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .tail
            .last(n)
    }

    /// Pump `reader` (the child's output pipe) into this capture on a
    /// dedicated thread — a plain blocking pipe works the same on every
    /// platform, which async anonymous pipes do not (Windows).
    pub fn spawn_reader<R>(&self, reader: R)
    where
        R: Read + Send + 'static,
    {
        let out = self.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("connector-output-{}", self.id))
            .spawn(move || out.pump(reader));
        match spawned {
            Ok(handle) => self
                .readers
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(handle),
            Err(e) => tracing::warn!(
                "connector '{}': could not start its output reader: {e}",
                self.id
            ),
        }
    }

    /// Read `reader` to EOF, recording each line. Never stops early on a
    /// recording problem — a child blocked on a full pipe would hang.
    pub fn pump<R: Read>(&self, mut reader: R) {
        let mut splitter = LineSplitter::new(MAX_LINE_BYTES);
        let mut buf = vec![0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    for line in splitter.feed(&buf[..n]) {
                        self.record(&line);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    tracing::debug!("connector '{}' output read ended: {e}", self.id);
                    break;
                }
            }
        }
        if let Some(rest) = splitter.finish() {
            self.record(&rest);
        }
    }

    /// Wait (bounded) until the reader tasks have hit EOF, so a tail read
    /// right after the child exited includes its final lines. A grandchild
    /// still holding the pipe open makes this time out — harmless.
    pub async fn wait_drained(&self, timeout: std::time::Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let done = self
                .readers
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .all(|h| h.is_finished());
            if done || tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
}

/// `YYYY-MM-DD HH:MM:SS UTC` for `epoch_secs` (std-only: this workspace has
/// no time crate).
pub fn utc_timestamp(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let s = epoch_secs % 86_400;
    // Civil-from-days (H. Hinnant), valid for the whole u64-seconds range we
    // can meet here.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        s / 3600,
        (s % 3600) / 60,
        s % 60
    )
}

/// The current time as [`utc_timestamp`].
pub fn now_utc() -> String {
    utc_timestamp(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn unique_tmp(label: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "strikehub-output-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // ── line splitting ──

    #[test]
    fn splitter_joins_lines_split_across_reads_and_strips_crlf() {
        let mut s = LineSplitter::new(MAX_LINE_BYTES);
        assert!(s.feed(b"thread 'main' pan").is_empty());
        assert_eq!(
            s.feed(b"icked at src/x.rs:1\r\nnote: run with\n"),
            vec!["thread 'main' panicked at src/x.rs:1", "note: run with"]
        );
        assert_eq!(s.feed(b"no newline"), Vec::<String>::new());
        assert_eq!(s.finish().as_deref(), Some("no newline"));
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn splitter_bounds_an_unterminated_line() {
        let mut s = LineSplitter::new(4);
        assert_eq!(s.feed(b"abcdefghij"), vec!["abcd", "efgh"]);
        assert_eq!(s.finish().as_deref(), Some("ij"));
    }

    #[test]
    fn splitter_is_lossy_on_invalid_utf8() {
        let mut s = LineSplitter::new(64);
        assert_eq!(
            s.feed(b"ok \xff\xfe end\n"),
            vec!["ok \u{fffd}\u{fffd} end"]
        );
    }

    #[test]
    fn strip_ansi_removes_colors_and_controls() {
        assert_eq!(
            strip_ansi("\u{1b}[2m2026-12-07\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m pick: ready\u{7}"),
            "2026-12-07  INFO pick: ready"
        );
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}x\ty"), "x\ty");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    // ── tail ──

    #[test]
    fn tail_keeps_only_the_most_recent_lines_in_order() {
        let mut t = TailBuffer::new(3);
        for i in 1..=5 {
            t.push(format!("l{i}"));
        }
        assert_eq!(t.last(10), vec!["l3", "l4", "l5"]);
        assert_eq!(t.last(2), vec!["l4", "l5"]);
        assert!(t.last(0).is_empty());
    }

    // ── file ──

    #[test]
    fn log_paths_never_escape_the_log_dir() {
        let dir = Path::new("/logs");
        let (cur, prev) = connector_log_paths(dir, "../../evil");
        assert_eq!(cur, dir.join("connector-______evil.log"));
        assert_eq!(prev, dir.join("connector-______evil.prev.log"));
    }

    #[test]
    fn open_for_run_rotates_the_previous_run_instead_of_truncating_it() {
        let dir = unique_tmp("rotate");
        let path = dir.join("connector-pick.log");
        std::fs::write(
            &path,
            "downloading 42%\n[strikehub] run ended: exited with code 3\n",
        )
        .unwrap();

        let (log, previous) = CappedLogFile::open_for_run(&dir, "pick", 1024).unwrap();
        assert_eq!(log.path(), path);
        assert_eq!(previous, PreviousRun::Recorded);
        drop(log);
        assert!(std::fs::read(&path).unwrap().is_empty());
        assert!(
            std::fs::read_to_string(dir.join("connector-pick.prev.log"))
                .unwrap()
                .contains("downloading 42%")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_past_the_cap_rotate_so_the_file_stays_bounded() {
        let dir = unique_tmp("cap");
        let cap = 200;
        let (mut log, _) = CappedLogFile::open_for_run(&dir, "pick", cap).unwrap();
        for i in 0..100 {
            log.write_line(&format!("progress line {i:03}")).unwrap();
        }
        drop(log);
        let cur = std::fs::read_to_string(dir.join("connector-pick.log")).unwrap();
        let prev = std::fs::read_to_string(dir.join("connector-pick.prev.log")).unwrap();
        assert!(
            cur.len() as u64 <= cap,
            "current file {} > cap {cap}",
            cur.len()
        );
        assert!(
            prev.len() as u64 <= cap,
            "prev file {} > cap {cap}",
            prev.len()
        );
        assert!(
            cur.contains("progress line 099"),
            "newest line kept: {cur:?}"
        );
        assert!(cur.starts_with("[strikehub] log continued"), "{cur:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unrecorded_end_is_detected_from_the_last_host_marker() {
        let started = "[strikehub] connector started pid=1\ndownloading 42%\n";
        assert!(run_ended_without_exit_record(started));
        assert!(run_ended_without_exit_record(
            "[strikehub] log continued: …\ndownloading 99%\n"
        ));
        assert!(!run_ended_without_exit_record(&format!(
            "{started}[strikehub] run ended: exited with code 101\n"
        )));
        // A log without StrikeHub markers (older builds) proves nothing.
        assert!(!run_ended_without_exit_record("downloading 42%\n"));
        assert!(!run_ended_without_exit_record(""));
    }

    #[test]
    fn a_run_interrupted_by_host_close_is_marked_on_the_next_spawn() {
        let dir = unique_tmp("unrecorded");
        let (log, _) = CappedLogFile::open_for_run(&dir, "pick", 4096).unwrap();
        let out = ConnectorOutput::new("pick", Some(log));
        out.note_started("pid=42");
        out.record("downloading blackarch 42%");
        drop(out); // StrikeHub killed here: no end recorded

        let (_log, previous) = CappedLogFile::open_for_run(&dir, "pick", 4096).unwrap();
        let prev_path = dir.join("connector-pick.prev.log");
        assert_eq!(previous, PreviousRun::Unrecorded(prev_path.clone()));
        let prev = std::fs::read_to_string(&prev_path).unwrap();
        assert!(prev.contains("downloading blackarch 42%"), "{prev:?}");
        assert!(
            prev.trim_end()
                .ends_with("any activity in progress was interrupted"),
            "{prev:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── capture fan-out ──

    /// File + tail half of the fan-out. The strikehub.log half (tracing)
    /// is pinned in `tests/connector_log_route.rs`, which owns a global
    /// subscriber — a scoped one here races other tests' callsite interest.
    #[test]
    fn record_writes_the_file_and_tail_without_ansi() {
        let dir = unique_tmp("fanout");
        let (log, _) = CappedLogFile::open_for_run(&dir, "pick", 4096).unwrap();
        let out = ConnectorOutput::new("pick", Some(log));
        out.record("thread 'main' panicked at src/lib.rs:7:5:");
        out.record("\u{1b}[32mready\u{1b}[0m");

        let file = std::fs::read_to_string(dir.join("connector-pick.log")).unwrap();
        assert_eq!(file, "thread 'main' panicked at src/lib.rs:7:5:\nready\n");
        assert_eq!(
            out.tail(5),
            vec!["thread 'main' panicked at src/lib.rs:7:5:", "ready"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reader_drains_a_stream_including_the_unterminated_last_line() {
        let out = ConnectorOutput::new("pick", None);
        let data: &'static [u8] = b"one\ntwo\nthree";
        out.spawn_reader(data);
        out.wait_drained(std::time::Duration::from_secs(5)).await;
        assert_eq!(out.tail(10), vec!["one", "two", "three"]);
    }

    #[test]
    fn panic_headers_are_recognised() {
        assert!(is_panic_line(
            "thread 'main' (4242) panicked at src/main.rs:3:10:"
        ));
        assert!(is_panic_line(
            "thread 'tokio-runtime-worker' panicked at src/x.rs:1:1:"
        ));
        assert!(!is_panic_line("downloading 42%"));
        assert!(!is_panic_line("the thread 'x' panicked at nothing"));
    }

    #[test]
    fn note_ended_is_recorded_once() {
        let dir = unique_tmp("ended");
        let (log, _) = CappedLogFile::open_for_run(&dir, "pick", 4096).unwrap();
        let out = ConnectorOutput::new("pick", Some(log));
        assert!(out.note_ended("exited with code 3"));
        assert!(!out.note_ended("stopped by StrikeHub"));
        let file = std::fs::read_to_string(dir.join("connector-pick.log")).unwrap();
        assert_eq!(file, "[strikehub] run ended: exited with code 3\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn utc_timestamp_formats_calendar_dates() {
        assert_eq!(utc_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_timestamp(951_825_600), "2000-02-29 12:00:00 UTC");
        assert_eq!(utc_timestamp(1_796_687_999), "2026-12-07 23:59:59 UTC");
    }
}
