use std::path::{Path, PathBuf};

use crate::HubError;
use crate::ipc::IpcAddr;

/// A connector running as a child process, communicating over IPC.
pub struct IpcConnectorRunner {
    id: String,
    child: tokio::process::Child,
    ipc_addr: IpcAddr,
}

impl IpcConnectorRunner {
    /// Spawn a connector binary with `STRIKEHUB_SOCKET` set, then poll until
    /// the IPC endpoint is ready (or timeout).
    #[tracing::instrument(
        name = "connector.start",
        skip(env_vars),
        fields(
            connector.id = %id,
            outcome = tracing::field::Empty,
            startup_ms = tracing::field::Empty,
        )
    )]
    pub async fn start(
        id: &str,
        binary: &Path,
        env_vars: &[(String, String)],
    ) -> Result<Self, HubError> {
        let span = tracing::Span::current();
        let start = std::time::Instant::now();

        let ipc_addr = IpcAddr::for_connector(id);

        // Remove stale socket from a previous run (no-op on Windows)
        ipc_addr.cleanup();

        // Resolve the binary: a bare name is searched against dev workspace
        // builds, the runtime fetch cache, then the bundled sibling (see
        // `resolve_binary_in`). Explicit paths are used as-is.
        let resolved = resolve_binary(binary);

        let mut cmd = tokio::process::Command::new(&resolved);
        // A Finder or .desktop launch leaves StrikeHub with a minimal PATH.
        // Without this the connector cannot find docker or kubectl, even
        // though the preflight check does.
        #[cfg(not(windows))]
        if let Some(path) = crate::preflight::tool_search_path() {
            cmd.env("PATH", path);
        }
        cmd.env("STRIKEHUB_SOCKET", ipc_addr.to_env_string());
        for (k, v) in env_vars {
            cmd.env(k, v);
        }

        // Ensure tokio kills the child process if the Child handle is
        // dropped without an explicit wait/kill. This is the DIRECT-CHILD
        // backstop; the primary teardown since #115 is the process-tree
        // registry + group/Job-Object kill (sh_core::process::spawn_tracked
        // below and sh_core::process::teardown_process_tree on close),
        // which also reaches grandchildren and survives signal deaths.
        cmd.kill_on_drop(true);

        // Route the child's stdout+stderr to a per-connector log file next to
        // StrikeHub's own logs so the connector's tracing (e.g. the shell/PTY
        // spawn path, an interrupted download, a panic) is captured for
        // debugging and survives the connector dying. On Windows the desktop
        // app is a GUI-subsystem binary with no console, so inheriting stdio
        // would allocate a visible console window per connector; if the log
        // file can't be opened there, output goes to null. On Unix a failed
        // file capture falls back to inheriting the parent's stdio (the
        // previous behavior) rather than nulling the output. CREATE_NO_WINDOW
        // still suppresses the console on Windows.
        #[cfg(windows)]
        {
            match connector_log_file(id) {
                Some((path, out, err)) => {
                    tracing::info!("connector '{}' stdout/stderr → {}", id, path.display());
                    cmd.stdout(out);
                    cmd.stderr(err);
                }
                None => {
                    cmd.stdout(std::process::Stdio::null());
                    cmd.stderr(std::process::Stdio::null());
                }
            }
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        #[cfg(not(windows))]
        match connector_log_file(id) {
            Some((path, out, err)) => {
                tracing::info!("connector '{}' stdout/stderr → {}", id, path.display());
                cmd.stdout(out);
                cmd.stderr(err);
            }
            None => {
                // File capture failed (e.g. unwritable data dir) — keep the
                // previous behavior (inherited terminal) instead of nulling
                // the output.
                cmd.stdout(std::process::Stdio::inherit());
                cmd.stderr(std::process::Stdio::inherit());
            }
        }

        // On Unix, arrange for the child to receive SIGHUP when the parent
        // process dies. This is a backstop net for abrupt kills (SIGKILL,
        // OOM, crash) where Drop destructors never run — note the
        // pentest-agent IGNORES SIGHUP (issue #115 Linux repro: SigIgn has
        // bit 0), so the group kill / descendant walk in
        // sh_core::process is the real cleanup, not this.
        #[cfg(unix)]
        {
            // SAFETY: pre_exec runs in the forked child before exec. The
            // child's OWN process group is set separately via
            // process_group(0) in sh_core::process::spawn_tracked — see
            // there for the #115 tree-teardown rationale.
            unsafe {
                cmd.pre_exec(|| {
                    // On Linux, PR_SET_PDEATHSIG asks the kernel to send the
                    // specified signal to this process when its parent dies.
                    #[cfg(target_os = "linux")]
                    {
                        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGHUP);
                    }
                    // On macOS there is no PR_SET_PDEATHSIG equivalent, but
                    // kill_on_drop(true) and the Drop reap loop cover this case.
                    Ok(())
                });
            }
        }

        // Spawn with StrikeHub's child-lifecycle guarantees (issue #115):
        // unix — child leads its OWN process group and is registered in the
        // process-tree registry; windows — child is assigned to the shared
        // Job Object (KILL_ON_JOB_CLOSE). See sh_core::process::spawn_tracked.
        let child = crate::process::spawn_tracked(&mut cmd).map_err(|e| {
            span.record("outcome", "spawn_failed");
            span.record("startup_ms", start.elapsed().as_millis() as u64);
            HubError::Runner(format!("failed to spawn {}: {}", binary.display(), e))
        })?;

        tracing::info!(
            "spawned connector '{}' (pid={:?}, bin={}) → {}",
            id,
            child.id(),
            resolved.display(),
            ipc_addr
        );

        let runner = Self {
            id: id.to_string(),
            child,
            ipc_addr,
        };

        // Wait for the IPC endpoint to become ready (up to 15 s)
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut became_ready = false;
        loop {
            // Try a health check — on Unix this also implies the socket file exists,
            // on Windows the named pipe will accept connections once the child is ready.
            if runner.health_check().await {
                tracing::info!("connector '{}' is healthy", id);
                became_ready = true;
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!("connector '{}' did not become ready in time", id);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }

        span.record(
            "outcome",
            if became_ready {
                "ready"
            } else {
                "ready_timeout"
            },
        );
        span.record("startup_ms", start.elapsed().as_millis() as u64);

        Ok(runner)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn ipc_addr(&self) -> &IpcAddr {
        &self.ipc_addr
    }

    /// Backward-compat: return the IPC address as a `PathBuf`.
    pub fn socket_path(&self) -> PathBuf {
        self.ipc_addr.to_path_buf()
    }

    /// HTTP GET `/health` over IPC. Returns `true` on 200 OK.
    pub async fn health_check(&self) -> bool {
        match ipc_http_get(&self.ipc_addr, "/health").await {
            Ok((status, _body)) => status == 200,
            Err(_) => false,
        }
    }

    /// HTTP GET `/connector/info` over IPC.
    pub async fn fetch_info(&self) -> Option<(String, Option<String>)> {
        let (_status, body) = ipc_http_get(&self.ipc_addr, "/connector/info").await.ok()?;
        let json: serde_json::Value = serde_json::from_slice(&body).ok()?;
        let name = json.get("name")?.as_str()?.to_string();
        let icon = json.get("icon").and_then(|v| v.as_str()).map(String::from);
        Some((name, icon))
    }

    /// Kill the child process and clean up the IPC endpoint.
    pub async fn stop(&mut self) -> Result<(), HubError> {
        let _ = self.child.kill().await;
        self.ipc_addr.cleanup();
        tracing::info!("stopped connector '{}'", self.id);
        Ok(())
    }
}

impl Drop for IpcConnectorRunner {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        // Synchronously reap the child to prevent zombie processes.
        // Drop cannot be async, so spin briefly with try_wait.
        for _ in 0..20 {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                _ => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        self.ipc_addr.cleanup();
    }
}

/// Build the per-connector stdout/stderr log destination.
///
/// Returns the log path plus two independent `Stdio` handles (one for stdout,
/// one for stderr) both pointing at the same file, or `None` if the directory
/// or file can't be created (the caller then falls back to `Stdio::null()` on
/// Windows — where there is no console to inherit — or `Stdio::inherit()` on
/// Unix, where the inherited terminal remains a sensible last resort).
///
/// The file lives alongside StrikeHub's own logs
/// (`%LOCALAPPDATA%\StrikeHub\logs\connector-<id>.log` on Windows,
/// `~/.local/share/StrikeHub/logs/connector-<id>.log` on Linux,
/// `~/Library/Application Support/StrikeHub/logs/connector-<id>.log` on
/// macOS) and is rotated to `connector-<id>.prev.log` on each spawn, so a
/// respawn never truncates away the previous run's output — the crash
/// evidence — while keeping exactly one log per connector for the current
/// and the previous run.
fn connector_log_file(id: &str) -> Option<(PathBuf, std::process::Stdio, std::process::Stdio)> {
    let log_dir = crate::config::log_dir()?;
    connector_log_file_in(&log_dir, id)
}

/// Id-sanitization + open semantics, split from [`connector_log_file`] with an
/// explicit directory so they are unit-testable (mirrors the `resolve_binary_in`
/// pattern). Ids are normally simple slugs, but be defensive: characters that
/// could escape the directory or produce an invalid filename are replaced.
///
/// Failures (directory creation, open, handle duplication) return `None` —
/// the caller falls back to the platform default (inherited terminal on
/// unix, a null stream on windows) — but each failure is logged with its
/// error, so a silently-losing connector log is a visible `warn!` in
/// StrikeHub's own log.
pub(crate) fn connector_log_file_in(
    log_dir: &Path,
    id: &str,
) -> Option<(PathBuf, std::process::Stdio, std::process::Stdio)> {
    if let Err(e) = std::fs::create_dir_all(log_dir) {
        tracing::warn!(
            "could not create connector log dir {}: {e} — connector output will not be captured in the per-connector log file",
            log_dir.display()
        );
        return None;
    }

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
    let path = log_dir.join(format!("connector-{safe_id}.log"));

    // Rotate, never truncate: move the previous run's log to
    // `connector-<id>.prev.log` before opening the fresh file, so a respawn
    // (crash, host close, health-loop eviction ~9s after a death) cannot wipe
    // the crash evidence this file exists to preserve (issue #62). If the
    // rename fails, the open below appends instead — the previous run's
    // output is never overwritten either way.
    let prev = log_dir.join(format!("connector-{safe_id}.prev.log"));
    if path.exists()
        && let Err(e) = std::fs::rename(&path, &prev)
    {
        tracing::warn!(
            "could not rotate previous connector log {} → {} ({e}); appending to the existing file",
            path.display(),
            prev.display()
        );
    }
    let file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(
                "could not open connector log file {}: {e} — connector output will not be captured in the per-connector log file",
                path.display()
            );
            return None;
        }
    };
    // stdout and stderr need separate owned handles to the same file.
    let err = match file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(
                "could not duplicate the connector log file handle {}: {e} — connector output will not be captured in the per-connector log file",
                path.display()
            );
            return None;
        }
    };
    Some((
        path,
        std::process::Stdio::from(file),
        std::process::Stdio::from(err),
    ))
}

