use crate::components::sidebar::ConnectorItem;
use crate::components::{
    AccountView, ContentArea, CustomConnector, LoginOverlay, NoticeStack, PickTosOverlay,
    PreflightOverlay, SetupConnector, Sidebar,
};
use crate::notices::{self, UiNotice};
use crate::theme;
#[cfg(feature = "desktop")]
use dioxus::desktop::use_window;
use dioxus::prelude::*;
#[cfg(not(feature = "desktop"))]
use sh_core::js_string_escape;
use sh_core::{
    AggregatePreflightResult, AuthManager, CheckStatus, ConnectorConfig, ConnectorProxy,
    ConnectorRuntime, ConnectorStatus, ConnectorTransport, DEFAULT_CONNECTOR_ID, HubConfig,
    IpcConnectorRunner, MatrixWsClient, StartFailure, WsRelay, all_manifests, detect_transport,
    fetch_connector_apps, fetch_tenant_id, init_allowlist, run_preflight_all, run_preflight_full,
    start_oauth_flow_with,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::oneshot;

/// Process-level storage for the OAuth callback server handle.
///
/// In server (liveview) mode, the Dioxus component is destroyed on browser
/// refresh, which drops the coroutine's local `prev_oauth_server` variable.
/// `JoinHandle::drop` detaches rather than cancels the task, so the old
/// callback server keeps running and holds its port indefinitely.
///
/// Storing the handle here ensures we can abort the old server when starting
/// a new OAuth flow or signing out, regardless of component lifecycle.
#[cfg(not(feature = "desktop"))]
fn oauth_server_store() -> &'static tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>> {
    static STORE: std::sync::OnceLock<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// Connector IDs hidden behind "Advanced" (easy mode ON). In easy mode these
/// are neither shown NOR started/registered — a connector the user can't see
/// must not be live on their tenant. Toggling easy mode off reveals + starts them.
const ADVANCED_CONNECTOR_IDS: &[&str] = &["kubestudio"];

/// True if `id` is an advanced connector gated behind easy mode.
fn is_advanced_connector(id: &str) -> bool {
    ADVANCED_CONNECTOR_IDS.contains(&id)
}

/// True if this connector should be included in preflight / start iterations.
///
/// Preflight/start applies to *managed* connectors that this StrikeHub actually
/// launches — external IPC-only connectors (`ipc-*`) are owned by another
/// process, and easy-mode-hidden connectors are neither shown nor started
/// (see [`ADVANCED_CONNECTOR_IDS`]). Including them in preflight causes a
/// 10-second wait for a connector that will never come up, followed by a
/// false-negative "not responding" tile for something the user can't even see.
fn is_managed_active_connector(id: &str, easy_on: bool) -> bool {
    !(id.starts_with("ipc-") || easy_on && is_advanced_connector(id))
}

/// True if setting connector `id`'s status to `next` would actually change the
/// connector list.
///
/// The connector-start effect reads the `connectors` signal, so any
/// `connectors.set()` re-fires the effect even when the value is unchanged
/// (Dioxus `set` has no equality check). Callers use this predicate to skip
/// no-op writes so the failure path converges instead of re-triggering itself
/// on every re-entry (issue #71: the unconditional set turned a broken auth
/// state into an effect feedback loop and a multi-hundred-million-event
/// Sentry storm).
fn status_will_change(connectors: &[ConnectorConfig], id: &str, next: ConnectorStatus) -> bool {
    connectors
        .iter()
        .find(|c| c.id == id)
        .is_some_and(|c| c.status != next)
}

/// Apply one health-check tick to `conn` (issue #62): flip the status from
/// the probe and maintain the mid-activity failure notice.
///
/// The notice is set exactly once, on the Online -> Offline transition —
/// the moment a running connector died (kill, crash, host-app close),
/// possibly mid-activity — and cleared when the connector comes back
/// Online. Steady offline ticks must NOT re-stamp it: the connector is the
/// same dead process, so re-stamping every 3 s would churn the UI and
/// re-log the same death. A `tracing::warn!` marks the transition in
/// strikehub.log so the UI notice has a log-side counterpart (review of
/// this PR).
///
/// The notice text is built by `notice` (the caller passes
/// [`offline_timestamp`]) so tests can substitute a counting clock.
///
/// Returns `true` on the Online -> Offline transition, so the caller can
/// raise the matching in-app notice exactly once.
fn apply_health_tick(
    conn: &mut ConnectorConfig,
    healthy: bool,
    notice: impl FnOnce() -> String,
) -> bool {
    let was_online = conn.status == ConnectorStatus::Online;
    conn.status = if healthy {
        ConnectorStatus::Online
    } else {
        ConnectorStatus::Offline
    };
    if was_online && !healthy {
        tracing::warn!(
            "[health-check] connector '{}' went Offline — if an activity was running it was interrupted; its stdout/stderr is preserved in its per-connector log",
            conn.id
        );
        conn.offline_notice = Some(format!("went offline at {} UTC", notice()));
        true
    } else {
        if healthy {
            // Back online: a stale "went offline" notice no longer
            // describes this connector.
            conn.offline_notice = None;
        }
        false
    }
}

/// Record an observed connector exit on its config (issue #62): Offline,
/// with the exit status and time as the offline-screen notice. Replaces a
/// plain "went offline" notice from an earlier tick — the exit is the
/// more specific account of the same death.
fn apply_exit(conn: &mut ConnectorConfig, report: &sh_core::ExitReport, at_utc: &str) {
    conn.status = ConnectorStatus::Offline;
    conn.offline_notice = Some(format!("{} at {at_utc} UTC", report.kind.describe()));
}

/// The start-failure mark for a failed spawn (issue #62, decided where the
/// spawn fails): when the binary fetch was `Unavailable`, that fetch failure
/// is the root cause of the failed spawn, so the more specific
/// `BinaryUnavailable` mark is recorded; otherwise the generic `SpawnFailed`
/// error. Deciding at spawn — rather than at fetch time — keeps a connector
/// that crashed while running on a working (bundled) binary from being
/// marked unavailable when the effect re-fires: the health loop evicts the
/// runner before the re-fire, so a fetch-time "no live runner" guard cannot
/// tell "never started" from "just crashed".
fn spawn_failure_mark(fetch: Option<&sh_core::EnsureResult>, spawn_error: String) -> StartFailure {
    match fetch {
        Some(sh_core::EnsureResult::Unavailable(reason)) => {
            StartFailure::BinaryUnavailable(reason.clone())
        }
        _ => StartFailure::SpawnFailed(spawn_error),
    }
}

/// UTC `HH:MM:SS` for `epoch_secs`. Pure (takes the epoch) so it is unit-
/// testable; std-only on purpose — this workspace has no time crate, and a
/// UTC label avoids local-timezone arithmetic (the caller says "UTC").
fn utc_hhmmss(epoch_secs: u64) -> String {
    let s = epoch_secs % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// Current time as a UTC `HH:MM:SS` string for connector offline notices
/// (issue #62).
fn offline_timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    utc_hhmmss(secs)
}

/// Human-readable reason for a connector start failure (issue #62), shown on
/// the connector's offline screen. Preflight renders its own richer wording;
/// this is the short form for the main UI.
fn start_failure_message(f: &StartFailure) -> String {
    match f {
        StartFailure::NoCredentials => {
            "no credentials available and no registration token could be created — sign out and sign back in"
                .to_string()
        }
        StartFailure::BinaryUnavailable(reason) => format!("binary unavailable: {reason}"),
        StartFailure::SpawnFailed(err) => format!("launch failed: {err}"),
    }
}

/// Connector IDs for which the "cannot authenticate" warning has already been
/// emitted in the current failure episode. Process-level static: a component
/// remount (e.g. browser refresh in server mode) must not re-warn about the
/// same ongoing failure. The flag is cleared when the connector starts
/// successfully, so a later failure episode warns again.
fn auth_failure_warned() -> &'static std::sync::Mutex<HashSet<String>> {
    static WARNED: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
        std::sync::OnceLock::new();
    WARNED.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
}

/// True if the cannot-authenticate warning for `id` has not been emitted yet
/// in this failure episode.
fn auth_failure_warn_due(id: &str) -> bool {
    auth_failure_warned()
        .lock()
        .is_ok_and(|warned| !warned.contains(id))
}

/// Record that the cannot-authenticate warning was emitted for `id`.
fn mark_auth_failure_warned(id: &str) {
    if let Ok(mut warned) = auth_failure_warned().lock() {
        warned.insert(id.to_string());
    }
}

/// Clear the failure-episode flag for `id` (called when the connector starts
/// successfully, so the next failure episode warns again).
fn clear_auth_failure_warned(id: &str) {
    if let Ok(mut warned) = auth_failure_warned().lock() {
        warned.remove(id);
    }
}

/// How long a connector that failed to authenticate (no saved credentials
/// and OTT mint unavailable) is skipped for OTT minting before the next
/// re-fire attempts the mint again.
///
/// Without this backoff, the 3s health-check tick re-fires the
/// connector-start effect unconditionally (it re-sets the `connectors`
/// signal without an equality check), so a broken gateway OTT endpoint was
/// re-polled with one failed HTTP POST per tick per connector — the Sep
/// 24-28 OTT outage turned that into ~20 failed POSTs/min/connector
/// (~28.8k/day). A 5-minute window bounds that to one attempt per 5 minutes
/// while keeping reconnect latency acceptable: when the gateway recovers, a
/// connector starts on the next re-fire after the window elapses (worst
/// case ~5 minutes late, versus a re-attempt every 3 seconds before).
const OTT_MINT_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(300);

/// Connector ID → timestamp of its last failed start attempt (the one that
/// left it unable to authenticate). Process-level static: a component
/// remount must not reset the backoff. Bounded by the number of distinct
/// connector IDs (small, manifest-driven), so no eviction is needed.
fn ott_mint_cooldowns()
-> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static COOLDOWNS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    COOLDOWNS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Decide whether an OTT mint may be attempted for connector `id` at `now`.
///
/// Returns `false` (skip the mint) only when a failure for `id` was
/// recorded less than `cooldown` ago; the window is anchored at the
/// recorded failure time and is not refreshed by re-checks. A connector
/// with no recorded failure is always mintable. The window is re-armed
/// only by a fresh recorded failure (see [`record_ott_failure`]) and is
/// cleared when the connector starts successfully (see
/// [`clear_ott_failure`]).
///
/// Pure with respect to its arguments (no globals, `now` is injected) so
/// the window behavior is unit-testable.
fn ott_mint_allowed(
    cooldowns: &mut std::collections::HashMap<String, std::time::Instant>,
    id: &str,
    now: std::time::Instant,
    cooldown: std::time::Duration,
) -> bool {
    match cooldowns.get(id) {
        Some(last_failure) => now
            .checked_duration_since(*last_failure)
            .is_some_and(|elapsed| elapsed >= cooldown),
        // No recorded failure (or a future timestamp, which cannot happen
        // with a monotonic clock): allow the attempt.
        None => true,
    }
}

/// Record a failed start attempt for `id`, arming its OTT-mint cooldown.
fn record_ott_failure(id: &str, at: std::time::Instant) {
    if let Ok(mut cooldowns) = ott_mint_cooldowns().lock() {
        cooldowns.insert(id.to_string(), at);
    }
}

/// Clear the recorded failure for `id` (called when the connector starts
/// successfully, so a later failure episode backs off from scratch).
fn clear_ott_failure(id: &str) {
    if let Ok(mut cooldowns) = ott_mint_cooldowns().lock() {
        cooldowns.remove(id);
    }
}

/// Thread-safe overrides for connector env values that are resolved at runtime
/// (dynamic transport URL, custom Studio URL). Previously these were written to
/// the process-global environment via `unsafe std::env::set_var`, which is UB on
/// the multi-threaded tokio runtime StrikeHub actually uses (concurrent getenv
/// on worker threads). We keep them in a locked map instead and overlay them in
/// `matrix_env_vars()`, so no global env mutation is needed.
fn runtime_env_overrides() -> &'static std::sync::RwLock<std::collections::HashMap<String, String>>
{
    static OVERRIDES: std::sync::OnceLock<
        std::sync::RwLock<std::collections::HashMap<String, String>>,
    > = std::sync::OnceLock::new();
    OVERRIDES.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
}

/// Snapshot the managed connectors' runtime state for the preflight checks.
fn connector_runtimes(
    connectors: &[ConnectorConfig],
    runners: &HashMap<String, IpcConnectorRunner>,
    easy_on: bool,
) -> Vec<ConnectorRuntime> {
    connectors
        .iter()
        .filter(|c| is_managed_active_connector(&c.id, easy_on))
        .map(|c| ConnectorRuntime {
            id: c.id.clone(),
            name: c.display_name.clone(),
            status: c.status,
            process_running: runners.contains_key(&c.id),
            start_failure: c.start_failure.clone(),
        })
        .collect()
}

/// Set a runtime env override (thread-safe; replaces the old `set_var`).
fn set_runtime_env(key: &str, val: &str) {
    if let Ok(mut m) = runtime_env_overrides().write() {
        m.insert(key.to_string(), val.to_string());
    }
}

/// Forward environment variables to the connector child process.
///
/// These are read directly from the StrikeHub process env so they're available
/// immediately at connector startup (before AuthManager is initialised).
///
/// Forwarded:
///   TENANT_ID           — Matrix tenant
///   STRIKE48_TENANT     — alias for TENANT_ID
///   STRIKE48_API_URL    — Strike48 HTTP API
///   STRIKE48_URL        — Matrix gateway WSS URL (for registration)
///   INSTANCE_ID         — stable connector instance name
///   MATRIX_TLS_INSECURE — accept self-signed certs
///   KUBESTUDIO_AI       — enable AI features in the connector
///   KUBESTUDIO_MODE     — permission mode (read/write)
fn matrix_env_vars() -> Vec<(String, String)> {
    const FORWARD_KEYS: &[&str] = &[
        "TENANT_ID",
        "STRIKE48_TENANT",
        "STRIKE48_API_URL",
        "STRIKE48_URL",
        "INSTANCE_ID",
        "MATRIX_TLS_INSECURE",
        "KUBESTUDIO_AI",
        "KUBESTUDIO_MODE",
    ];

    // Default for STRIKE48_API_URL only. STRIKE48_URL is set dynamically
    // by transport detection at startup, so no static default is needed.
    let defaults: &[(&str, &str)] = &[("STRIKE48_API_URL", AuthManager::DEFAULT_API_URL)];

    let mut vars: Vec<(String, String)> = FORWARD_KEYS
        .iter()
        .filter_map(|&key| std::env::var(key).ok().map(|val| (key.to_string(), val)))
        .collect();

    // Overlay runtime overrides (dynamic transport URL, custom Studio URL) set
    // via `set_runtime_env` — these replace the process-env value for the key,
    // matching the old `set_var` precedence without mutating global env.
    if let Ok(overrides) = runtime_env_overrides().read() {
        for (key, val) in overrides.iter() {
            vars.retain(|(k, _)| k != key);
            vars.push((key.clone(), val.clone()));
        }
    }

    for &(key, default) in defaults {
        if !vars.iter().any(|(k, _)| k == key) {
            vars.push((key.to_string(), default.to_string()));
        }
    }

    // On Windows, set HOME for child connectors so the SDK OttProvider can
    // locate ~/.strike48 for key/credential storage.  Prefer LOCALAPPDATA
    // (e.g. C:\Users\<user>\AppData\Local) because:
    //  - USERPROFILE root may be restricted by Controlled Folder Access or
    //    antivirus on consumer Windows editions.
    //  - LOCALAPPDATA is always writable and is the idiomatic location for
    //    per-user application data on Windows.
    //  - StrikeHub already writes its own logs to LOCALAPPDATA.
    #[cfg(windows)]
    if !vars.iter().any(|(k, _)| k == "HOME") {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            vars.push(("HOME".to_string(), local));
        } else if let Ok(profile) = std::env::var("USERPROFILE") {
            vars.push(("HOME".to_string(), profile));
        }
    }

    vars
}

