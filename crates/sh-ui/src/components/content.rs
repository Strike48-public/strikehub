use dioxus::prelude::*;
use sh_core::{ConnectorStatus, ConnectorTransport};

use super::logo::Strike48Logo;
use super::setup::{ConnectorCards, CustomConnector, SetupConnector, SetupView};

#[component]
pub fn ContentArea(
    active_name: Option<String>,
    active_url: Option<String>,
    active_status: Option<ConnectorStatus>,
    proxy_port: Option<u16>,
    active_port: Option<u16>,
    active_transport: Option<ConnectorTransport>,
    active_id: Option<String>,
    /// Matrix app address for routing through `/app-content/{address}/`.
    #[props(default)]
    matrix_app_address: Option<String>,
    /// Set when the health loop saw this connector go from Online to Offline
    /// (killed/crashed, possibly mid-activity) — surfaced on the offline
    /// screen so a mid-activity death is visible, not just a status dot
    /// (issue #62).
    #[props(default)]
    active_offline_notice: Option<String>,
    /// Pre-formatted start-failure reason for the active connector (issue
    /// #62): spawn/fetch failures used to be log-only.
    #[props(default)]
    active_start_failure: Option<String>,
    show_setup: bool,
    setup_connectors: Vec<SetupConnector>,
    custom_connectors: Vec<CustomConnector>,
    on_add_custom: EventHandler<(String, String)>,
    on_remove_custom: EventHandler<String>,
    on_select: EventHandler<String>,
    #[props(default)] on_hover: Option<EventHandler<Option<String>>>,
    #[props(default)] hovered_id: Option<String>,
    #[props(default = 0)] auth_version: u32,
    #[props(default = false)] dev_mode: bool,
    #[props(default = false)] easy_mode: bool,
    #[props(default)] on_toggle_easy_mode: Option<EventHandler<()>>,
) -> Element {
    // Tracks the connector URL whose iframe has finished loading, so we can
    // fade it in and suppress the unstyled first-frame flash (FOUC).
    let mut loaded_url = use_signal(|| None::<String>);

    // Choose the content URL based on transport mode:
    //   IPC  → connector://{id}/liveview  (custom protocol handler via bridge)
    //          Bridge injects __MATRIX_API_URL__ pointing at the auth proxy,
    //          which proxies /api/v1alpha → /v1alpha/graphql with JWT.
    //   TCP  → http://127.0.0.1:{proxy}/c/{port}/liveview  (auth proxy)
    let url = match active_transport {
        Some(ConnectorTransport::Ipc) => active_id.as_ref().map(|id| {
            #[cfg(not(feature = "desktop"))]
            {
                // Server / liveview mode — use a plain HTTP path that the
                // axum router handles.
                format!("/connector/{}/liveview", id)
            }
            #[cfg(feature = "desktop")]
            {
                // Windows/WebView2 uses http:// for the dioxus custom protocol,
                // Linux/macOS piggyback on the dioxus:// scheme so the iframe
                // stays same-origin (WebKitGTK blocks custom schemes in iframes).
                if cfg!(target_os = "windows") {
                    format!("http://dioxus.index.html/connector/{}/liveview", id)
                } else {
                    format!("dioxus://index.html/connector/{}/liveview", id)
                }
            }
        }),
        _ => match (proxy_port, active_port) {
            (Some(pp), Some(cp)) => Some(format!("http://127.0.0.1:{}/c/{}/liveview", pp, cp)),
            _ => active_url.clone(),
        },
    };

    // Append auth_version as a cache-buster to force iframe reload when auth state changes
    let url = url.map(|u| {
        if auth_version > 0 {
            let sep = if u.contains('?') { "&" } else { "?" };
            format!("{}{}_av={}", u, sep, auth_version)
        } else {
            u
        }
    });

    let active_connectors: Vec<SetupConnector> = setup_connectors
        .iter()
        .filter(|c| c.enabled)
        .cloned()
        .collect();

    rsx! {
        div { class: "content-area",
            if show_setup {
                SetupView {
                    connectors: setup_connectors,
                    custom_connectors: custom_connectors,
                    on_add_custom: on_add_custom,
                    on_remove_custom: on_remove_custom,
                    on_select: on_select,
                    on_hover: on_hover,
                    hovered_id: hovered_id.clone(),
                    dev_mode: dev_mode,
                    easy_mode: easy_mode,
                    on_toggle_easy_mode: on_toggle_easy_mode,
                }
            } else {
                match (&active_name, &url, &active_status) {
                    (Some(_name), Some(url), Some(ConnectorStatus::Online)) => {
                        // Fade the iframe in once it has loaded, over a dark
                        // wrapper background. This hides the brief unstyled flash
                        // (white page + logo) some connectors show before their
                        // own CSS applies — a central FOUC guard so each subapp
                        // doesn't have to solve it. `key` on the URL remounts the
                        // iframe per connector so `onload` fires on every switch.
                        let onload_url = url.clone();
                        let is_loaded = loaded_url.read().as_deref() == Some(url.as_str());
                        rsx! {
                            div { class: "content-frame-wrapper",
                                iframe {
                                    key: "{url}",
                                    class: if is_loaded { "content-webview loaded" } else { "content-webview" },
                                    src: "{url}",
                                    allow: "clipboard-read; clipboard-write; autoplay; fullscreen; accelerometer; gyroscope",
                                    onload: move |_| loaded_url.set(Some(onload_url.clone())),
                                }
                            }
                        }
                    },
                    (Some(name), _, Some(ConnectorStatus::Checking)) => rsx! {
                        div { class: "content-offline",
                            h3 { "Connecting to {name}..." }
                            p { "Checking if the connector is running." }
                        }
                    },
                    (Some(name), _, Some(ConnectorStatus::Offline)) => {
                        let has_notice = active_offline_notice.is_some();
                        let has_failure = active_start_failure.is_some();
                        rsx! {
                            div { class: "content-offline",
                                h3 { "{name} is offline" }
                                if let Some(notice) = &active_offline_notice {
                                    // It was running and is no longer: if an
                                    // activity (e.g. a download) was in flight it
                                    // was interrupted. Point at the durable
                                    // record — the per-connector log file (the
                                    // interrupted run's output; if the connector
                                    // has already been restarted, it sits in the
                                    // rotated .prev.log).
                                    p { class: "content-offline-detail",
                                        "It {notice}. If an activity was running, it was interrupted — the connector's output is saved in its per-connector log."
                                    }
                                }
                                if let Some(fail) = &active_start_failure {
                                    p { class: "content-offline-detail",
                                        "Last start failure: {fail}"
                                    }
                                }
                                if !has_notice && !has_failure {
                                    p { "The connector will appear here once it's online." }
                                }
                                if (has_notice || has_failure) && cfg!(feature = "desktop") {
                                    button {
                                        class: "notice-action",
                                        onclick: move |_| crate::notices::open_log_dir(),
                                        "Open logs folder"
                                    }
                                }
                            }
                        }
                    },
                    _ => {
                        rsx! {
                            div { class: "content-empty",
                                Strike48Logo { width: "180px" }
                                h2 { "StrikeHub" }
                                if !active_connectors.is_empty() {
                                    ConnectorCards {
                                        connectors: active_connectors.clone(),
                                        on_select: on_select,
                                        on_hover: on_hover,
                                        hovered_id: hovered_id.clone(),
                                    }
                                }
                            }
                        }
                    },
                }
            }
        }
    }
}