// ── Binary resolution ──────────────────────────────────────────────────

/// Resolve a binary path against the dev / fetch-cache / bundle search paths.
fn resolve_binary(binary: &Path) -> PathBuf {
    resolve_binary_in(
        binary,
        std::env::current_exe().ok(),
        &crate::connector_fetch::bin_cache_dir(),
    )
}

/// Resolve a bare binary name. Split from [`resolve_binary`] so the precedence
/// rules can be unit-tested with explicit `exe` / `cache_dir` inputs.
///
/// Precedence (highest first):
/// 1. Explicit path (contains a separator) — used as-is (expand `~`).
/// 2. Sibling Cargo workspace builds — local dev builds win during development.
///    Covers the side-by-side repo layout (e.g. `~/code/strike48/strikehub/`
///    and `~/code/strike48/pick/`).
/// 3. Runtime fetch cache (`~/.strike48/strikehub/bin/`) — the dynamically
///    fetched latest connector release. Preferred over the bundled binary so
///    new connector releases reach users without a StrikeHub rebuild.
/// 4. Sibling of the running executable — the binary bundled in the release
///    tarball. Acts as a first-run seed / offline fallback before the cache
///    has been populated by `connector_fetch`.
/// 5. Fall back to the bare name (OS PATH lookup).
fn resolve_binary_in(binary: &Path, exe: Option<PathBuf>, cache_dir: &Path) -> PathBuf {
    // Expand leading ~ to home directory.
    let binary = if let Some(rest) = binary.to_str().and_then(|s| s.strip_prefix("~/")) {
        if let Some(home) = dirs::home_dir() {
            home.join(rest)
        } else {
            binary.to_path_buf()
        }
    } else {
        binary.to_path_buf()
    };

    // 1. If the path already contains a separator it is explicit — use as-is.
    if binary.components().count() > 1 {
        if path_exists(&binary) {
            return with_exe(binary);
        }
        // Path that doesn't exist — still return it so the caller gets a clear
        // "not found" error from Command::spawn.
        tracing::warn!("binary path does not exist: {}", binary.display());
        return binary;
    }

    // 2. Sibling Cargo workspace builds (dev side-by-side repos).
    if let Some(found) = resolve_in_sibling_workspaces(exe.as_deref(), &binary) {
        return found;
    }

    // 3. Runtime fetch cache — the dynamic catalogue. Preferred over the
    //    bundled sibling so published connector releases reach users at runtime
    //    without a StrikeHub rebuild.
    let cache_candidate = cache_dir.join(&binary);
    if path_exists(&cache_candidate) {
        let resolved = with_exe(cache_candidate);
        tracing::info!(
            "resolved '{}' → {} (fetch cache)",
            binary.display(),
            resolved.display()
        );
        return resolved;
    }

    // 4. Sibling of the running executable — release bundle / first-run seed.
    if let Some(exe) = exe.as_deref()
        && let Some(exe_dir) = exe.parent()
    {
        let sibling = exe_dir.join(&binary);
        if path_exists(&sibling) {
            let resolved = with_exe(sibling);
            tracing::info!(
                "resolved '{}' → {} (bundled sibling)",
                binary.display(),
                resolved.display()
            );
            return resolved;
        }
    }

    // 5. Fall back to PATH lookup.
    binary
}