/// Normalize and validate a Studio URL. Returns `Some(url)` if valid
/// (http/https scheme, non-empty host), or `None` if invalid.
fn validate_studio_url(raw: &str) -> Option<String> {
    let mut u = raw.trim().to_string();
    if u.is_empty() {
        return None;
    }
    if !u.starts_with("http://") && !u.starts_with("https://") {
        u = format!("https://{}", u);
    }
    u = u.trim_end_matches('/').to_string();
    if !u.starts_with("https://") && !u.starts_with("http://") {
        return None;
    }
    let host_part = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("http://"))
        .unwrap_or("");
    if host_part.is_empty() || host_part.starts_with('/') {
        return None;
    }
    // Reject URLs with userinfo (user:pass@host) to prevent confusion attacks.
    // Also reject percent-encoded %40 which decodes to @ in URL parsers.
    if let Some(before_slash) = host_part.split('/').next()
        && (before_slash.contains('@') || before_slash.to_lowercase().contains("%40"))
    {
        return None;
    }
    // Reject excessively long URLs.
    if u.len() > 2048 {
        return None;
    }
    Some(u)
}

/// Helper: rebuild the connectors list from setup + custom state and persist.
fn sync_config(
    setup_connectors: &[SetupConnector],
    custom_connectors: &[CustomConnector],
    hub_config: &mut Signal<HubConfig>,
    connectors: &mut Signal<Vec<ConnectorConfig>>,
) {
    let enabled: Vec<_> = setup_connectors
        .iter()
        .filter(|c| c.enabled)
        .map(|c| c.manifest.id.as_ref())
        .collect();
    tracing::info!(
        "[sync_config] called: setup_connectors={} (enabled: {:?}), custom_connectors={}, existing_connectors={}",
        setup_connectors.len(),
        enabled,
        custom_connectors.len(),
        connectors.read().len()
    );
    // Snapshot runtime state (fetched name, icon, online status) before rebuilding.
    // sync_config recreates ConnectorConfigs from HubConfig which doesn't carry
    // the display_name/icon fetched at runtime from /connector/info.
    let existing: HashMap<String, ConnectorConfig> = connectors
        .read()
        .iter()
        .map(|c| (c.id.clone(), c.clone()))
        .collect();

    let mut cfg = hub_config.read().clone();
    cfg.connectors.clear();

    for c in setup_connectors {
        if c.enabled {
            cfg.connectors.insert(
                c.manifest.id.to_string(),
                sh_core::ConnectorEntry {
                    display_name: Some(c.manifest.name.to_string()),
                    binary: c.manifest.binary_hint.as_deref().map(|s| s.to_string()),
                    port: c.manifest.default_port,
                    icon: c.manifest.icon.to_string(),
                    auto_start: true,
                    enabled: true,
                    transport: c.manifest.default_transport,
                    socket_path: None,
                    instance_ids: Default::default(),
                },
            );
        }
    }

    for c in custom_connectors {
        let id = format!("ipc-{}", sh_core::slug_from_path(&c.socket_path));
        cfg.connectors.insert(
            id,
            sh_core::ConnectorEntry {
                display_name: Some(c.name.clone()),
                binary: None,
                port: 0,
                icon: "app".to_string(),
                auto_start: false,
                enabled: true,
                transport: ConnectorTransport::Ipc,
                socket_path: Some(c.socket_path.clone()),
                instance_ids: Default::default(),
            },
        );
    }

    cfg.setup_complete = true;
    let _ = cfg.save();
    // Studio URL not yet known at setup time; instance IDs will be
    // filled in by ensure_instance_ids() after sign-in.
    let studio = cfg.studio_url.clone().unwrap_or_default();
    let mut new_connectors = cfg.to_connectors(&studio);

    // Restore runtime state for connectors that were already online with
    // fetched info — avoids clobbering names/icons from /connector/info.
    for conn in new_connectors.iter_mut() {
        if let Some(prev) = existing.get(&conn.id) {
            conn.status = prev.status;
            conn.start_failure = prev.start_failure.clone();
            conn.offline_notice = prev.offline_notice.clone();
            conn.display_name = prev.display_name.clone();
            conn.icon = prev.icon.clone();
        }
    }

    hub_config.set(cfg);
    connectors.set(new_connectors);
}

/// `(oneshot receiver, studio-url slug, record)` handed from the sign-in
/// flow to the persistence effect.
pub(crate) type PendingAttributionReport = (
    tokio::sync::oneshot::Receiver<Result<(), String>>,
    String,
    sh_core::AttributionRecord,
);

/// Persists completed PLG download-attribution reports.
///
/// Owns the `use_effect` that drains the pending-report handoff signal and
/// writes the record into the hub config. Extracted from `App` so the signal
/// wiring is drivable by a `VirtualDom` test: in dioxus-signals 0.6.3 a
/// write-only effect (`take()` with no read) never re-fires, which silently
/// dropped the record and made `needs_report` re-report on every launch
/// (jtomek's review on #133, verified with a VirtualDom harness).
/// Which persist step `AttributionPersistence` runs after a successful
/// report: `Real` saves the hub config to disk, `NoOp` lets the VirtualDom
/// test drive the wiring without touching the config path. (A fn-pointer
/// prop was the first shape, but the generated props PartialEq compares
/// function addresses, which clippy rejects.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttributionPersistSink {
    Real,
    /// Only constructed by the VirtualDom test (cfg(test)); the lib build
    /// legitimately never runs the no-op sink.
    #[allow(
        dead_code,
        reason = "test-only sink; see the VirtualDom set-then-persist test"
    )]
    NoOp,
}

