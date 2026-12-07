use dioxus::prelude::*;

use crate::notices::{NoticeLevel, UiNotice};

/// Connector-failure notices (issue #62), stacked over the main UI so they
/// are seen whatever screen is open. Each one can be dismissed; the "Open
/// logs folder" action reveals strikehub.log and the connector logs.
#[component]
pub fn NoticeStack(notices: Vec<UiNotice>, on_dismiss: EventHandler<String>) -> Element {
    if notices.is_empty() {
        return rsx! {};
    }
    // Newest on top.
    let ordered: Vec<UiNotice> = notices.into_iter().rev().collect();
    rsx! {
        div { class: "notice-stack", role: "status", aria_live: "polite",
            for n in ordered {
                {
                    let key = n.key.clone();
                    let level = match n.level {
                        NoticeLevel::Error => "error",
                        NoticeLevel::Warning => "warning",
                    };
                    let detail = n.detail.join("\n");
                    rsx! {
                        div { key: "{n.key}", class: "notice notice-{level}",
                            div { class: "notice-head",
                                span { class: "notice-title", "{n.title}" }
                                button {
                                    class: "notice-dismiss",
                                    title: "Dismiss",
                                    onclick: move |_| on_dismiss.call(key.clone()),
                                    "×"
                                }
                            }
                            p { class: "notice-body", "{n.body}" }
                            if !detail.is_empty() {
                                div { class: "notice-detail-label", "Last output:" }
                                pre { class: "notice-detail", "{detail}" }
                            }
                            if cfg!(feature = "desktop") {
                                button {
                                    class: "notice-action",
                                    onclick: move |_| crate::notices::open_log_dir(),
                                    "Open logs folder"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Folder icon button for the sidebar rail: one click to the log directory
/// from any screen (issue #62). Desktop only.
#[component]
pub fn OpenLogsRailButton() -> Element {
    if !cfg!(feature = "desktop") {
        return rsx! {};
    }
    let title = sh_core::log_dir()
        .map(|d| format!("Open logs folder ({})", d.display()))
        .unwrap_or_else(|| "Open logs folder".to_string());
    rsx! {
        div {
            class: "rail-action rail-logs",
            title: "{title}",
            onclick: move |_| crate::notices::open_log_dir(),
            svg {
                width: "20",
                height: "20",
                view_box: "0 0 24 24",
                fill: "none",
                xmlns: "http://www.w3.org/2000/svg",
                // Lucide "folder-open"
                path {
                    d: "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2",
                    stroke: "currentColor",
                    stroke_width: "1.5",
                    stroke_linecap: "round",
                    stroke_linejoin: "round",
                }
            }
        }
    }
}