/// Scan sibling Cargo workspaces (up to 3 ancestor levels) for
/// `{dir}/target/{profile}/{binary}`. Returns the first match, preferring the
/// profile that matches the running executable and falling back to the other.
fn resolve_in_sibling_workspaces(exe: Option<&Path>, binary: &Path) -> Option<PathBuf> {
    // exe is typically …/target/{profile}/strikehub
    let target_profile_dir = exe?.parent()?;
    let workspace_root = target_profile_dir.parent()?.parent()?;

    let profile = target_profile_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("debug");
    let alt_profile = if profile == "debug" {
        "release"
    } else {
        "debug"
    };

    let mut ancestor = workspace_root.to_path_buf();
    for _ in 0..3 {
        ancestor = ancestor.parent()?.to_path_buf();
        if let Some(found) = scan_for_binary(&ancestor, profile, binary) {
            tracing::info!(
                "resolved '{}' using {} profile (matched current)",
                binary.display(),
                profile,
            );
            return Some(found);
        }
        if let Some(found) = scan_for_binary(&ancestor, alt_profile, binary) {
            tracing::warn!(
                "resolved '{}' using {} profile (cross-profile fallback, current is {})",
                binary.display(),
                alt_profile,
                profile,
            );
            return Some(found);
        }
    }
    None
}