#[component]
fn AttributionPersistence(
    pending: Signal<Option<PendingAttributionReport>>,
    hub_config: Signal<HubConfig>,
    persist: AttributionPersistSink,
) -> Element {
    use_effect(move || {
        // Read before taking: in dioxus-signals 0.6.3 `take()` is
        // `with_mut(std::mem::take)` — a write, and writes do not subscribe
        // an effect. Only reads do. Without this read the effect has no
        // dependencies: it runs once at mount, sees `None`, and never fires
        // again when the sign-in flow sets the tuple.
        if pending.read().is_none() {
            return;
        }
        let Some((report_rx, slug, record)) = pending.take() else {
            return;
        };
        spawn(async move {
            match report_rx.await {
                Ok(Ok(())) => {
                    tracing::info!(
                        "PLG download attribution recorded ({} {} {})",
                        record.product,
                        record.version,
                        record.platform
                    );
                    let mut cfg = hub_config.write();
                    cfg.attribution.insert(slug, record);
                    let persist_result = match persist {
                        AttributionPersistSink::Real => persist_hub_config(&mut cfg),
                        AttributionPersistSink::NoOp => Ok(()),
                    };
                    if let Err(e) = persist_result {
                        tracing::warn!(
                            "failed to persist attribution record, will re-report next launch: {e}"
                        );
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!(
                        "PLG download attribution report failed, will retry next launch: {e}"
                    );
                }
                Err(_) => {
                    tracing::warn!("PLG download attribution report task was cancelled");
                }
            }
        });
    });
    rsx! {}
}

/// `AttributionPersistence`'s production persist step.
fn persist_hub_config(cfg: &mut HubConfig) -> Result<(), sh_core::HubError> {
    cfg.save()
}

#[component]
pub fn App() -> Element {
    // First-run stability: clamp the initial window to the monitor's
    // available (work) area so the consent footer is visible even on a
    // 1280x800 panel — project-management#380 (375 finding 8). Runs exactly
    // once, after the window exists (use_effect re-fires are a no-op via the
    // Once guard inside the effect body).
    #[cfg(feature = "desktop")]
    {
        let window = use_window();
        use_effect(move || {
            static DONE: std::sync::Once = std::sync::Once::new();
            DONE.call_once(|| crate::window_fit::apply(&window.window));
        });
    }

    let mut hub_config = use_signal(|| {
        let mut cfg = HubConfig::load().unwrap_or_else(|_| HubConfig {
            setup_complete: false,
            pick_tos_accepted: false,
            connectors: Default::default(),
            instance_ids: Default::default(),
            studio_url: None,
            easy_mode: None,
            allowlist: Default::default(),
            dynamic_connectors: Vec::new(),
            attribution: Default::default(),
        });
        // Initialise the global allowlist from config (or compile-time defaults).
        let config_sources = if cfg.allowlist.sources.is_empty() {
            None
        } else {
            Some(cfg.allowlist.sources.as_slice())
        };
        init_allowlist(config_sources);
        // Merge manifest defaults so that saved configs pick up transport
        // and binary changes when the code is upgraded.
        cfg.apply_manifest_defaults(&all_manifests(&cfg));
        // Instance IDs are generated lazily after the studio URL is known
        // (in the sign-in effect). Don't call ensure_instance_ids here.
        cfg
    });
    // Completed PLG attribution reports waiting to be persisted, handed off
    // from the sign-in flow (the network report itself runs on a tokio task
    // so it can never block sign-in; the hub-config signal handle is not
    // Send, so persistence happens in a Dioxus task spawned from this
    // top-level effect — see the effect below and the sign-in flow).
    let mut attribution_report_pending = use_signal(|| None::<PendingAttributionReport>);
    let mut connectors = use_signal(move || {
        let cfg = hub_config.read();
        let studio = cfg.studio_url.clone().unwrap_or_default();
        cfg.to_connectors(&studio)
    });
    let mut active_id = use_signal(|| None::<String>);
    let mut proxy_port = use_signal(|| None::<u16>);
    let mut proxy_handle = use_signal(|| None::<ConnectorProxy>);
    let mut ws_bridge_port = use_signal(|| None::<u16>);
    let mut ws_relay_handle = use_signal(|| None::<WsRelay>);
    let mut auth_manager = use_signal(|| None::<AuthManager>);
    let mut is_signed_in = use_signal(|| false);
    let mut signing_in = use_signal(|| false);
    // Login URL of the in-flight OAuth flow (embeds the bound callback
    // port), surfaced in the waiting state's "Open sign-in page again" /
    // "Copy sign-in link" actions (Strike48/project-management#379).
    let mut sign_in_url = use_signal(|| Option::<String>::None);
    // Sender half of the in-flight flow's cancel channel; None when idle.
    let mut cancel_sign_in = use_signal(|| Option::<oneshot::Sender<()>>::None);
    let mut sign_in_error: Signal<Option<String>> = use_signal(|| None);
    let mut auth_version = use_signal(|| 0u32);
    // Matrix app address discovered via connectorApps GraphQL after sign-in.
    // Used to route content through /app-content/{address}/ for sandbox tokens.
    let mut matrix_app_address = use_signal(|| None::<String>);

    // Show setup on first launch only; returning users go straight to connectors
    let mut show_setup = use_signal(move || !hub_config.read().setup_complete);

    // Show account details view when the profile icon is clicked.
    let mut show_account = use_signal(|| false);

    // Dev mode: show the "Add Connector" form in Settings only when STRIKEHUB_DEV is set.
    let dev_mode = use_signal(|| std::env::var("STRIKEHUB_DEV").is_ok());

    // Easy mode: persisted user choice > build-time default. When on, only the
    // primary connector is shown and the rest (e.g. KubeStudio) are gated behind
    // the Advanced toggle. Reactive signal so toggling swaps the sidebar live.
    let mut easy_mode = use_signal(move || sh_core::resolve_easy_mode(hub_config.peek().easy_mode));

    // Persistent WS client for GraphQL queries (shared with preflight).
    let mut ws_client_signal: Signal<Option<Arc<MatrixWsClient>>> = use_signal(|| None);

    // Preflight check state: aggregate results for all enabled connectors.
    // Runs automatically after sign-in; dismissed via Continue/Skip.
    let mut preflight_result: Signal<Option<AggregatePreflightResult>> = use_signal(|| None);
    let mut preflight_checking = use_signal(|| false);
    let mut preflight_dismissed = use_signal(|| false);

    // Register a "connector" asset handler so that connector content can be served
    // through the dioxus:// scheme (which passes the hardcoded navigation handler).
    // URLs like dioxus://index.html/connector/{id}/liveview are routed here.
    #[cfg(feature = "desktop")]
    dioxus::desktop::use_asset_handler("connector", move |request, responder| {
        // The request URI path is e.g. /connector/kubestudio/liveview
        let uri = request.uri().clone();
        let path = uri.path();
        let stripped = path.strip_prefix("/connector/").unwrap_or(path);
        // Preserve query string for the bridge
        let connector_uri = match uri.query() {
            Some(q) => format!("connector://{}?{}", stripped, q),
            None => format!("connector://{}", stripped),
        };

        tokio::spawn(async move {
            let Some(state) = crate::get_bridge_state() else {
                let resp = http::Response::builder()
                    .status(500)
                    .body(Vec::from("bridge state not initialised"))
                    .unwrap();
                responder.respond(resp);
                return;
            };

            let (status, headers, body) =
                sh_core::bridge::handle_bridge_request(state, &connector_uri).await;

            let mut builder = http::Response::builder().status(status);
            for (k, v) in &headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            let resp = builder.body(body).unwrap();
            responder.respond(resp);
        });
    });

    // Shared hover state between sidebar and content tiles
    let mut hovered_id = use_signal(|| None::<String>);

    // Runners keyed by connector id
    let mut runners: Signal<HashMap<String, IpcConnectorRunner>> = use_signal(HashMap::new);
    // Connector-failure notices shown over the UI (issue #62).
    let mut ui_notices: Signal<Vec<UiNotice>> = use_signal(Vec::new);

    // Mutex to prevent race conditions when starting connectors
    let starting_lock: Signal<Arc<tokio::sync::Mutex<HashSet<String>>>> =
        use_signal(|| Arc::new(tokio::sync::Mutex::new(HashSet::new())));

    // Setup state: all connectors (builtin + dynamic) with enable toggles
    let setup_connectors: Signal<Vec<SetupConnector>> = use_signal(move || {
        let cfg = hub_config.read();
        all_manifests(&cfg)
            .into_iter()
            .map(|m| {
                let enabled = cfg
                    .connectors
                    .get(m.id.as_ref())
                    .map(|e| e.enabled)
                    .unwrap_or(true);
                SetupConnector {
                    manifest: m.clone(),
                    enabled,
                }
            })
            .collect()
    });

    // Custom connectors (user-specified IPC sockets for externally-managed services)
    let mut custom_connectors: Signal<Vec<CustomConnector>> = use_signal(move || {
        let cfg = hub_config.read();
        cfg.connectors
            .iter()
            .filter(|(id, _)| id.starts_with("ipc-"))
            .filter_map(|(id, e)| {
                let socket_path = e.socket_path.clone()?;
                Some(CustomConnector {
                    name: e.display_name.clone().unwrap_or_else(|| id.clone()),
                    socket_path,
                })
            })
            .collect()
    });

    // Start proxy + WsRelay on mount.
    // Auth is deferred — user clicks "Sign In" to complete the OAuth flow.
    // Precedence for the initial URL: persisted config > env var > compiled default.
    //
    // In server (liveview) mode, the Dioxus component is re-created on every
    // browser refresh.  The bridge state (`OnceLock<SharedBridgeState>`) and
    // the tokio tasks running the proxy / WsRelay survive across refreshes,
    // so we check if an authenticated AuthManager already exists there and
    // restore from it instead of creating a blank one every time.
    use_effect(move || {
        spawn(async move {
            // ── Server mode: try to restore from bridge state ──────────
            #[cfg(not(feature = "desktop"))]
            {
                if let Some(bridge) = crate::get_bridge_state() {
                    let guard = bridge.read().await;
                    if let Some(ref existing_auth) = guard.auth
                        && existing_auth.is_authenticated()
                    {
                        let restored_auth = existing_auth.clone();
                        let restored_proxy_port = guard.proxy_port;
                        let restored_ws_port = guard.ws_bridge_port;
                        drop(guard);

                        tracing::info!(
                            "[server-restore] Restoring authenticated session from previous browser connection"
                        );

                        proxy_port.set(restored_proxy_port);
                        ws_bridge_port.set(restored_ws_port);
                        auth_manager.set(Some(restored_auth.clone()));

                        // Restore tenant/instance env and sign-in state.
                        // TENANT_ID was set in process env during the
                        // original sign-in and persists across refreshes.
                        let api_url = restored_auth.matrix_url().to_string();
                        hub_config.write().ensure_instance_ids(&api_url);
                        let refreshed = hub_config.read().to_connectors(&api_url);
                        connectors.set(refreshed);

                        // Re-create the WS client for GraphQL queries.
                        match MatrixWsClient::connect(restored_auth.clone()).await {
                            Ok(ws) => {
                                let ws = Arc::new(ws);
                                tracing::info!("[server-restore] MatrixWsClient reconnected");
                                ws_client_signal.set(Some(ws));
                            }
                            Err(e) => {
                                tracing::warn!(
                                    "[server-restore] Failed to reconnect MatrixWsClient: {}",
                                    e
                                );
                            }
                        }

                        // Mark connectors that are still alive on their
                        // IPC sockets in the starting_lock so the
                        // connector-start effect's existing guards skip
                        // them instead of trying to re-spawn duplicates.
                        {
                            let current = connectors.read().clone();
                            let lock = starting_lock.read().clone();
                            let mut starting = lock.lock().await;
                            for conn in &current {
                                if conn.id.starts_with("ipc-") {
                                    continue;
                                }
                                if check_health_ipc(&conn.ipc_addr()).await {
                                    tracing::info!(
                                        "[server-restore] '{}' still healthy, marking as started",
                                        conn.id
                                    );
                                    starting.insert(conn.id.clone());
                                    // Re-register socket in bridge state
                                    // (sockets map may have been cleared
                                    // if auth was recycled).
                                    if let Some(bridge) = crate::get_bridge_state() {
                                        bridge
                                            .write()
                                            .await
                                            .sockets
                                            .insert(conn.id.clone(), conn.ipc_addr());
                                    }
                                }
                            }
                        }

                        is_signed_in.set(true);
                        // Skip preflight on restore — it already ran on
                        // the original sign-in.
                        preflight_dismissed.set(true);
                        // Auto-select default connector if it exists in the registry
                        let manifests = all_manifests(&hub_config.read());
                        if manifests.iter().any(|m| m.id == DEFAULT_CONNECTOR_ID) {
                            active_id.set(Some(DEFAULT_CONNECTOR_ID.to_string()));
                            show_setup.set(false);
                            tracing::info!(
                                "[server-restore] Auto-selected default connector: {}",
                                DEFAULT_CONNECTOR_ID
                            );
                        } else {
                            tracing::error!(
                                "[server-restore] DEFAULT_CONNECTOR_ID '{}' not found in registry, showing connector selection",
                                DEFAULT_CONNECTOR_ID
                            );
                        }
                        tracing::info!("[server-restore] Session restored, connectors may resume");
                        return;
                    }
                }
            }

            let auth = {
                let saved_url = hub_config
                    .read()
                    .studio_url
                    .as_deref()
                    .and_then(validate_studio_url);
                if let Some(url) = saved_url {
                    let tls_insecure = std::env::var("MATRIX_TLS_INSECURE")
                        .map(|v| v == "true" || v == "1")
                        .unwrap_or(false);
                    AuthManager::new(url, tls_insecure)
                } else {
                    AuthManager::from_env()
                }
            };
            let Some(auth) = auth else {
                tracing::info!("Auth proxy disabled (no API URL configured)");
                return;
            };

            // Start ConnectorProxy immediately (works with empty token;
            // token is read dynamically on each request).
            match ConnectorProxy::start(auth.clone()).await {
                Ok(p) => {
                    proxy_port.set(Some(p.port()));
                    proxy_handle.set(Some(p));
                }
                Err(e) => {
                    tracing::error!("Failed to start auth proxy: {}", e);
                }
            }

            // Update bridge state with auth info + proxy port
            if let Some(bridge) = crate::get_bridge_state() {
                let mut guard = bridge.write().await;
                guard.auth = Some(auth.clone());
                guard.proxy_port = *proxy_port.peek();
            }

            // Start WsRelay (single WebSocket bridge for IPC connectors)
            let bridge = crate::get_bridge_state().cloned();
            if let Some(bridge) = bridge {
                match WsRelay::start(bridge, Some(auth.clone())).await {
                    Ok(relay) => {
                        let port = relay.port();
                        ws_bridge_port.set(Some(port));
                        ws_relay_handle.set(Some(relay));
                        if let Some(bs) = crate::get_bridge_state() {
                            bs.write().await.ws_bridge_port = Some(port);
                        }
                        tracing::info!("WsRelay started on port {}", port);
                    }
                    Err(e) => {
                        tracing::error!("Failed to start WsRelay: {}", e);
                    }
                }
            }

            // Auto-detect the best transport (gRPC vs WebSocket) at startup
            // so the logs show the probing immediately and STRIKE48_URL is
            // ready before sign-in completes.
            let api_url = auth.matrix_url().to_string();
            let tls_insecure = auth.tls_insecure();
            let transport = detect_transport(&api_url, tls_insecure).await;
            tracing::info!(
                "Startup transport: {} ({})",
                transport.url(),
                transport.scheme
            );
            // Thread-safe runtime override (no global env mutation): connectors
            // pick this up via matrix_env_vars() when they start.
            set_runtime_env("STRIKE48_URL", transport.url());

            auth_manager.set(Some(auth));
        });
    });

    // Background connector binary update check (desktop only).
    // Delays 30 seconds after mount, then checks for newer releases.
    // Downloads are for next restart — never interrupts running connectors.
    #[cfg(feature = "desktop")]
    use_effect(move || {
        spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            tracing::info!("[connector-update] background update check starting");
            let manifests = sh_core::all_manifests(&hub_config.read());
            let results = sh_core::ensure_all_connector_binaries(&manifests).await;
            for (id, result) in &results {
                match result {
                    sh_core::EnsureResult::AlreadyCurrent(_) => {
                        tracing::debug!("[connector-update] '{}': up-to-date", id);
                    }
                    sh_core::EnsureResult::Downloaded(p) => {
                        tracing::info!(
                            "[connector-update] '{}': updated to {} (will use on next restart)",
                            id,
                            p.display()
                        );
                    }
                    sh_core::EnsureResult::FallbackStale(_, reason) => {
                        tracing::debug!("[connector-update] '{}': stale ({})", id, reason);
                    }
                    sh_core::EnsureResult::Unavailable(reason) => {
                        tracing::debug!("[connector-update] '{}': unavailable ({})", id, reason);
                    }
                }
            }
        });
    });

    // Auto-start builtin connectors that were enabled from a previous session.
    // Register custom IPC connectors in bridge state (they're externally managed).
    // Uses read() so the effect re-runs when connectors are populated (e.g. after
    // first-launch setup completes via sync_config). The contains_key guard on
    // runners prevents double-starting connectors that are already running.
    //
    // Auth is always configured (default API URL is baked in), so always
    // delay connector startup until sign-in completes. This ensures
    // TENANT_ID / STRIKE48_TENANT are available in the environment.
    use_effect(move || {
        let signed_in = *is_signed_in.read();
        if !signed_in {
            tracing::debug!("[connector-start] effect fired but not signed in, skipping");
            return;
        }
        let current = connectors.read().clone();
        // Read easy_mode here so this effect re-runs when it toggles: flipping
        // easy mode OFF re-fires and starts the now-revealed advanced connectors.
        let easy_on = *easy_mode.read();
        let setup_complete = hub_config.read().setup_complete;
        tracing::info!(
            "[connector-start] effect fired: signed_in={}, setup_complete={}, connector_count={}, connectors=[{}]",
            signed_in,
            setup_complete,
            current.len(),
            current
                .iter()
                .map(|c| format!("{}({:?})", c.id, c.status))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if current.is_empty() {
            tracing::warn!(
                "[connector-start] connectors list is EMPTY — nothing to start. sync_config may not have been called yet."
            );
        }
        spawn(async move {
            // Fetch connector binaries before starting connectors (desktop
            // only).  Uses a static OnceCell so the first caller runs the
            // download and concurrent re-fires of this effect *wait* for it
            // to finish rather than racing ahead to spawn.
            //
            // Module-static (lives past the block below) so the spawn
            // failure handler further down can see which fetch outcome
            // applies to a connector — the mark decision happens where the
            // spawn fails (issue #62).
            #[cfg(feature = "desktop")]
            static FETCH_RESULTS: tokio::sync::OnceCell<Vec<(String, sh_core::EnsureResult)>> =
                tokio::sync::OnceCell::const_new();
            #[cfg(feature = "desktop")]
            {
                // Awaited for its side effect: the first caller runs the
                // download and concurrent re-fires wait for it to finish
                // rather than racing ahead to spawn. The results themselves
                // are read from the static where the spawn fails.
                let _ = FETCH_RESULTS
                    .get_or_init(|| async {
                        tracing::info!(
                            "[connector-start] fetching connector binaries before start"
                        );
                        let manifests = sh_core::all_manifests(&hub_config.read());
                        let results = sh_core::ensure_all_connector_binaries(&manifests).await;
                        for (id, result) in &results {
                            match result {
                                sh_core::EnsureResult::Downloaded(p) => {
                                    tracing::info!(
                                        "[connector-start] '{}': downloaded to {}",
                                        id,
                                        p.display()
                                    );
                                }
                                sh_core::EnsureResult::AlreadyCurrent(_) => {
                                    tracing::debug!(
                                        "[connector-start] '{}': already up-to-date",
                                        id
                                    );
                                }
                                sh_core::EnsureResult::FallbackStale(_, reason) => {
                                    tracing::warn!(
                                        "[connector-start] '{}': using stale binary ({})",
                                        id,
                                        reason
                                    );
                                }
                                sh_core::EnsureResult::Unavailable(reason) => {
                                    tracing::warn!(
                                        "[connector-start] '{}': binary unavailable ({})",
                                        id,
                                        reason
                                    );
                                }
                            }
                            // Surface failed downloads in the UI too, not
                            // only in the log (issue #62).
                            if let Some(n) = notices::fetch_failure_notice(id, result) {
                                notices::upsert_notice(&mut ui_notices.write(), n);
                            }
                        }
                        results
                    })
                    .await;

                // Binary fetch failures are surfaced on the connectors where
                // they matter — a failed spawn (see `spawn_failure_mark`
                // below): an unavailable binary is the root cause of that
                // failed spawn (issue #62). Deliberately NOT marked at fetch
                // time: after a crash the health loop evicts the runner
                // before the effect re-fires, so a fetch-time mark would land
                // on a connector that was just running on a working (bundled)
                // binary and show "binary unavailable" wrongly on its next
                // offline.
            }

            let mut env_vars = matrix_env_vars();
            // Override STRIKE48_API_URL so the connector's chat panel routes
            // API calls through our proxy (which proxies /api/v1alpha
            // → /v1alpha/graphql with Keycloak JWT as ?token= param).
            let Some(pp) = *proxy_port.peek() else {
                tracing::warn!(
                    "[connector-start] proxy_port is None — auth proxy not running, skipping connector startup"
                );
                return;
            };
            env_vars.push((
                "STRIKE48_API_URL".into(),
                format!("http://127.0.0.1:{}", pp),
            ));

            // Pass the best auth token to connector processes so their
            // chat panel can use it immediately at mount time (via
            // std::env::var("MATRIX_AUTH_TOKEN") fallback in WorkspaceApp).
            // This bypasses the document::eval() polling path that fails
            // on Windows WebView2.
            if let Some(ref auth) = *auth_manager.peek() {
                let token = auth.api_token();
                if !token.is_empty() {
                    env_vars.push(("MATRIX_AUTH_TOKEN".into(), token));
                }
            }

            // Lazily fetched set of registered connector types from Matrix.
            // Only queried once if any connector needs a stale-credential check.
            let mut registered_types: Option<std::collections::HashSet<String>> = None;

            for conn in &current {
                // In easy mode, advanced connectors (KubeStudio) are hidden — do
                // NOT start/register them. A connector the user can't see must not
                // be live on their tenant. Revealed when easy mode is toggled off
                // (this effect re-runs on that toggle).
                if easy_on && is_advanced_connector(&conn.id) {
                    tracing::debug!(
                        "[connector-start] '{}' gated by easy mode, skipping",
                        conn.id
                    );
                    continue;
                }

                // Custom IPC connectors are externally managed — just register
                // their socket in bridge state so the protocol handler can reach them.
                if conn.id.starts_with("ipc-") {
                    if let Some(bridge) = crate::get_bridge_state() {
                        bridge
                            .write()
                            .await
                            .sockets
                            .insert(conn.id.clone(), conn.ipc_addr());
                    }
                    continue;
                }

                // Check if already running
                if runners.read().contains_key(&conn.id) {
                    tracing::debug!(
                        "[connector-start] '{}' already in runners, skipping",
                        conn.id
                    );
                    continue;
                }

                // Acquire lock and check if another task is already starting this connector
                let lock = starting_lock.read().clone();
                let mut starting = lock.lock().await;

                // Double-check after acquiring lock (another task may have started it)
                if starting.contains(&conn.id) || runners.read().contains_key(&conn.id) {
                    tracing::debug!(
                        "[connector-start] '{}' already starting or in runners (post-lock), skipping",
                        conn.id
                    );
                    continue;
                }

                // Mark as starting to prevent race condition
                starting.insert(conn.id.clone());
                drop(starting); // Release lock early

                let Some(ref binary) = conn.binary else {
                    tracing::warn!(
                        "IPC connector '{}' has no binary configured, skipping",
                        conn.id
                    );
                    // Remove from starting set
                    let mut starting = lock.lock().await;
                    starting.remove(&conn.id);
                    continue;
                };
                let binary_path = std::path::PathBuf::from(binary);
                let mut conn_env = env_vars.clone();

                // Ensure connectors inherit the TLS-insecure flag even when
                // it wasn't set as an env var on the StrikeHub process itself.
                if let Some(ref auth) = *auth_manager.peek()
                    && auth.tls_insecure()
                    && !conn_env.iter().any(|(k, _)| k == "MATRIX_TLS_INSECURE")
                {
                    conn_env.push(("MATRIX_TLS_INSECURE".into(), "true".into()));
                }

                // If this connector has saved credentials but is NOT
                // registered on Matrix (e.g. the app was removed/recreated
                // server-side), delete the stale credentials and rotate the
                // instance ID so the server treats it as a brand-new connector
                // (removed instances are permanently rejected by the gateway).
                // The registered_types set is fetched lazily (once).
                let mut conn_instance_id = conn.instance_id.clone();
                if sh_core::ott::has_saved_credentials(&conn.id, &conn_instance_id) {
                    if registered_types.is_none() {
                        let ws = ws_client_signal.read().clone();
                        registered_types = Some(if let Some(ref auth) = *auth_manager.peek() {
                            fetch_connector_apps(auth, ws.as_deref())
                                .await
                                .into_iter()
                                .filter_map(|app| app.connector_type)
                                .collect()
                        } else {
                            std::collections::HashSet::new()
                        });
                    }
                    let sdk_type = sh_core::ott::sdk_connector_type(&conn.id);
                    if !registered_types.as_ref().unwrap().contains(sdk_type) {
                        tracing::warn!(
                            "[connector-start] '{}' has saved credentials but is not registered on Matrix — clearing stale credentials and rotating instance ID",
                            conn.id
                        );
                        sh_core::ott::clear_saved_credentials(&conn.id, &conn_instance_id);

                        // Rotate instance ID so the gateway treats this as a
                        // new connector (removed instances are blocked).
                        if let Some(ref auth) = *auth_manager.peek() {
                            let studio = auth.matrix_url().to_string();
                            if let Some(new_id) =
                                hub_config.write().rotate_instance_id(&conn.id, &studio)
                            {
                                conn_instance_id = new_id;
                            }
                        }
                    }
                }

                // Set the (possibly rotated) instance ID for the connector.
                conn_env.push(("INSTANCE_ID".into(), conn_instance_id.clone()));

                // Create a per-connector OTT when no saved credentials exist.
                // Each OTT is single-use, so every connector that needs to
                // register gets its own token.  Connectors with valid saved
                // credentials will authenticate via private_key_jwt instead.
                //
                // Previously deregistered connectors also get an OTT here
                // because the instance ID was rotated above — the server
                // treats the rotated ID as a brand-new connector, so the
                // DeregisteredStore block on the old ID doesn't apply.
                // Track whether this connector can authenticate to the gateway.
                // Saved credentials (private_key_jwt) count; otherwise it needs a
                // freshly minted OTT. If neither is available we must NOT spawn it
                // — a connector that can't authenticate would come up unable to
                // talk to the gateway and silently fail (looks started, isn't).
                let has_saved = sh_core::ott::has_saved_credentials(&conn.id, &conn_instance_id);
                let mut can_authenticate = has_saved;
                if !has_saved && let Some(ref auth) = *auth_manager.peek() {
                    let jwt = auth.token();
                    if !jwt.is_empty() {
                        // Per-connector failure cooldown (issue #71): if a
                        // recent start attempt for this connector failed to
                        // mint an OTT, skip the mint for the rest of the
                        // window. The health-check effect re-sets the
                        // `connectors` signal every 3s unconditionally and
                        // re-fires this effect, so without the gate a broken
                        // gateway OTT endpoint would take one failed POST
                        // per tick per connector. The failure is recorded on
                        // a failed mint and cleared on a successful start, so
                        // healthy connectors are never suppressed.
                        let mint_due = {
                            let mut cooldowns = ott_mint_cooldowns()
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            ott_mint_allowed(
                                &mut cooldowns,
                                &conn.id,
                                std::time::Instant::now(),
                                OTT_MINT_COOLDOWN,
                            )
                        };
                        if mint_due {
                            let sdk_type = sh_core::ott::sdk_connector_type(&conn.id);
                            match sh_core::ott::create_pre_approved_token(
                                auth.matrix_url(),
                                &jwt,
                                auth.tls_insecure(),
                                sdk_type,
                            )
                            .await
                            {
                                Ok(ott) => {
                                    can_authenticate = true;
                                    tracing::info!(
                                        "[connector-start] OTT created for '{}' auto-registration (tenant_id={:?})",
                                        conn.id,
                                        ott.tenant_id
                                    );
                                    // Prefer the authoritative personal tenant from
                                    // the pre-approve response over the separately
                                    // queried fetch_tenant_id value, so connectors
                                    // register under the correct PLG tenant.
                                    if let Some(tenant) = ott.tenant_id.as_deref() {
                                        // Scope the tenant to THIS connector's env only.
                                        // (No global set_var: it was both unsound on the
                                        // multi-threaded runtime and would leak the last
                                        // connector's tenant into every later connector.)
                                        conn_env.retain(|(k, _)| {
                                            k != "STRIKE48_TENANT" && k != "TENANT_ID"
                                        });
                                        conn_env
                                            .push(("STRIKE48_TENANT".into(), tenant.to_string()));
                                        conn_env.push(("TENANT_ID".into(), tenant.to_string()));
                                    }
                                    conn_env.push((
                                        "STRIKE48_REGISTRATION_TOKEN".into(),
                                        ott.token_json,
                                    ));
                                }
                                Err(e) => {
                                    // Arm the per-connector cooldown: the next
                                    // re-fires skip the mint until it elapses.
                                    record_ott_failure(&conn.id, std::time::Instant::now());
                                    tracing::warn!(
                                        "[connector-start] Failed to create OTT for '{}': {e} (retrying after {}s cooldown)",
                                        conn.id,
                                        OTT_MINT_COOLDOWN.as_secs()
                                    );
                                }
                            }
                        }
                    }
                }

                // Don't spawn a connector that can neither use saved credentials
                // nor register via a fresh OTT — it can't authenticate, so treat
                // this as a hard start failure (surface it, free the lock) rather
                // than launching a process that silently can't reach the gateway.
                //
                // This path re-enters on every effect re-fire (any subscribed
                // signal change, including the 3s health-check tick that
                // re-sets the connectors signal unconditionally), so three
                // guards keep it from becoming an event/log/network storm
                // (issue #71):
                //
                // 1. The warning fires once per failure episode (until the
                // connector starts successfully again), and at warn! level —
                // the sentry-tracing layer only captures error! and above as
                // Sentry events, so the steady state produces none at all.
                // 2. The signal update is idempotent: connectors.set() is only
                // called when the status or the recorded start-cause actually
                // changes, so this path can no longer re-trigger the effect
                // through its own subscription (the old unconditional set() on
                // every re-entry was what turned a broken auth state into the
                // feedback loop).
                // 3. The OTT mint above is gated by a per-connector failure
                // cooldown ([`OTT_MINT_COOLDOWN`]): after a failed mint,
                // re-entries skip the HTTP POST entirely for the window, so a
                // broken gateway endpoint is polled at most once per cooldown
                // instead of once per 3s tick.
                //
                // Steady state during the cooldown is therefore: no Sentry
                // event, no warn, no signal write, no OTT POST — the re-entry
                // is a cheap status check only.
                if !can_authenticate {
                    let (status_changed, failure_changed) = {
                        let current = connectors.read();
                        let status_changed =
                            status_will_change(&current, &conn.id, ConnectorStatus::Offline);
                        // The recorded start-cause matters too: a connector
                        // that never started is already Offline, so a
                        // status-only gate would never surface the
                        // no-credentials cause (issue #87).
                        let failure_changed =
                            current.iter().find(|c| c.id == conn.id).is_some_and(|c| {
                                c.start_failure.as_ref() != Some(&StartFailure::NoCredentials)
                            });
                        (status_changed, failure_changed)
                    };
                    if auth_failure_warn_due(&conn.id) {
                        tracing::warn!(
                            "[connector-start] '{}' cannot authenticate (no saved credentials and OTT unavailable) — not starting",
                            conn.id
                        );
                        mark_auth_failure_warned(&conn.id);
                        // Once per failure episode, like the warning.
                        notices::upsert_notice(
                            &mut ui_notices.write(),
                            notices::start_failure_notice(
                                &conn.id,
                                &conn.display_name,
                                &start_failure_message(&StartFailure::NoCredentials),
                            ),
                        );
                    }
                    // Re-entries within the episode are deliberately silent:
                    // the effect-level "effect fired" info line already gives
                    // per-tick observability, and a per-re-entry log line here
                    // re-spammed debug builds every 3s (issue #71).
                    if status_changed || failure_changed {
                        let mut updated = connectors.read().clone();
                        if let Some(c) = updated.iter_mut().find(|c| c.id == conn.id) {
                            c.status = ConnectorStatus::Offline;
                            c.start_failure = Some(StartFailure::NoCredentials);
                        }
                        connectors.set(updated);
                    }
                    let mut starting = lock.lock().await;
                    starting.remove(&conn.id);
                    continue;
                }

                tracing::info!(
                    "Starting connector '{}' with INSTANCE_ID={}",
                    conn.id,
                    conn_instance_id
                );
                match IpcConnectorRunner::start(&conn.id, &binary_path, &conn_env).await {
                    Ok(runner) => {
                        // Auth recovered: reset the failure-episode flag so a
                        // later cannot-authenticate episode warns again, and
                        // clear the recorded failure so a later episode backs
                        // off from scratch instead of inheriting a stale
                        // cooldown.
                        clear_auth_failure_warned(&conn.id);
                        clear_ott_failure(&conn.id);
                        tracing::info!(
                            "started IPC connector '{}' → {}",
                            conn.id,
                            runner.ipc_addr()
                        );
                        // Register IPC address in bridge state
                        if let Some(bridge) = crate::get_bridge_state() {
                            bridge
                                .write()
                                .await
                                .sockets
                                .insert(conn.id.clone(), runner.ipc_addr().clone());
                        }
                        // Fetch info
                        let mut updated = connectors.read().clone();
                        if let Some(c) = updated.iter_mut().find(|c| c.id == conn.id) {
                            c.start_failure = None;
                            if runner.health_check().await {
                                c.status = ConnectorStatus::Online;
                            }
                            if let Some((name, icon)) = runner.fetch_info().await {
                                c.display_name = name;
                                if let Some(icon) = icon {
                                    c.icon = icon;
                                }
                            }
                        }
                        // Insert into runners BEFORE updating connectors —
                        // connectors.set() re-triggers this effect (read subscription),
                        // and the runners guard must already have the entry to prevent
                        // double-spawning.
                        runners.write().insert(conn.id.clone(), runner);

                        // Remove from starting set now that it's running
                        let mut starting = lock.lock().await;
                        starting.remove(&conn.id);
                        drop(starting);

                        connectors.set(updated);
                    }
                    Err(e) => {
                        tracing::error!("failed to start IPC connector '{}': {}", conn.id, e);
                        #[cfg(feature = "desktop")]
                        let fetch_outcome = FETCH_RESULTS.get().and_then(|results| {
                            results
                                .iter()
                                .find(|(id, _)| *id == conn.id)
                                .map(|(_, r)| r)
                        });
                        #[cfg(not(feature = "desktop"))]
                        let fetch_outcome: Option<&sh_core::EnsureResult> = None;
                        let mut updated = connectors.read().clone();
                        if let Some(c) = updated.iter_mut().find(|c| c.id == conn.id) {
                            c.status = ConnectorStatus::Offline;
                            // The mark is decided where the spawn fails: a
                            // failed binary fetch is the root cause of the
                            // failed spawn, otherwise record the spawn error
                            // (issue #62).
                            c.start_failure =
                                Some(spawn_failure_mark(fetch_outcome, e.to_string()));
                        }
                        connectors.set(updated);
                        // Show the failure in the UI, not only on this
                        // connector's offline screen (issue #62).
                        if let Some(failure) = connectors
                            .peek()
                            .iter()
                            .find(|c| c.id == conn.id)
                            .and_then(|c| c.start_failure.as_ref())
                        {
                            notices::upsert_notice(
                                &mut ui_notices.write(),
                                notices::start_failure_notice(
                                    &conn.id,
                                    &conn.display_name,
                                    &start_failure_message(failure),
                                ),
                            );
                        }
                        // Keep the connector in the starting set so subsequent
                        // re-fires of this effect do not re-attempt the spawn
                        // (which would create new OTTs on every retry).
                    }
                }
            }
        });
    });

    // Periodic health checks every 3 seconds.
    //
    // Also detects connectors that have been deregistered from the Matrix
    // Gateway (e.g. removed via the gateway UI) and evicts them from the
    // `runners` map so the connector-start effect can re-register them with
    // a fresh OTT + rotated instance ID.
    use_effect(move || {
        spawn(async move {
            let mut info_fetched = std::collections::HashSet::<String>::new();
            /// How many consecutive health-check ticks a managed runner must
            /// fail before we consider the process dead and evict it.
            const OFFLINE_EVICT_TICKS: u32 = 3; // 3 × 3 s = 9 s
            /// How often (in ticks) we query the gateway for the registered
            /// connector list to catch connectors that are still alive locally
            /// but have been deregistered server-side.
            const GATEWAY_CHECK_INTERVAL: u32 = 10; // 10 × 3 s = 30 s

            let mut offline_counts: std::collections::HashMap<String, u32> =
                std::collections::HashMap::new();
            let mut tick: u32 = 0;

            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                tick = tick.wrapping_add(1);

                let current = connectors.read().clone();
                if current.is_empty() {
                    continue;
                }

                // Periodically check the gateway for registered connectors so
                // we can detect server-side removal even when the local process
                // is still alive (health check passes but connector is useless).
                let gateway_registered: Option<std::collections::HashSet<String>> =
                    if tick.is_multiple_of(GATEWAY_CHECK_INTERVAL) {
                        let ws = ws_client_signal.read().clone();
                        if let Some(ref auth) = *auth_manager.peek() {
                            Some(
                                fetch_connector_apps(auth, ws.as_deref())
                                    .await
                                    .into_iter()
                                    .filter_map(|app| app.connector_type)
                                    .collect(),
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                let mut updated = current.clone();
                // Collect IDs of runners to evict after iterating (avoids
                // borrowing conflicts with the runners signal).
                let mut evict_ids: Vec<String> = Vec::new();

                for conn in updated.iter_mut() {
                    // Did the managed process exit on its own (crash, panic,
                    // kill)? Read once per runner: the first tick after the
                    // death gets the report (status + last output lines),
                    // later ticks get None (issue #62).
                    let exited = runners.read().get(&conn.id).is_some_and(|r| r.has_exited());
                    let exit_report = if exited {
                        let runners_guard = runners.read();
                        match runners_guard.get(&conn.id) {
                            Some(r) => r.take_exit_report().await,
                            None => None,
                        }
                    } else {
                        None
                    };

                    // Health check over Unix socket — try managed runner first,
                    // fall back to direct socket check for custom connectors.
                    let healthy = {
                        let runners_guard = runners.read();
                        if let Some(r) = runners_guard.get(&conn.id) {
                            r.health_check().await
                        } else {
                            check_health_ipc(&conn.ipc_addr()).await
                        }
                    };

                    // One health tick: status + the mid-activity failure
                    // notice (issue #62). `conn.status` here is still the
                    // PREVIOUS tick's status (`updated` is a clone of
                    // `current`) — exactly the "was online" signal
                    // apply_health_tick uses for the Online -> Offline
                    // transition.
                    let went_offline = apply_health_tick(conn, healthy, offline_timestamp);

                    // Raise it in the UI and the log (issue #62). Not while
                    // signed out: sign-out stops every connector on purpose.
                    let signed_in = *is_signed_in.peek();
                    if let Some(report) = &exit_report {
                        tracing::error!("[health-check] {}", report.log_message(&conn.id));
                        let at = offline_timestamp();
                        apply_exit(conn, report, &at);
                        if signed_in {
                            notices::upsert_notice(
                                &mut ui_notices.write(),
                                notices::exit_notice(&conn.id, &conn.display_name, report, &at),
                            );
                        }
                    } else if went_offline && signed_in {
                        notices::upsert_notice(
                            &mut ui_notices.write(),
                            notices::went_offline_notice(
                                &conn.id,
                                &conn.display_name,
                                &offline_timestamp(),
                            ),
                        );
                    }

                    // ── Eviction check for managed runners ──────────────
                    // Skip custom IPC connectors — they are externally managed.
                    if !conn.id.starts_with("ipc-") && runners.read().contains_key(&conn.id) {
                        let should_evict = if !healthy {
                            // Process is dead/unresponsive — evict after
                            // several consecutive failures to avoid flapping.
                            let count = offline_counts
                                .entry(conn.id.clone())
                                .and_modify(|c| *c += 1)
                                .or_insert(1);
                            *count >= OFFLINE_EVICT_TICKS
                        } else if let Some(ref registered) = gateway_registered {
                            // Process is alive but check if the gateway still
                            // knows about this connector type.
                            let sdk_type = sh_core::ott::sdk_connector_type(&conn.id);
                            !registered.contains(sdk_type)
                        } else {
                            false
                        };

                        if should_evict {
                            tracing::warn!(
                                "[health-check] evicting runner for '{}' (healthy={}, registered={:?})",
                                conn.id,
                                healthy,
                                gateway_registered.as_ref().map(|r| {
                                    let sdk = sh_core::ott::sdk_connector_type(&conn.id);
                                    r.contains(sdk)
                                })
                            );
                            evict_ids.push(conn.id.clone());
                            offline_counts.remove(&conn.id);
                        }
                    }

                    // Reset offline counter when healthy
                    if healthy {
                        offline_counts.remove(&conn.id);
                    }

                    // Only fetch connector info once per connector
                    if conn.status == ConnectorStatus::Online && !info_fetched.contains(&conn.id) {
                        let runners_guard = runners.read();
                        if let Some(r) = runners_guard.get(&conn.id) {
                            if let Some((name, icon)) = r.fetch_info().await {
                                conn.display_name = name;
                                if let Some(icon) = icon {
                                    conn.icon = icon;
                                }
                                info_fetched.insert(conn.id.clone());
                            }
                        } else if let Some(info) = fetch_connector_info_ipc(&conn.ipc_addr()).await
                        {
                            conn.display_name = info.name;
                            if let Some(icon) = info.icon {
                                conn.icon = icon;
                            }
                            info_fetched.insert(conn.id.clone());
                        }
                    }
                    // If connector goes offline, allow re-fetch when it comes back
                    if conn.status == ConnectorStatus::Offline {
                        info_fetched.remove(&conn.id);
                    }
                }

                // Stop evicted runners and remove from the map so the
                // connector-start effect can re-register them.
                //
                // IMPORTANT: the runners write-guard must be dropped BEFORE
                // any `.await` (runner.stop()) or signal mutation that could
                // re-trigger the connector-start effect.  Holding a signal
                // write across an await point lets Dioxus schedule the effect
                // while the borrow is still active, which panics inside
                // generational-box.
                if !evict_ids.is_empty() {
                    let mut removed_runners: Vec<(String, IpcConnectorRunner)> = Vec::new();
                    {
                        let mut runners_guard = runners.write();
                        for id in &evict_ids {
                            if let Some(runner) = runners_guard.remove(id) {
                                removed_runners.push((id.clone(), runner));
                            }
                        }
                    } // runners write-guard dropped here

                    // Stop the removed processes (async-safe, guard released).
                    for (id, mut runner) in removed_runners {
                        if let Err(e) = runner.stop().await {
                            tracing::warn!(
                                "[health-check] failed to stop evicted runner '{}': {}",
                                id,
                                e
                            );
                        }
                    }

                    for id in &evict_ids {
                        // Clear stale credentials so the startup effect creates
                        // a fresh OTT instead of trying private_key_jwt with a
                        // credential the server no longer recognises.
                        if let Some(conn) = updated.iter().find(|c| c.id == *id) {
                            sh_core::ott::clear_saved_credentials(&conn.id, &conn.instance_id);
                        }
                        // Rotate instance ID — the gateway permanently rejects
                        // removed instance IDs via its DeregisteredStore.
                        if let Some(ref auth) = *auth_manager.peek() {
                            let studio = auth.matrix_url().to_string();
                            hub_config.write().rotate_instance_id(id, &studio);
                        }
                    }

                    // Clear the starting lock so the startup effect does
                    // not skip these connectors.
                    let lock = starting_lock.read().clone();
                    let mut starting = lock.lock().await;
                    for id in &evict_ids {
                        starting.remove(id);
                    }
                }

                connectors.set(updated);
            }
        });
    });

    // Auth is always configured (default API URL baked in), so this is always true.
    // We still check auth_manager for the edge case where from_env() somehow fails.
    let has_matrix_url = sh_core::AuthManager::from_env().is_some();

    // Sign-in coroutine: lives on App's scope (never unmounted) so the
    // async work survives LoginOverlay being unmounted during the flow.
    // The OAuth browser callback runs in tokio::spawn (Send-safe), while
    // signal updates happen here in the Dioxus coroutine context.
    //
    // Receives the Studio URL the user entered on the login screen.
    // An empty string means "use the env/packaged default" (normal Sign In).
    // A non-empty string means the user provided a custom URL.
    let sign_in_coro = use_coroutine(move |mut rx: dioxus::prelude::UnboundedReceiver<String>| {
        async move {
            use futures_util::StreamExt;
            // Handle for the OAuth callback HTTP server from a previous
            // sign-in.  Aborted before starting a new flow so the callback
            // port can be reused (otherwise the new server would fall back
            // to a random port that Keycloak rejects).
            //
            // In server mode, also abort any handle stored in the
            // process-level static, which survives component destruction
            // on browser refresh (JoinHandle::drop detaches, not aborts).
            let mut prev_oauth_server: Option<tokio::task::JoinHandle<()>> = None;

            while let Some(raw_url) = rx.next().await {
                sign_in_error.set(None);
                // Fresh waiting state: no login URL / cancel handle yet.
                sign_in_url.set(None);
                cancel_sign_in.set(None);

                // Shut down the previous OAuth callback server (if any) so
                // its port is free for the new sign-in flow.
                if let Some(handle) = prev_oauth_server.take() {
                    handle.abort();
                }
                #[cfg(not(feature = "desktop"))]
                {
                    if let Some(handle) = oauth_server_store().lock().await.take() {
                        handle.abort();
                    }
                    // Give the OS a moment to release the socket.
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }

                // Empty → normal sign-in using the already-initialised AuthManager.
                // Non-empty → user provided a custom URL via the login overlay.
                let custom_url = if raw_url.trim().is_empty() {
                    None
                } else {
                    match validate_studio_url(&raw_url) {
                        Some(u) => Some(u),
                        None => {
                            let msg = format!("Invalid Studio URL: {}", raw_url.trim());
                            tracing::error!("{}", msg);
                            sign_in_error.set(Some(msg));
                            continue;
                        }
                    }
                };

                if let Some(ref studio_url) = custom_url {
                    let tls_insecure = std::env::var("MATRIX_TLS_INSECURE")
                        .map(|v| v == "true" || v == "1")
                        .unwrap_or(false);

                    let needs_new_auth = auth_manager
                        .read()
                        .as_ref()
                        .map(|a| a.matrix_url() != studio_url.as_str())
                        .unwrap_or(true);

                    if needs_new_auth {
                        tracing::info!("Custom Studio URL: {}, recreating auth stack", studio_url);

                        // Shut down old proxy/relay before starting replacements.
                        if let Some(old_proxy) = proxy_handle.read().as_ref() {
                            old_proxy.shutdown();
                        }
                        if let Some(old_relay) = ws_relay_handle.read().as_ref() {
                            old_relay.shutdown();
                        }

                        let Some(new_auth) = AuthManager::new(studio_url.clone(), tls_insecure)
                        else {
                            let msg = format!("Failed to connect to {}", studio_url);
                            tracing::error!("{}", msg);
                            sign_in_error.set(Some(msg));
                            continue;
                        };

                        let new_proxy = match ConnectorProxy::start(new_auth.clone()).await {
                            Ok(p) => p,
                            Err(e) => {
                                let msg = format!("Failed to start auth proxy: {}", e);
                                tracing::error!("{}", msg);
                                sign_in_error.set(Some(msg));
                                continue;
                            }
                        };

                        if let Some(bridge) = crate::get_bridge_state() {
                            let mut guard = bridge.write().await;
                            guard.auth = Some(new_auth.clone());
                            guard.proxy_port = Some(new_proxy.port());
                        }

                        let new_relay = {
                            let bridge = crate::get_bridge_state().cloned();
                            if let Some(bridge) = bridge {
                                match WsRelay::start(bridge, Some(new_auth.clone())).await {
                                    Ok(relay) => {
                                        tracing::info!(
                                            "WsRelay restarted on port {}",
                                            relay.port()
                                        );
                                        Some(relay)
                                    }
                                    Err(e) => {
                                        let msg = format!("Failed to start WebSocket relay: {}", e);
                                        tracing::error!("{}", msg);
                                        sign_in_error.set(Some(msg));
                                        continue;
                                    }
                                }
                            } else {
                                None
                            }
                        };

                        // All services started successfully — commit state atomically.
                        proxy_port.set(Some(new_proxy.port()));
                        proxy_handle.set(Some(new_proxy));
                        if let Some(relay) = new_relay {
                            ws_bridge_port.set(Some(relay.port()));
                            if let Some(bs) = crate::get_bridge_state() {
                                bs.write().await.ws_bridge_port = Some(relay.port());
                            }
                            ws_relay_handle.set(Some(relay));
                        }
                        auth_manager.set(Some(new_auth));

                        {
                            let mut cfg = hub_config.read().clone();
                            cfg.studio_url = Some(studio_url.clone());
                            if let Err(e) = cfg.save() {
                                tracing::warn!("Failed to persist config: {}", e);
                            }
                            hub_config.set(cfg);
                        }

                        // Re-detect transport for the custom URL.
                        let transport = detect_transport(studio_url, tls_insecure).await;
                        tracing::info!(
                            "Custom-URL transport: {} ({})",
                            transport.url(),
                            transport.scheme
                        );
                        // Thread-safe runtime overrides (no global env mutation);
                        // connectors read these via matrix_env_vars() at start.
                        set_runtime_env("STRIKE48_API_URL", studio_url);
                        set_runtime_env("STRIKE48_URL", transport.url());
                    }
                }

                let auth = auth_manager.read().clone();
                let Some(auth) = auth else {
                    sign_in_error.set(Some(
                        "Sign-in is not ready yet. Please wait a moment.".into(),
                    ));
                    continue;
                };
                signing_in.set(true);

                // Clear stale webview browsing data (cookies, local storage)
                // before starting a fresh OAuth flow so no old session leaks.
                #[cfg(feature = "desktop")]
                {
                    let window = dioxus::desktop::window();
                    if let Err(e) = window.webview.clear_all_browsing_data() {
                        tracing::warn!(
                            "Failed to clear webview browsing data before sign-in: {}",
                            e
                        );
                    }
                }

                let auth_clone = auth.clone();
                let callback_base = std::env::var("STRIKEHUB_CALLBACK_URL").ok();
                let browser_api_url = std::env::var("STRIKE48_EXTERNAL_URL").ok();

                // In server/liveview mode, we can't call open::that() on the
                // server. Instead, the OAuth flow sends the login URL back via
                // a oneshot channel, and we open it client-side via JS eval.
                #[cfg(not(feature = "desktop"))]
                let (url_tx, url_rx) = oneshot::channel::<String>();
                #[cfg(feature = "desktop")]
                let url_tx_opt: Option<oneshot::Sender<String>> = None;
                #[cfg(not(feature = "desktop"))]
                let url_tx_opt = Some(url_tx);

                // Cancellation for the waiting state (#379): the flow aborts
                // its callback server and returns SignInCancelled when the
                // user clicks Cancel.
                let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
                cancel_sign_in.set(Some(cancel_tx));

                // The flow reports the final login URL (it embeds the bound
                // ephemeral callback port) so the waiting state can offer
                // "Open sign-in page again" / "Copy sign-in link".
                // In server mode the URL already arrives via url_rx below.
                #[cfg(feature = "desktop")]
                let (login_url_out_tx, login_url_out_rx) = oneshot::channel::<String>();
                #[cfg(feature = "desktop")]
                let login_url_out = Some(login_url_out_tx);
                #[cfg(not(feature = "desktop"))]
                let login_url_out: Option<oneshot::Sender<String>> = None;

                let oauth_handle = tokio::spawn(async move {
                    let matrix_url = auth_clone.matrix_url().to_string();
                    let tls_insecure = auth_clone.tls_insecure();
                    start_oauth_flow_with(
                        &matrix_url,
                        tls_insecure,
                        callback_base,
                        browser_api_url,
                        url_tx_opt,
                        login_url_out,
                        Some(cancel_rx),
                    )
                    .await
                });

                // In server mode, wait for the login URL and open it in the
                // user's browser via JavaScript.
                #[cfg(not(feature = "desktop"))]
                {
                    if let Ok(login_url) = url_rx.await {
                        sign_in_url.set(Some(login_url.clone()));
                        let js =
                            format!("window.open('{}', '_blank')", js_string_escape(&login_url));
                        let _ = document::eval(&js);
                    }
                }

                // Desktop: receive the login URL for the waiting-state
                // actions (arrives as soon as the flow computes it; Err if
                // the flow bailed out before that).
                #[cfg(feature = "desktop")]
                {
                    if let Ok(url) = login_url_out_rx.await {
                        sign_in_url.set(Some(url));
                    }
                }

                #[allow(unused_mut)]
                let mut oauth_result = match oauth_handle.await {
                    Ok(Ok(result)) => result,
                    Ok(Err(e)) => {
                        sign_in_url.set(None);
                        cancel_sign_in.set(None);
                        if e.downcast_ref::<sh_core::SignInCancelled>().is_some() {
                            // User cancelled from the waiting state — reset
                            // quietly, no error banner.
                            tracing::info!("Sign-in cancelled by user");
                            signing_in.set(false);
                            continue;
                        }
                        let msg = format!("Sign-in failed: {}", e);
                        tracing::error!("{}", msg);
                        sign_in_error.set(Some(msg));
                        signing_in.set(false);
                        continue;
                    }
                    Err(e) => {
                        sign_in_url.set(None);
                        cancel_sign_in.set(None);
                        let msg = format!("Sign-in error: {}", e);
                        tracing::error!("{}", msg);
                        sign_in_error.set(Some(msg));
                        signing_in.set(false);
                        continue;
                    }
                };

                // Flow finished (tokens acquired) — clear the waiting state.
                sign_in_url.set(None);
                cancel_sign_in.set(None);

                // Stash the OAuth callback server handle so we can abort it
                // before the next sign-in attempt (frees the callback port).
                // In server mode, store in the process-level static so it
                // survives component destruction on browser refresh.
                #[cfg(not(feature = "desktop"))]
                {
                    *oauth_server_store().lock().await = oauth_result.server_handle.take();
                }
                #[cfg(feature = "desktop")]
                {
                    prev_oauth_server = oauth_result.server_handle;
                }

                auth.set_token(
                    oauth_result.access_token,
                    oauth_result.refresh_token,
                    oauth_result.token_endpoint,
                    oauth_result.client_id,
                );
                auth.spawn_refresh_loop();

                // Re-set bridge state auth so session restore works after
                // sign-out → sign-in (sign-out sets bridge auth to None).
                #[cfg(not(feature = "desktop"))]
                if let Some(bridge) = crate::get_bridge_state() {
                    bridge.write().await.auth = Some(auth.clone());
                }
                // Bring StrikeHub to the foreground so the user doesn't have to
                // manually switch back from the browser after OAuth.
                #[cfg(feature = "desktop")]
                dioxus::desktop::window().set_focus();
                let next = *auth_version.peek() + 1;
                auth_version.set(next);
                tracing::info!("OAuth tokens acquired, resolving tenant...");

                // Post-sign-in setup (WS client, sandbox token, etc.)
                let ws_client = match MatrixWsClient::connect(auth.clone()).await {
                    Ok(ws) => {
                        let ws = Arc::new(ws);
                        if let Some(proxy) = proxy_handle.peek().as_ref() {
                            proxy.set_matrix_ws(ws.clone()).await;
                        }
                        tracing::info!("MatrixWsClient created and attached to proxy");
                        ws_client_signal.set(Some(ws.clone()));
                        Some(ws)
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to create MatrixWsClient: {} — \
                             falling back to HTTP-only GraphQL",
                            e
                        );
                        None
                    }
                };

                let tenant = fetch_tenant_id(&auth, ws_client.as_deref())
                    .await
                    .or_else(|| {
                        let v = std::env::var("TENANT_ID").ok()?;
                        (!v.is_empty()).then_some(v)
                    })
                    .unwrap_or_default();
                tracing::info!("Resolved tenant_id={:?}", tenant);

                // Now that the studio URL is known, generate instance IDs
                // scoped to this URL and refresh the connectors list.
                let api_url = auth.matrix_url().to_string();
                hub_config.write().ensure_instance_ids(&api_url);
                let refreshed = hub_config.read().to_connectors(&api_url);
                connectors.set(refreshed);

                let instance = hub_config
                    .read()
                    .instance_ids
                    .get(&sh_core::url_slug(&api_url))
                    .cloned()
                    .unwrap_or_default();
                tracing::info!("INSTANCE_ID={:?}", instance);

                // Propagate tenant to child connectors via process env so
                // restarts and late-spawned connectors pick it up.
                if !tenant.is_empty() {
                    // SAFETY: we are single-threaded in the Dioxus runtime at
                    // this point; no other thread reads these env vars yet.
                    unsafe {
                        std::env::set_var("TENANT_ID", &tenant);
                        std::env::set_var("STRIKE48_TENANT", &tenant);
                    }
                    tracing::info!("Set TENANT_ID and STRIKE48_TENANT in process env");
                }

                // Ensure connectors are populated before signalling sign-in.
                // On first launch, setup hasn't completed yet so the connectors
                // signal is empty. sync_config populates it from the manifest
                // defaults so the startup effect has something to work with.
                if !hub_config.read().setup_complete {
                    tracing::info!("First launch: calling sync_config before sign-in signal");
                    let sc = setup_connectors.read().clone();
                    let cc = custom_connectors.read().clone();
                    sync_config(&sc, &cc, &mut hub_config, &mut connectors);
                }

                // Bootstrap sandbox token and discover connector apps BEFORE
                // signalling sign-in. This ensures the best auth token
                // (sandbox or Keycloak JWT) is available on AuthManager when
                // the connector startup effect fires and the WS relay appends
                // __st to the connector WebSocket URL.
                if !tenant.is_empty() && !instance.is_empty() {
                    let addr = format!("matrix:{}:app-kube-studio:{}", tenant, instance);
                    tracing::info!("Matrix app address: {}", addr);
                    matrix_app_address.set(Some(addr.clone()));

                    match auth.bootstrap_sandbox_token(&addr).await {
                        Ok(()) => {
                            tracing::info!("Sandbox token bootstrapped successfully");
                            auth.spawn_sandbox_refresh_loop();
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Failed to bootstrap sandbox token: {} — \
                                 Keycloak JWT will be used as fallback",
                                e
                            );
                        }
                    }

                    let apps = fetch_connector_apps(&auth, ws_client.as_deref()).await;
                    if !apps.is_empty() {
                        tracing::info!("Discovered {} connector app(s) from Matrix", apps.len());
                    }

                    let mut updated = connectors.read().clone();
                    for c in updated.iter_mut() {
                        if c.transport == ConnectorTransport::Ipc && !c.id.starts_with("ipc-") {
                            c.matrix_app_address = Some(addr.clone());
                        }
                    }
                    connectors.set(updated);
                    let next = *auth_version.peek() + 1;
                    auth_version.set(next);

                    // PLG download attribution (project-management#315 / item
                    // #4114): on first launch after sign-in — or when the app
                    // version/product changed — report product identity +
                    // version + platform to Matrix. Identity, version, and
                    // platform only: no user data rides along (the PLG privacy
                    // model). Best-effort and guarded: a failed attempt is
                    // logged, the record is NOT persisted, and the next launch
                    // retries. The report runs on a tokio task — it is never
                    // awaited here — so a slow or down report host can never
                    // delay sign-in or connector startup (jtomek review: the
                    // inline .await cost the full client timeout on every
                    // launch until a report succeeded). Persistence cannot
                    // happen inside that task: the hub-config signal handle
                    // is not Send, and Dioxus `spawn` is only legal where the
                    // runtime is current (component render / event dispatch),
                    // not inside a spawned task. So the tokio task hands the
                    // outcome back through a oneshot and the
                    // attribution_report_pending effect above persists it.
                    let attribution_slug = sh_core::url_slug(&api_url);
                    let attribution_record = sh_core::attribution::current_record();
                    let attribution_stored = hub_config
                        .read()
                        .attribution
                        .get(&attribution_slug)
                        .cloned();

                    if sh_core::attribution::needs_report(
                        attribution_stored.as_ref(),
                        &attribution_record,
                    ) {
                        let report_auth = auth.clone();
                        let report_ws = ws_client.clone();
                        let (report_tx, report_rx) = tokio::sync::oneshot::channel();
                        let report_record = attribution_record.clone();
                        tokio::spawn(async move {
                            let result = sh_core::attribution::report(
                                &report_auth,
                                report_ws.as_deref(),
                                &report_record,
                            )
                            .await;
                            let _ = report_tx.send(result);
                        });
                        attribution_report_pending.set(Some((
                            report_rx,
                            attribution_slug,
                            attribution_record,
                        )));
                    }
                }

                // Signal sign-in AFTER tenant is in env and sandbox token is
                // bootstrapped so the connector startup effect sees both when
                // it fires.
                is_signed_in.set(true);
                tracing::info!("Sign-in completed, connectors may now start");

                // Set Sentry user context for error attribution and track sign-in.
                // Only the opaque account id (OIDC `sub` claim) is attached: email
                // and display name are deliberately excluded from telemetry so no
                // end-user PII rides along on subsequent events or spans.
                #[cfg(feature = "sentry")]
                {
                    sh_core::sentry_init::track_action("action.sign_in");
                    let am = auth_manager.read();
                    if let Some(ref auth) = *am {
                        sh_core::sentry_init::set_user_context(auth.user_subject().as_deref());
                    }
                }

                signing_in.set(false);
                tracing::info!("signing_in reset to false");
            }
        }
    });

    // Run preflight checks for all enabled connectors after sign-in.
    // Waits a few seconds for connectors to start and register before
    // checking their Matrix registration status.
    //
    // `easy_on` is read via `.read()` (not `.peek()`) so this effect re-runs
    // when the user toggles easy mode: turning it off must re-run preflight so
    // the now-revealed advanced connectors get checked; turning it on must
    // stop treating them as required. See `is_managed_active_connector`.
    use_effect(move || {
        let signed_in = *is_signed_in.read();
        let easy_on = *easy_mode.read();
        if signed_in
            && !*preflight_dismissed.peek()
            && preflight_result.peek().is_none()
            && !*preflight_checking.peek()
        {
            let connector_ids: Vec<String> = {
                let ids: Vec<String> = connectors
                    .read()
                    .iter()
                    .filter(|c| is_managed_active_connector(&c.id, easy_on))
                    .map(|c| c.id.clone())
                    .collect();
                if ids.is_empty() {
                    tracing::info!(
                        "[preflight] connectors signal is empty, falling back to all_manifests"
                    );
                    all_manifests(&hub_config.read())
                        .iter()
                        .filter(|m| is_managed_active_connector(&m.id, easy_on))
                        .map(|m| m.id.to_string())
                        .collect()
                } else {
                    tracing::info!("[preflight] using connector_ids from signal: {:?}", ids);
                    ids
                }
            };
            let auth = auth_manager.read().clone();
            tracing::info!(
                "[preflight] starting preflight check for {:?}, auth={}",
                connector_ids,
                auth.is_some()
            );
            preflight_checking.set(true);
            spawn(async move {
                // Poll every 1s (up to 10s) until all connectors are Online,
                // then run preflight checks immediately.
                let max_wait = std::time::Duration::from_secs(10);
                let poll_interval = std::time::Duration::from_secs(1);
                let start = std::time::Instant::now();
                loop {
                    let all_online = connectors
                        .read()
                        .iter()
                        .filter(|c| is_managed_active_connector(&c.id, easy_on))
                        .all(|c| c.status == sh_core::ConnectorStatus::Online);
                    if all_online {
                        tracing::info!(
                            "[preflight] all connectors online after {:.1}s",
                            start.elapsed().as_secs_f64()
                        );
                        break;
                    }
                    if start.elapsed() >= max_wait {
                        tracing::warn!(
                            "[preflight] timed out after {:.1}s waiting for connectors",
                            start.elapsed().as_secs_f64()
                        );
                        break;
                    }
                    tokio::time::sleep(poll_interval).await;
                }

                // Build runtime info from current connector state.
                let runtimes: Vec<ConnectorRuntime> =
                    connector_runtimes(&connectors.read(), &runners.read(), easy_on);

                let ws = ws_client_signal.read().clone();
                let mut result = if let Some(ref auth) = auth {
                    run_preflight_full(&connector_ids, auth, ws.as_deref(), &runtimes).await
                } else {
                    run_preflight_all(&connector_ids).await
                };

                // If any registration checks failed, retry — connectors may
                // still be registering via OTT.
                let max_registration_retries = 5;
                let registration_poll = std::time::Duration::from_secs(3);

                for attempt in 1..=max_registration_retries {
                    let any_reg_failed = result.results.iter().any(|r| {
                        r.connector_id.starts_with("reg-")
                            && r.checks.iter().any(|c| {
                                c.name == "Registration" && c.status != CheckStatus::Passed
                            })
                    });
                    if !any_reg_failed {
                        break;
                    }
                    tracing::info!(
                        "[preflight] registration incomplete, retry {}/{}",
                        attempt,
                        max_registration_retries
                    );
                    tokio::time::sleep(registration_poll).await;

                    // Refresh runtime info — connectors may have come Online
                    // since the initial snapshot.
                    let runtimes: Vec<ConnectorRuntime> =
                        connector_runtimes(&connectors.read(), &runners.read(), easy_on);

                    let ws = ws_client_signal.read().clone();
                    result = if let Some(ref auth) = auth {
                        run_preflight_full(&connector_ids, auth, ws.as_deref(), &runtimes).await
                    } else {
                        run_preflight_all(&connector_ids).await
                    };
                }

                preflight_result.set(Some(result));
                preflight_checking.set(false);

                // Retry sandbox token bootstrap now that connectors are
                // registered and accepted. The initial bootstrap (before
                // is_signed_in) may have failed if the connector app wasn't
                // approved yet.
                if let Some(ref auth) = auth
                    && let Some(ref addr) = *matrix_app_address.peek()
                    && auth.sandbox_token().is_empty()
                {
                    match auth.bootstrap_sandbox_token(addr).await {
                        Ok(()) => {
                            tracing::info!("Post-preflight sandbox token bootstrapped");
                            auth.spawn_sandbox_refresh_loop();
                        }
                        Err(e) => {
                            tracing::warn!("Post-preflight sandbox bootstrap failed: {}", e);
                        }
                    }
                }
            });
        }
    });

    let on_sign_in = move |url: String| {
        sign_in_coro.send(url);
    };

    let on_sign_out = move |_: ()| {
        // Track sign-out action
        #[cfg(feature = "sentry")]
        sh_core::sentry_init::track_action("action.sign_out");

        if let Some(auth) = auth_manager.read().as_ref() {
            auth.clear_auth();
        }
        // Clear Sentry user context
        #[cfg(feature = "sentry")]
        sh_core::sentry_init::clear_user_context();

        is_signed_in.set(false);
        ui_notices.set(Vec::new());
        signing_in.set(false);
        matrix_app_address.set(None);
        ws_client_signal.set(None);
        preflight_result.set(None);
        preflight_dismissed.set(false);
        show_account.set(false);
        // Remove credential and key files from disk so connectors cannot
        // re-read them after sign-out.
        if let Some(home) = dirs::home_dir() {
            // Clean both ~/.strike48 (pick/SDK default) and ~/.matrix
            // (kubestudio) credential directories.
            let base_dirs = [".strike48", ".matrix"];
            let subdirs = ["credentials", "keys"];
            for base in &base_dirs {
                for subdir in &subdirs {
                    let dir = home.join(base).join(subdir);
                    if dir.is_dir() {
                        match std::fs::read_dir(&dir) {
                            Ok(entries) => {
                                for entry in entries.flatten() {
                                    let path = entry.path();
                                    if path.is_file()
                                        && let Err(e) = std::fs::remove_file(&path)
                                    {
                                        tracing::warn!(
                                            "Failed to remove {}: {}",
                                            path.display(),
                                            e
                                        );
                                    }
                                }
                                tracing::info!("Cleared ~/{}/{} on sign-out", base, subdir);
                            }
                            Err(e) => {
                                tracing::warn!("Failed to read ~/{}/{}: {}", base, subdir, e);
                            }
                        }
                    }
                }
            }
        }
        // Clear webview browsing data (cookies, local storage, etc.) so no
        // Keycloak/Matrix session tokens persist on disk after sign-out.
        #[cfg(feature = "desktop")]
        {
            let window = dioxus::desktop::window();
            if let Err(e) = window.webview.clear_all_browsing_data() {
                tracing::warn!("Failed to clear webview browsing data: {}", e);
            }
        }
        // Stop running connectors, clear bridge sockets, abort the OAuth
        // callback server, and detach the WS client so the next sign-in
        // starts with a clean slate.
        spawn(async move {
            // Abort the OAuth callback server so its port is freed for the
            // next sign-in flow.
            #[cfg(not(feature = "desktop"))]
            {
                if let Some(handle) = oauth_server_store().lock().await.take() {
                    handle.abort();
                }
            }

            // Gracefully stop all running connector child processes.
            let mut stopped = runners.write();
            for (id, mut runner) in stopped.drain() {
                if let Err(e) = runner.stop().await {
                    tracing::warn!("Failed to stop connector '{}' on sign-out: {}", id, e);
                }
            }
            drop(stopped);

            // Clear stale IPC socket registrations and mark auth as
            // unauthenticated in bridge state so a browser refresh after
            // sign-out doesn't restore the stale session.
            if let Some(bridge) = crate::get_bridge_state() {
                let mut guard = bridge.write().await;
                guard.sockets.clear();
                guard.auth = None;
            }

            if let Some(proxy) = proxy_handle.peek().as_ref() {
                proxy.clear_matrix_ws().await;
            }

            // Clear the starting lock so re-sign-in can start fresh
            // connectors (adopted entries from the previous session would
            // otherwise block spawning).
            let lock = starting_lock.read().clone();
            lock.lock().await.clear();
        });
        let next = *auth_version.peek() + 1;
        auth_version.set(next);
        tracing::info!("Signed out (auth + browsing data cleared)");
    };

    let on_select = move |id: String| {
        // Track connector navigation + scope tag so any error after this point
        // is attributed to the active connector.
        #[cfg(feature = "sentry")]
        {
            sh_core::sentry_init::track_action(&format!("nav.connector.{}", id));
            let name = setup_connectors
                .read()
                .iter()
                .find(|c| c.manifest.id.as_ref() == id)
                .map(|c| c.manifest.name.to_string())
                .or_else(|| {
                    custom_connectors
                        .read()
                        .iter()
                        .find(|c| format!("ipc-{}", sh_core::slug_from_path(&c.socket_path)) == id)
                        .map(|c| c.name.clone())
                });
            sh_core::sentry_init::set_connector_context(&id, name.as_deref());
        }

        // If setup hasn't been completed yet, sync config first to populate
        // the connectors signal from the manifest defaults.
        if !hub_config.read().setup_complete {
            tracing::info!(
                "[on_select] setup not complete, calling sync_config to populate connectors"
            );
            let sc = setup_connectors.read().clone();
            let cc = custom_connectors.read().clone();
            sync_config(&sc, &cc, &mut hub_config, &mut connectors);
            tracing::info!(
                "[on_select] sync_config done, connectors now has {} entries",
                connectors.read().len()
            );
        }
        active_id.set(Some(id));
        hovered_id.set(None);
        show_setup.set(false);
        show_account.set(false);
    };

    // Add custom IPC connector: appears in sidebar immediately
    let on_add_custom = move |(name, socket_path): (String, String)| {
        #[cfg(feature = "sentry")]
        sh_core::sentry_init::track_action("action.connector.add_custom");

        {
            let mut cc = custom_connectors.write();
            if cc.iter().any(|c| c.socket_path == socket_path) {
                return;
            }
            cc.push(CustomConnector {
                name: name.clone(),
                socket_path: socket_path.clone(),
            });
        }
        // Sync sidebar + persist
        let sc = setup_connectors.read().clone();
        let cc = custom_connectors.read().clone();
        sync_config(&sc, &cc, &mut hub_config, &mut connectors);

        // Register the socket in bridge state so the custom protocol handler can find it
        let id = format!("ipc-{}", sh_core::slug_from_path(&socket_path));
        let ipc_addr = sh_core::IpcAddr::from_string(&socket_path);
        let id_for_health = id.clone();
        spawn(async move {
            if let Some(bridge) = crate::get_bridge_state() {
                bridge
                    .write()
                    .await
                    .sockets
                    .insert(id.clone(), ipc_addr.clone());
            }
            // Health check over IPC
            if check_health_ipc(&ipc_addr).await {
                let mut updated = connectors.read().clone();
                if let Some(c) = updated.iter_mut().find(|c| c.id == id_for_health) {
                    c.status = ConnectorStatus::Online;
                }
                connectors.set(updated);
            }
        });
    };

    // Remove custom connector: disappears from sidebar immediately
    let on_remove_custom = move |socket_path: String| {
        #[cfg(feature = "sentry")]
        sh_core::sentry_init::track_action("action.connector.remove_custom");

        let id = format!("ipc-{}", sh_core::slug_from_path(&socket_path));
        {
            let mut cc = custom_connectors.write();
            cc.retain(|c| c.socket_path != socket_path);
        }
        // Sync sidebar + persist
        let sc = setup_connectors.read().clone();
        let cc = custom_connectors.read().clone();
        sync_config(&sc, &cc, &mut hub_config, &mut connectors);
        // Remove from bridge state
        if let Some(bridge) = crate::get_bridge_state() {
            let bridge = bridge.clone();
            let id_for_cleanup = id.clone();
            spawn(async move {
                bridge.write().await.sockets.remove(&id_for_cleanup);
            });
        }
        // Clear active selection if it was this connector
        if active_id.read().as_ref() == Some(&id) {
            active_id.set(None);
        }
    };

    let on_hover = move |id: Option<String>| {
        hovered_id.set(id);
    };

    let on_settings = move |_: ()| {
        #[cfg(feature = "sentry")]
        sh_core::sentry_init::track_action("nav.settings");

        active_id.set(None);
        hovered_id.set(None);
        show_setup.set(true);
        show_account.set(false);
    };

    let on_account = move |_: ()| {
        #[cfg(feature = "sentry")]
        sh_core::sentry_init::track_action("nav.account");

        active_id.set(None);
        hovered_id.set(None);
        show_setup.set(false);
        show_account.set(true);
    };

    // Advanced toggle: flip easy mode off (reveal all connectors) or back on,
    // persisting the explicit choice so it survives restarts.
    let on_toggle_easy_mode = move |_: ()| {
        let next = !*easy_mode.peek();
        easy_mode.set(next);
        // If we're leaving easy mode and the active connector was hidden, no
        // change needed; if we re-enter easy mode while KubeStudio is active,
        // fall back to the primary connector so the view isn't stranded.
        if next
            && active_id
                .peek()
                .as_deref()
                .is_some_and(is_advanced_connector)
        {
            active_id.set(Some(DEFAULT_CONNECTOR_ID.to_string()));
        }
        // Mutate in place on the live config, NOT a peek().clone()+set(), so a
        // concurrent instance-ID rotation (health-check loop) isn't clobbered by
        // a stale whole-config overwrite.
        hub_config.write().easy_mode = Some(next);
        let save_result = {
            let cfg = hub_config.peek();
            cfg.save()
        };
        if let Err(e) = save_result {
            // Persist failed: revert the in-memory flag so UI/disk don't diverge
            // (we promise the choice survives restarts).
            tracing::error!("Failed to persist easy_mode, reverting: {}", e);
            hub_config.write().easy_mode = Some(!next);
            easy_mode.set(!next);
        }
    };

    let current_connectors = connectors.read();

    // In easy mode, gate KubeStudio: show only the primary connector (Pick) and
    // any user-added custom IPC connectors. Turning easy mode off (Advanced)
    // reveals everything.
    let easy_on = *easy_mode.read();
    let sidebar_items: Vec<ConnectorItem> = current_connectors
        .iter()
        .filter(|c| !easy_on || !is_advanced_connector(&c.id))
        .map(|c| ConnectorItem {
            id: c.id.clone(),
            display_name: c.display_name.clone(),
            icon: c.icon.clone(),
            status: c.status,
        })
        .collect();

    let active = active_id
        .read()
        .as_ref()
        .and_then(|id| current_connectors.iter().find(|c| &c.id == id))
        .cloned();

    let active_name = active.as_ref().map(|c| c.display_name.clone());
    let active_url = active.as_ref().map(|c| c.url());
    let active_status = active.as_ref().map(|c| c.status);
    let active_port = active.as_ref().map(|c| c.port);
    let active_transport = active.as_ref().map(|c| c.transport);
    let active_conn_id = active.as_ref().map(|c| c.id.clone());
    let active_matrix_addr = active.as_ref().and_then(|c| c.matrix_app_address.clone());
    // Issue #62 surfacing: a mid-activity offline transition and the last
    // start failure (spawn/fetch) are rendered on the connector's offline
    // screen instead of only living in logs.
    let active_offline_notice = active.as_ref().and_then(|c| c.offline_notice.clone());
    let active_start_failure = active
        .as_ref()
        .and_then(|c| c.start_failure.as_ref())
        .map(start_failure_message);
    let current_proxy_port = *proxy_port.read();

    // In easy mode, drop KubeStudio from the connector cards (Settings + landing
    // page) too, matching the sidebar rail filter.
    let setup_list: Vec<SetupConnector> = setup_connectors
        .read()
        .iter()
        .filter(|c| !easy_on || !is_advanced_connector(&c.manifest.id))
        .cloned()
        .collect();
    let custom_list = custom_connectors.read().clone();
    let is_setup = *show_setup.read();
    let is_account = *show_account.read();

    // Account details for account view
    let account_server_url = auth_manager
        .read()
        .as_ref()
        .map(|a| a.matrix_url().to_string())
        .unwrap_or_default();
    let account_tenant_id = std::env::var("TENANT_ID").unwrap_or_default();
    let account_instance_id = {
        let cfg = hub_config.read();
        let slug = sh_core::url_slug(&account_server_url);
        cfg.instance_ids.get(&slug).cloned().unwrap_or_default()
    };
    let account_user_name = auth_manager
        .read()
        .as_ref()
        .and_then(|a| a.user_display_name())
        .unwrap_or_default();
    let account_user_email = auth_manager
        .read()
        .as_ref()
        .and_then(|a| a.user_email())
        .unwrap_or_default();

    // Show aggregate preflight overlay after sign-in until dismissed.
    // While checks are still running (preflight_result is None), keep showing
    // the overlay with a "checking" state to avoid flashing the home screen.
    let show_preflight = if *is_signed_in.read() && !*preflight_dismissed.read() {
        Some(
            preflight_result
                .read()
                .clone()
                .unwrap_or(AggregatePreflightResult { results: vec![] }),
        )
    } else {
        None
    };
    let is_preflight_checking = *preflight_checking.read();

    rsx! {
        style { "{theme::theme_css()}" }
        style { "{theme::app_css()}" }

        // Persists completed PLG attribution reports handed off by the
        // sign-in flow (own component so the signal wiring is testable).
        AttributionPersistence {
            pending: attribution_report_pending,
            hub_config,
            persist: AttributionPersistSink::Real,
        }

        div { class: "app-shell",
            NoticeStack {
                notices: ui_notices.read().clone(),
                on_dismiss: move |key: String| notices::dismiss_notice(&mut ui_notices.write(), &key),
            }
            div {
                class: "app-container",
                if show_preflight.is_none() {
                    Sidebar {
                        connectors: sidebar_items,
                        active_id: active_id.read().clone(),
                        show_settings: is_setup,
                        on_select: on_select,
                        on_hover: on_hover,
                        hovered_id: hovered_id.read().clone(),
                        on_settings: on_settings,
                        is_signed_in: *is_signed_in.read(),
                        signing_in: *signing_in.read(),
                        has_matrix_url: has_matrix_url,
                        show_account: is_account,
                        on_sign_out: on_sign_out,
                        on_account: on_account,
                    }
                }
                if !*is_signed_in.read() && has_matrix_url {
                    LoginOverlay {
                        on_sign_in: on_sign_in,
                        signing_in: *signing_in.read(),
                        sign_in_url: sign_in_url.read().clone(),
                        on_cancel: move |_: ()| {
                            if let Some(tx) = cancel_sign_in.take() {
                                let _ = tx.send(());
                            }
                        },
                        saved_studio_url: hub_config.read().studio_url.clone(),
                        error_message: sign_in_error.read().clone(),
                    }
                } else if active_id.read().as_deref() == Some("pick") && !hub_config.read().pick_tos_accepted {
                    PickTosOverlay {
                        on_accept: move |_: ()| {
                            let mut cfg = hub_config.read().clone();
                            cfg.pick_tos_accepted = true;
                            let _ = cfg.save();
                            hub_config.set(cfg);
                        },
                        on_decline: move |_: ()| {
                            active_id.set(None);
                        },
                    }
                } else if let Some(aggregate_result) = show_preflight {
                    PreflightOverlay {
                        result: aggregate_result,
                        checking: is_preflight_checking,
                        on_recheck: move |_: ()| {
                            preflight_checking.set(true);
                            let auth = auth_manager.read().clone();
                            let easy_on = *easy_mode.peek();
                            let ids: Vec<String> = all_manifests(&hub_config.read())
                                .iter()
                                .filter(|m| is_managed_active_connector(&m.id, easy_on))
                                .map(|m| m.id.to_string())
                                .collect();
                            spawn(async move {
                                let runtimes: Vec<ConnectorRuntime> =
                                    connector_runtimes(&connectors.read(), &runners.read(), easy_on);
                                let ws = ws_client_signal.read().clone();
                                let result = if let Some(ref auth) = auth {
                                    run_preflight_full(&ids, auth, ws.as_deref(), &runtimes).await
                                } else {
                                    run_preflight_all(&ids).await
                                };
                                preflight_result.set(Some(result));
                                preflight_checking.set(false);
                            });
                        },
                        on_continue: move |_: ()| {
                            preflight_dismissed.set(true);
                            // Auto-select default connector if it exists in the registry
                            let manifests = all_manifests(&hub_config.read());
                            if manifests.iter().any(|m| m.id == DEFAULT_CONNECTOR_ID) {
                                active_id.set(Some(DEFAULT_CONNECTOR_ID.to_string()));
                                show_setup.set(false);
                                tracing::info!("Auto-selected default connector: {}", DEFAULT_CONNECTOR_ID);
                            } else {
                                tracing::error!(
                                    "DEFAULT_CONNECTOR_ID '{}' not found in registry, showing connector selection",
                                    DEFAULT_CONNECTOR_ID
                                );
                            }
                        },
                    }
                } else if is_account {
                    AccountView {
                        server_url: account_server_url,
                        tenant_id: account_tenant_id,
                        instance_id: account_instance_id,
                        user_name: account_user_name,
                        user_email: account_user_email,
                        on_sign_out: on_sign_out,
                    }
                } else {
                    ContentArea {
                        active_name: active_name,
                        active_url: active_url,
                        active_status: active_status,
                        active_offline_notice: active_offline_notice,
                        active_start_failure: active_start_failure,
                        proxy_port: current_proxy_port,
                        active_port: active_port,
                        active_transport: active_transport,
                        active_id: active_conn_id,
                        matrix_app_address: active_matrix_addr,
                        show_setup: is_setup,
                        setup_connectors: setup_list,
                        custom_connectors: custom_list,
                        on_add_custom: on_add_custom,
                        on_remove_custom: on_remove_custom,
                        on_select: on_select,
                        on_hover: on_hover,
                        hovered_id: hovered_id.read().clone(),
                        auth_version: *auth_version.read(),
                        dev_mode: *dev_mode.read(),
                        easy_mode: easy_on,
                        on_toggle_easy_mode: on_toggle_easy_mode,
                    }
                }
            }
        }
    }
}

struct ConnectorInfo {
    name: String,
    icon: Option<String>,
}

/// Fetch connector info over IPC (for custom IPC connectors without a runner).
async fn fetch_connector_info_ipc(addr: &sh_core::IpcAddr) -> Option<ConnectorInfo> {
    use http_body_util::BodyExt;
    use hyper_util::rt::TokioIo;

    let stream = sh_core::IpcStream::connect(addr).await.ok()?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io).await.ok()?;
    tokio::spawn(conn);
    let req = hyper::Request::builder()
        .uri("/connector/info")
        .body(http_body_util::Empty::<hyper::body::Bytes>::new())
        .ok()?;
    let resp = sender.send_request(req).await.ok()?;
    let body_bytes = resp.into_body().collect().await.ok()?.to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&body_bytes).ok()?;
    let name = body.get("name")?.as_str()?.to_string();
    let icon = body.get("icon").and_then(|v| v.as_str()).map(String::from);
    Some(ConnectorInfo { name, icon })
}

/// Health check for an externally-managed IPC connector.
async fn check_health_ipc(addr: &sh_core::IpcAddr) -> bool {
    use hyper_util::rt::TokioIo;

    let Ok(stream) = sh_core::IpcStream::connect(addr).await else {
        return false;
    };
    let io = TokioIo::new(stream);
    let Ok((mut sender, conn)) = hyper::client::conn::http1::handshake(io).await else {
        return false;
    };
    tokio::spawn(conn);
    let req = hyper::Request::builder()
        .uri("/health")
        .body(http_body_util::Empty::<hyper::body::Bytes>::new());
    let Ok(req) = req else { return false };
    match sender.send_request(req).await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_hhmmss_formats_epoch_seconds() {
        // 2020-01-01 00:00:00 UTC.
        const EPOCH_2020: u64 = 1_577_836_800;
        assert_eq!(utc_hhmmss(EPOCH_2020), "00:00:00");
        assert_eq!(utc_hhmmss(EPOCH_2020 + 3_661), "01:01:01");
        assert_eq!(utc_hhmmss(EPOCH_2020 + 86_399), "23:59:59");
        // The day boundary wraps the clock (no date is shown).
        assert_eq!(utc_hhmmss(EPOCH_2020 + 86_400), "00:00:00");
    }

    #[test]
    fn start_failure_messages_are_operator_actionable() {
        let no_creds = start_failure_message(&StartFailure::NoCredentials);
        assert!(no_creds.contains("sign out and sign back in"));

        let no_binary =
            start_failure_message(&StartFailure::BinaryUnavailable("download failed".into()));
        assert!(no_binary.contains("binary unavailable"));
        assert!(no_binary.contains("download failed"));

        let spawn = start_failure_message(&StartFailure::SpawnFailed("No such file".into()));
        assert!(spawn.contains("launch failed"));
        assert!(spawn.contains("No such file"));
    }

    fn test_connector(id: &str, status: ConnectorStatus) -> ConnectorConfig {
        ConnectorConfig {
            id: id.to_string(),
            display_name: id.to_string(),
            binary: None,
            port: 0,
            icon: "app".into(),
            auto_start: true,
            status,
            transport: ConnectorTransport::Ipc,
            explicit_socket: None,
            matrix_app_address: None,
            instance_id: String::new(),
            start_failure: None,
            offline_notice: None,
        }
    }

    #[test]
    fn is_advanced_connector_matches_the_registered_advanced_list() {
        // The list is small on purpose: touching it changes what is hidden in
        // easy mode. Keep this in lockstep with `ADVANCED_CONNECTOR_IDS`.
        assert!(is_advanced_connector("kubestudio"));
        assert!(!is_advanced_connector("pick"));
        assert!(!is_advanced_connector("something-that-does-not-exist"));
    }

    #[test]
    fn managed_active_excludes_ipc_regardless_of_easy_mode() {
        // Externally-managed IPC connectors (`ipc-*`) are owned by another
        // process — this StrikeHub does not start, health-check, or preflight
        // them. Easy mode is orthogonal.
        assert!(!is_managed_active_connector("ipc-custom", false));
        assert!(!is_managed_active_connector("ipc-custom", true));
    }

    #[test]
    fn managed_active_hides_advanced_when_easy_mode_is_on() {
        // This is the whole point of the fix: with easy mode ON, the
        // preflight loop must NOT wait on kubestudio (it will never start),
        // so the KubeStudio tile does not show as "not responding" in a UI
        // that also hides the connector.
        assert!(!is_managed_active_connector("kubestudio", true));
        // pick is not advanced — it must still be preflighted in easy mode.
        assert!(is_managed_active_connector("pick", true));
    }

    #[test]
    fn managed_active_includes_advanced_when_easy_mode_is_off() {
        // Toggling easy mode off is what reveals + starts kubestudio; the
        // preflight effect must re-run and now include it.
        assert!(is_managed_active_connector("kubestudio", false));
        assert!(is_managed_active_connector("pick", false));
    }

    #[test]
    fn status_will_change_true_when_status_differs() {
        let connectors = vec![test_connector("pick", ConnectorStatus::Online)];
        assert!(status_will_change(
            &connectors,
            "pick",
            ConnectorStatus::Offline
        ));
    }

    #[test]
    fn status_will_change_false_when_status_same() {
        // The idempotency guard: re-marking an already-Offline connector must
        // be reported as a no-op so the caller skips connectors.set() (which
        // would re-trigger the start effect for nothing).
        let connectors = vec![test_connector("pick", ConnectorStatus::Offline)];
        assert!(!status_will_change(
            &connectors,
            "pick",
            ConnectorStatus::Offline
        ));
    }

    #[test]
    fn status_will_change_false_for_unknown_connector() {
        let connectors = vec![test_connector("pick", ConnectorStatus::Online)];
        assert!(!status_will_change(
            &connectors,
            "kubestudio",
            ConnectorStatus::Offline
        ));
    }

    #[test]
    fn status_will_change_checks_the_right_connector() {
        let connectors = vec![
            test_connector("pick", ConnectorStatus::Offline),
            test_connector("kubestudio", ConnectorStatus::Online),
        ];
        assert!(!status_will_change(
            &connectors,
            "pick",
            ConnectorStatus::Offline
        ));
        assert!(status_will_change(
            &connectors,
            "kubestudio",
            ConnectorStatus::Offline
        ));
    }

    fn at(base: std::time::Instant, offset: std::time::Duration) -> std::time::Instant {
        base.checked_add(offset)
            .expect("checked_add within test bounds")
    }

    #[test]
    fn ott_mint_allowed_without_recorded_failure() {
        // A connector that never failed (or whose failure was cleared on a
        // successful start) is always mintable.
        let mut cooldowns = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        assert!(ott_mint_allowed(
            &mut cooldowns,
            "pick",
            t0,
            OTT_MINT_COOLDOWN
        ));
        // The check is pure: it does not record anything.
        assert!(cooldowns.is_empty());
    }

    #[test]
    fn ott_mint_skipped_while_cooldown_active() {
        let mut cooldowns = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        cooldowns.insert("pick".to_string(), t0);

        // Well inside the window: skip.
        assert!(!ott_mint_allowed(
            &mut cooldowns,
            "pick",
            at(t0, std::time::Duration::from_secs(10)),
            OTT_MINT_COOLDOWN
        ));
        // Just inside the window (299s < 300s): still skip.
        assert!(!ott_mint_allowed(
            &mut cooldowns,
            "pick",
            at(
                t0,
                std::time::Duration::from_secs(OTT_MINT_COOLDOWN.as_secs() - 1)
            ),
            OTT_MINT_COOLDOWN
        ));
        // Re-checks do not refresh the window (the helper is a pure check;
        // the anchor stays at the recorded failure).
        assert_eq!(cooldowns.get("pick"), Some(&t0));
    }

    #[test]
    fn ott_mint_allowed_after_cooldown_elapses() {
        let mut cooldowns = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        cooldowns.insert("pick".to_string(), t0);

        // Exactly at the boundary the cooldown has elapsed (age >= cooldown)
        // and the mint is allowed again.
        assert!(ott_mint_allowed(
            &mut cooldowns,
            "pick",
            at(t0, OTT_MINT_COOLDOWN),
            OTT_MINT_COOLDOWN
        ));
        assert!(ott_mint_allowed(
            &mut cooldowns,
            "pick",
            at(t0, OTT_MINT_COOLDOWN + std::time::Duration::from_secs(1)),
            OTT_MINT_COOLDOWN
        ));
    }

    #[test]
    fn successful_start_clears_the_cooldown() {
        let mut cooldowns = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        // A failure was recorded and is inside the window.
        cooldowns.insert("pick".to_string(), t0);
        let t1 = at(t0, std::time::Duration::from_secs(10));
        assert!(!ott_mint_allowed(
            &mut cooldowns,
            "pick",
            t1,
            OTT_MINT_COOLDOWN
        ));

        // A successful start clears the recorded failure (clear_ott_failure
        // removes the entry from this same map), so the connector is
        // immediately mintable again even though the original window has not
        // elapsed.
        cooldowns.remove("pick");
        assert!(ott_mint_allowed(
            &mut cooldowns,
            "pick",
            t1,
            OTT_MINT_COOLDOWN
        ));
    }

    #[test]
    fn cooldowns_are_independent_per_connector() {
        let mut cooldowns = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        cooldowns.insert("pick".to_string(), t0);

        let t1 = at(t0, std::time::Duration::from_secs(10));
        // The failed connector is in cooldown...
        assert!(!ott_mint_allowed(
            &mut cooldowns,
            "pick",
            t1,
            OTT_MINT_COOLDOWN
        ));
        // ...but a sibling connector with no recorded failure is unaffected.
        assert!(ott_mint_allowed(
            &mut cooldowns,
            "kubestudio",
            t1,
            OTT_MINT_COOLDOWN
        ));
    }

    // Handles stashed by the root component below so the test can drive the
    // signals from outside the VirtualDom (Signal is Copy; set/read from
    // outside a scope is legal in dioxus 0.6). Signal is not Sync, so these
    // live in thread-locals — the test is single-threaded.
    thread_local! {
        static TEST_PENDING:
            std::cell::Cell<Option<Signal<Option<PendingAttributionReport>>>> =
            const { std::cell::Cell::new(None) };
        static TEST_HUB: std::cell::Cell<Option<Signal<HubConfig>>> =
            const { std::cell::Cell::new(None) };
    }

    fn attribution_test_app() -> Element {
        let pending = use_signal(|| None::<PendingAttributionReport>);
        let hub = use_signal(|| HubConfig {
            setup_complete: false,
            pick_tos_accepted: false,
            connectors: Default::default(),
            instance_ids: Default::default(),
            studio_url: None,
            easy_mode: None,
            allowlist: Default::default(),
            dynamic_connectors: Default::default(),
            attribution: Default::default(),
        });
        TEST_PENDING.with(|p| p.set(Some(pending)));
        TEST_HUB.with(|h| h.set(Some(hub)));
        rsx! {
            AttributionPersistence { pending, hub_config: hub, persist: AttributionPersistSink::NoOp }
        }
    }

    // Regression for jtomek's review on #133: the persistence effect must
    // re-run when the sign-in flow sets the pending-report signal. In
    // dioxus-signals 0.6.3 `take()` alone is a write and does not subscribe
    // an effect — only the read-before-take in `AttributionPersistence`
    // does. This drives a VirtualDom through set-then-persist and fails if
    // the record never lands (the take-only wiring dropped it, so
    // `needs_report` re-reported on every launch).
    #[test]
    fn attribution_persistence_persists_after_signin_sets_pending() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            // No disk, no env: the persist step is a no-op prop, so the test
            // cannot touch the config path on any platform (dirs::config_dir()
            // ignores XDG_CONFIG_HOME on macOS/Windows).
            let mut vdom = dioxus::dioxus_core::VirtualDom::new(attribution_test_app);
            vdom.rebuild_in_place();
            vdom.render_immediate_to_vec();

            // Mount: the effect ran once with pending = None — nothing persisted.
            let hub = TEST_HUB.with(|h| h.get()).unwrap();
            assert!(
                hub.read().attribution.is_empty(),
                "persistence effect must not write at mount"
            );

            // The sign-in flow's handoff: set the pending tuple, and the
            // report task completes its oneshot (oneshot buffers the send
            // until the receiver is awaited).
            let (tx, rx) = tokio::sync::oneshot::channel();
            let record = sh_core::AttributionRecord {
                product: "strikehub".into(),
                version: "0.1.21".into(),
                platform: "linux-x86_64-test".into(),
            };
            let mut pending = TEST_PENDING.with(|p| p.get()).unwrap();
            pending.set(Some((rx, "studio.test".to_string(), record)));
            tx.send(Ok(())).unwrap();

            // Drive the VirtualDom until the persistence effect has drained
            // the tuple and the spawned task wrote the record.
            let mut persisted = false;
            for _ in 0..500 {
                vdom.render_immediate_to_vec();
                tokio::task::yield_now().await;
                if !hub.read().attribution.is_empty() {
                    persisted = true;
                    break;
                }
            }
            assert!(
                persisted,
                "persistence effect never ran after the pending report was set (write-only wiring regression)"
            );
            let stored = hub.read().attribution.get("studio.test").cloned().unwrap();
            assert_eq!(stored.product, "strikehub");
            assert_eq!(stored.version, "0.1.21");

            // no env or tempdir to restore: the persist step never touched either
        });
    }

    #[test]
    #[allow(
        clippy::needless_borrows_for_generic_args,
        reason = "`clock` is reused across five ticks; clippy's by-value suggestion would move it on the first call"
    )]
    fn offline_notice_fires_once_on_the_transition_not_every_tick() {
        // The mid-activity failure notice (issue #62) is stamped exactly
        // once — on the Online -> Offline transition. A counting clock
        // proves steady offline ticks do not re-stamp it (firing on every
        // tick would bump the clock and rewrite the notice text).
        let mut c = test_connector("pick", ConnectorStatus::Online);
        // `Cell`, not a plain `mut`: the assertions read the count while the
        // clock closure is still alive (it is reused by the later ticks), and
        // a mutable capture would make those reads a borrow error (E0502).
        let stamps = std::cell::Cell::new(0u32);
        let mut clock = || {
            stamps.set(stamps.get() + 1);
            format!("T{}", stamps.get())
        };

        assert!(
            apply_health_tick(&mut c, false, &mut clock),
            "the transition is reported so the UI notice is raised"
        );
        assert_eq!(c.status, ConnectorStatus::Offline);
        let first = c
            .offline_notice
            .clone()
            .expect("the Online -> Offline transition stamps the notice");
        assert_eq!(first, "went offline at T1 UTC");

        // Steady offline ticks: same dead process — no re-stamping.
        for _ in 0..3 {
            assert!(
                !apply_health_tick(&mut c, false, &mut clock),
                "steady offline ticks must not raise another UI notice"
            );
        }
        assert_eq!(
            stamps.get(),
            1,
            "steady offline ticks must not re-stamp the notice"
        );
        assert_eq!(c.offline_notice.as_deref(), Some(first.as_str()));

        // Recovery clears the notice; the next failure episode fires again.
        assert!(!apply_health_tick(&mut c, true, &mut clock));
        assert_eq!(c.status, ConnectorStatus::Online);
        assert!(
            c.offline_notice.is_none(),
            "back online clears the stale notice"
        );
        assert!(apply_health_tick(&mut c, false, &mut clock));
        assert_eq!(
            stamps.get(),
            2,
            "a new failure episode fires the notice again"
        );
        assert_eq!(c.offline_notice.as_deref(), Some("went offline at T2 UTC"));
    }

    #[test]
    fn an_observed_exit_replaces_the_offline_notice_with_the_status() {
        // Crash during startup (never Online) and crash while Online both
        // end Offline with the exit status as the offline-screen notice.
        let report = sh_core::ExitReport {
            kind: sh_core::ExitKind::Panic,
            tail: vec!["thread 'main' panicked".into()],
            log_path: None,
        };
        for start in [ConnectorStatus::Checking, ConnectorStatus::Online] {
            let mut c = test_connector("pick", start);
            apply_health_tick(&mut c, false, || "T1".into());
            apply_exit(&mut c, &report, "12:00:03");
            assert_eq!(c.status, ConnectorStatus::Offline);
            assert_eq!(
                c.offline_notice.as_deref(),
                Some("exited with code 101 (Rust panic) at 12:00:03 UTC")
            );
        }
    }

    #[test]
    fn spawn_failure_mark_uses_the_failed_fetch_as_root_cause() {
        // The failed spawn is downstream of the failed fetch — the more
        // specific BinaryUnavailable mark records the root cause, not the
        // generic spawn error.
        let unavailable = sh_core::EnsureResult::Unavailable("download failed".into());
        assert_eq!(
            spawn_failure_mark(Some(&unavailable), "spawn error".into()),
            StartFailure::BinaryUnavailable("download failed".into())
        );
    }

    #[test]
    fn spawn_failure_mark_records_the_spawn_error_when_the_binary_was_available() {
        use std::path::PathBuf;
        let downloaded = sh_core::EnsureResult::Downloaded(PathBuf::from("/bin/connector"));
        assert_eq!(
            spawn_failure_mark(Some(&downloaded), "no such file".into()),
            StartFailure::SpawnFailed("no such file".into())
        );
        // A stale fallback binary still means the fetch produced a binary —
        // the spawn error is the cause to show.
        let stale = sh_core::EnsureResult::FallbackStale(PathBuf::from("/bin/old"), "old".into());
        assert_eq!(
            spawn_failure_mark(Some(&stale), "permission denied".into()),
            StartFailure::SpawnFailed("permission denied".into())
        );
        let current = sh_core::EnsureResult::AlreadyCurrent(PathBuf::from("/bin/cached"));
        assert_eq!(
            spawn_failure_mark(Some(&current), "exec format error".into()),
            StartFailure::SpawnFailed("exec format error".into())
        );
        // No fetch result at all (the fetch never ran for this connector):
        // still record the spawn error.
        assert_eq!(
            spawn_failure_mark(None, "boom".into()),
            StartFailure::SpawnFailed("boom".into())
        );
    }
}