/// Check whether a path exists; on Windows also accept the `.exe` variant.
fn path_exists(p: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        p.exists() || (p.extension().is_none() && p.with_extension("exe").exists())
    }
    #[cfg(not(target_os = "windows"))]
    {
        p.exists()
    }
}

/// On Windows, return the `.exe` variant when the bare path doesn't exist.
fn with_exe(p: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    if !p.exists() && p.extension().is_none() {
        let exe = p.with_extension("exe");
        if exe.exists() {
            return exe;
        }
    }
    p
}

/// Recursively scan a directory (1 level of subdirs) for `target/{profile}/{binary}`.
fn scan_for_binary(dir: &Path, profile: &str, binary: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let candidate = path.join("target").join(profile).join(binary);
        // Check for the candidate as-is, and with .exe on Windows.
        let found = if candidate.exists() {
            Some(candidate)
        } else if cfg!(target_os = "windows") && candidate.extension().is_none() {
            let exe = candidate.with_extension("exe");
            if exe.exists() { Some(exe) } else { None }
        } else {
            None
        };
        if let Some(resolved) = found {
            tracing::info!(
                "resolved '{}' → {} (sibling workspace)",
                binary.display(),
                resolved.display()
            );
            return Some(resolved);
        }
    }
    None
}

// ── IPC HTTP helpers ──────────────────────────────────────────────────

/// Perform an HTTP/1.1 GET request over IPC.
/// Returns `(status_code, body_bytes)`.
pub(crate) async fn ipc_http_get(
    addr: &IpcAddr,
    uri_path: &str,
) -> Result<(u16, Vec<u8>), anyhow::Error> {
    use http_body_util::BodyExt;
    use hyper::body::Bytes;
    use hyper_util::rt::TokioIo;

    let stream = crate::ipc::IpcStream::connect(addr).await?;
    let io = TokioIo::new(stream);

    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await?;
    tokio::spawn(async move {
        if let Err(e) = conn.await {
            tracing::debug!("IPC http connection error: {}", e);
        }
    });

    let req = hyper::Request::builder()
        .method("GET")
        .uri(uri_path)
        .header("Host", "localhost")
        .body(http_body_util::Empty::<Bytes>::new())?;

    let resp = sender.send_request(req).await?;
    let status = resp.status().as_u16();
    let body = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, body))
}

/// Full HTTP GET over IPC returning status, headers, and body.
/// Used by the bridge to proxy requests to connector processes.
pub async fn ipc_http_get_full(
    addr: &IpcAddr,
    uri_path: &str,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), anyhow::Error> {
    use http_body_util::BodyExt;
    use hyper::body::Bytes;
    use hyper_util::rt::TokioIo;

    let stream = crate::ipc::IpcStream::connect(addr).await?;
    let io = TokioIo::new(stream);

    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await?;
    tokio::spawn(async move {
        if let Err(e) = conn.await {
            tracing::debug!("IPC http connection error: {}", e);
        }
    });

    let req = hyper::Request::builder()
        .method("GET")
        .uri(uri_path)
        .header("Host", "localhost")
        .body(http_body_util::Empty::<Bytes>::new())?;

    let resp = sender.send_request(req).await?;
    let status = resp.status().as_u16();
    let headers: Vec<(String, String)> = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
        .collect();
    let body = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, headers, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Create a fresh, unique temp directory for a test.
    fn unique_tmp(label: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "strikehub-resolve-{}-{}-{}",
            label,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Create an empty file, making parent directories as needed.
    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"#!/bin/sh\n").unwrap();
    }

    const BIN: &str = "pentest-agent";

    /// The fix: a fetched binary in the cache must win over the binary bundled
    /// next to the executable (the release-tarball layout).
    #[test]
    fn cache_preferred_over_bundled_sibling() {
        let base = unique_tmp("cache-wins");
        let exe = base.join("install").join("strikehub");
        let bundled = base.join("install").join(BIN);
        let cache_dir = base.join("cache");
        touch(&bundled);
        touch(&cache_dir.join(BIN));

        let resolved = resolve_binary_in(Path::new(BIN), Some(exe), &cache_dir);
        assert_eq!(resolved, cache_dir.join(BIN));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// First-run / offline: with no cached binary, fall back to the bundled
    /// sibling next to the executable.
    #[test]
    fn bundled_sibling_used_when_cache_empty() {
        let base = unique_tmp("bundle-seed");
        let exe = base.join("install").join("strikehub");
        let bundled = base.join("install").join(BIN);
        let cache_dir = base.join("cache"); // intentionally empty
        touch(&bundled);
        std::fs::create_dir_all(&cache_dir).unwrap();

        let resolved = resolve_binary_in(Path::new(BIN), Some(exe), &cache_dir);
        assert_eq!(resolved, bundled);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Dev layout: a sibling Cargo-workspace build wins over the fetch cache so
    /// developers always run their locally built connector.
    #[test]
    fn sibling_workspace_beats_cache() {
        let base = unique_tmp("dev-wins");
        let exe = base
            .join("strikehub")
            .join("target")
            .join("debug")
            .join("strikehub");
        let workspace_bin = base.join("pick").join("target").join("debug").join(BIN);
        let cache_dir = base.join("cache");
        touch(&workspace_bin);
        touch(&cache_dir.join(BIN));

        let resolved = resolve_binary_in(Path::new(BIN), Some(exe), &cache_dir);
        assert_eq!(resolved, workspace_bin);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// An explicit path containing a separator is used as-is.
    #[test]
    fn explicit_path_passthrough() {
        let base = unique_tmp("explicit");
        let explicit = base.join("custom").join(BIN);
        touch(&explicit);
        let cache_dir = base.join("cache");

        let resolved = resolve_binary_in(&explicit, None, &cache_dir);
        assert_eq!(resolved, explicit);

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Nothing resolves: return the bare name unchanged for an OS PATH lookup.
    #[test]
    fn falls_back_to_bare_name() {
        let base = unique_tmp("path-fallback");
        let exe = base.join("install").join("strikehub");
        let cache_dir = base.join("cache");
        std::fs::create_dir_all(&cache_dir).unwrap();

        let resolved = resolve_binary_in(Path::new(BIN), Some(exe), &cache_dir);
        assert_eq!(resolved, Path::new(BIN));

        let _ = std::fs::remove_dir_all(&base);
    }

    /// Per-connector log file: the id is sanitized and the file is created in
    /// the log dir (issue #62). A respawn rotates the previous run to
    /// `connector-<id>.prev.log` instead of truncating it — the previous
    /// run's output must survive the next spawn.
    #[test]
    fn connector_log_file_sanitizes_id_and_rotates() {
        let dir = unique_tmp("connector-log");
        let path = dir.join("connector-pick.log");
        std::fs::write(&path, b"stale content from a previous run").unwrap();

        let (p, out, err) = connector_log_file_in(&dir, "pick").expect("log file handle");
        assert_eq!(p, path);
        // Drop both handles so the file closes before we inspect it.
        drop(out);
        drop(err);
        assert!(
            std::fs::read(&path).unwrap().is_empty(),
            "a fresh spawn must start an empty log"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("connector-pick.prev.log")).unwrap(),
            "stale content from a previous run",
            "the previous run's output must be rotated, not truncated"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Spawn a child wired to the captured stdio handles, print one line to
    /// stdout and one to stderr, and exit with `code` (a non-zero code stands
    /// in for a connector crash, e.g. a panic mid-download). Both streams go
    /// to the same file via the two handles — so the stderr line landing in
    /// the file pins the stderr routing, not just stdout. Blocks until reaped.
    fn run_captured_child(
        out: std::process::Stdio,
        err: std::process::Stdio,
        stdout_line: &str,
        stderr_line: &str,
        code: i32,
    ) {
        #[cfg(unix)]
        let (prog, args) = {
            let script = format!(
                "printf '%s\\n' '{stdout_line}'; printf '%s\\n' '{stderr_line}' >&2; exit {code}"
            );
            ("/bin/sh".to_string(), vec!["-c".to_string(), script])
        };
        #[cfg(not(unix))]
        let (prog, args) = (
            "cmd".to_string(),
            vec![
                "/c".to_string(),
                format!("echo {stdout_line} & echo {stderr_line} 1>&2 & exit /b {code}"),
            ],
        );
        std::process::Command::new(&prog)
            .args(&args)
            .stdout(out)
            .stderr(err)
            .spawn()
            .expect("spawn child")
            .wait()
            .expect("wait for child");
    }

    /// The child's output must land in the per-connector log file at the
    /// expected path — the file-handle half of issue #62: the path
    /// construction is right and the returned stdio handles really point at
    /// that file (both streams — the stderr line pins the second handle).
    /// This does NOT pin the `start()` routing itself — that the spawn in
    /// `start()` actually uses these handles — which the integration test in
    /// `tests/connector_log_route.rs` drives through the real path.
    #[test]
    fn connector_log_file_captures_child_output_at_expected_path() {
        let dir = unique_tmp("connector-log-route");
        let (path, out, err) = connector_log_file_in(&dir, "pick").expect("log file handle");
        assert_eq!(path, dir.join("connector-pick.log"));

        run_captured_child(out, err, "downloading 42%", "fatal: exploded", 0);

        let body = std::fs::read_to_string(&path).unwrap();
        assert!(
            body.contains("downloading 42%"),
            "child stdout must land in the per-connector log file, got: {body:?}"
        );
        assert!(
            body.contains("fatal: exploded"),
            "child stderr must land in the same per-connector log file, got: {body:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Write, crash, respawn: the previous (crashed) run's lines must still be
    /// readable via the rotated `connector-<id>.prev.log` after the next
    /// spawn, and the new run's output must go to the fresh file (issue #62:
    /// closing/crashing mid-activity leaves a record; the respawn must not
    /// wipe it).
    #[test]
    fn connector_log_rotation_keeps_crash_evidence_across_respawn() {
        let dir = unique_tmp("connector-log-rotate");

        // Run 1: the child writes progress, then crashes (non-zero exit).
        let (path1, out, err) = connector_log_file_in(&dir, "pick").expect("run 1 handle");
        run_captured_child(out, err, "downloading 42%", "fatal: exploded", 3);

        // Respawn: run 2 opens a fresh log for the same connector.
        let (path2, out, err) = connector_log_file_in(&dir, "pick").expect("run 2 handle");
        assert_eq!(path1, path2);
        run_captured_child(out, err, "run two progress", "run two warning", 0);

        // The crash evidence from run 1 survived the respawn, in the rotated
        // file — not truncated away.
        let prev = dir.join("connector-pick.prev.log");
        let prev_body = std::fs::read_to_string(&prev)
            .expect("rotated previous-run log must exist after respawn");
        assert!(
            prev_body.contains("downloading 42%"),
            "respawn must not wipe the crashed run's output, got: {prev_body:?}"
        );

        // Run 2's output went to the fresh log, not mixed into the old one.
        let cur = std::fs::read_to_string(&path2).unwrap();
        assert!(cur.contains("run two progress"), "got: {cur:?}");
        assert!(!cur.contains("downloading 42%"), "got: {cur:?}");

        // A third spawn rotates run 2 into prev (only the last two runs kept).
        let (_path3, out, err) = connector_log_file_in(&dir, "pick").expect("run 3 handle");
        drop(out);
        drop(err);
        let prev_body = std::fs::read_to_string(&prev).unwrap();
        assert!(prev_body.contains("run two progress"), "got: {prev_body:?}");
        assert!(!prev_body.contains("downloading 42%"), "got: {prev_body:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A hostile or odd connector id must never escape the log directory
    /// (path traversal) — every unsafe character becomes an underscore.
    #[test]
    fn connector_log_file_never_escapes_the_log_dir() {
        let dir = unique_tmp("connector-log-escape");
        let (p, out, err) = connector_log_file_in(&dir, "../../evil").expect("log file handle");
        drop(out);
        drop(err);
        // The exact sanitized name: all six non-alphanumeric characters in
        // "../../evil" become underscores — a weaker assert (e.g. only
        // `starts_with`) would miss a name that stays in the dir but is wrong.
        assert_eq!(p, dir.join("connector-______evil.log"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
