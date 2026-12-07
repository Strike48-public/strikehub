/// StrikeHub uses the Strike48 design system — a dark ops-console aesthetic
/// with cool-blue undertones, IBM Plex typography, and dense spacing.
pub fn theme_css() -> &'static str {
    r#"
        :root {
            /* Strike48 "Sage" DS — muted sage-green pastel on near-black,
               Material-3 shapes. Dark ink on all sage-filled controls. */

            /* Neutral scale — aligned to the Sage DS surface ladder
               (darkest → lightest). DS refs in comments. */
            --ink-900: #101312;   /* deepest — rail + content + input bg (DS --p3) */
            --ink-850: #141715;   /* body chrome bg (DS --bg) */
            --ink-800: #242b27;   /* card / elevated surface (DS --surf) */
            --ink-750: #2c352f;   /* hover surface (DS --surf2) */
            --ink-700: #333d37;   /* card border / active surface */
            --ink-650: #3c4640;   /* stronger hover */
            --ink-600: #454f48;   /* active */
            --ink-500: #55605a;   /* muted / offline */
            --ink-400: #78847d;   /* secondary text (DS --dim) */
            --ink-300: #a7b2ab;   /* tertiary / muted text (DS --mut) */
            --ink-200: #cfd6d1;   /* body text */
            --ink-100: #e9eeeb;   /* headings / emphasis (DS --tx) */

            /* Semantic mappings */
            --chrome:            var(--ink-850);
            --chrome-foreground: var(--ink-200);
            --chrome-muted:      var(--ink-400);
            --chrome-border:     var(--ink-700);
            --chrome-hover:      var(--ink-650);
            --chrome-active:     var(--ink-600);
            --chrome-active-fg:  var(--ink-100);
            --chrome-input-bg:   var(--ink-900);
            --chrome-card:       var(--ink-800);
            --chrome-card-border:var(--ink-700);

            /* Sage brand — light pastel; text ON it must be dark ink. */
            --brand-300: #b9d4c6;   /* light sage */
            --brand-500: #9cbfae;   /* primary · sage (Sage --em-brand) */
            --brand-600: #7fa894;   /* deeper sage / hover (Sage --em-brand-strong) */
            --brand-700: #6b9280;   /* deepest */

            --accent:            var(--brand-500);
            --accent-hover:      var(--brand-600);
            --accent-foreground: #151a17;   /* dark ink on sage (DS --on-pri) — REQUIRED */

            /* Gold secondary accent (DS --acc / --gold): highlighted numerics,
               privilege/admin chips. Distinct from the sage primary. */
            --gold: #c9b27e;

            /* Status colors (Sage DS: --ok --warn --err --info) */
            --status-critical:    #d99a9a;   /* muted rose (DS --err) */
            --status-high:        #d9b07c;   /* warm amber */
            --status-medium:      #9cbfae;   /* sage */
            --status-low:         #55605a;   /* muted */
            --status-open:        #9cbfae;
            --status-in-progress: #d9b07c;   /* amber (DS --warn) */
            --status-waiting:     #b9a9d4;   /* muted lavender */
            --status-resolved:    #8fc4ab;   /* mint (DS --ok) */
            --status-closed:      #3a433d;
            --status-info:        #9cb8bf;   /* muted blue (DS --info) */

            --success:     var(--status-resolved);
            --warning:     var(--status-in-progress);
            --destructive: var(--status-critical);
            --info:        var(--status-info);

            /* Status tint backgrounds (DS --ok-bg etc): low-alpha fills behind
               pills/badges/notes so tinted surfaces are consistent. */
            --ok-bg:   rgba(143, 196, 171, 0.14);
            --warn-bg: rgba(217, 176, 124, 0.14);
            --err-bg:  rgba(217, 154, 154, 0.14);
            --info-bg: rgba(156, 184, 191, 0.14);
            --tint:    rgba(156, 191, 174, 0.16);   /* sage selection/hover wash (DS --tint) */

            /* Glass surfaces (DS --glass-*): frosted panels for cards/overlays. */
            --glass-bg:   rgba(255, 255, 255, 0.05);
            --glass-line: rgba(255, 255, 255, 0.09);
            --glass-sh:   0 14px 34px rgba(6, 12, 9, 0.30), inset 0 1px 0 rgba(255, 255, 255, 0.06);

            /* Typography — IBM Plex (unchanged) */
            --font-sans: 'IBM Plex Sans', ui-sans-serif, system-ui, sans-serif;
            --font-mono: 'IBM Plex Mono', ui-monospace, monospace;
            --font-size: 13px;

            /* Radius — Sage Material-3 shapes (rounder than the old console) */
            --radius-xs: 6px;
            --radius-sm: 8px;     /* default control radius (DS most-used) */
            --radius-md: 12px;    /* inputs / notes */
            --radius-lg: 16px;    /* cards */
            --radius-pill: 999px; /* buttons / badges / chips */
            --radius: var(--radius-sm);

            /* Shadows */
            --shadow-subtle: 0 1px 3px rgba(0, 0, 0, 0.35);
            --shadow-overlay: 0 8px 24px rgba(0, 0, 0, 0.5);

            --rail-width: 48px;

            color-scheme: dark;
        }

        * { box-sizing: border-box; margin: 0; padding: 0; }

        /* Strike48 scrollbars — visible, styled */
        *::-webkit-scrollbar { width: 8px; height: 8px; }
        *::-webkit-scrollbar-track { background: var(--ink-850); }
        *::-webkit-scrollbar-thumb { background: var(--ink-650); border-radius: var(--radius-sm); }
        *::-webkit-scrollbar-thumb:hover { background: var(--ink-600); }

        /* Selection */
        ::selection { background: var(--tint); color: var(--ink-100); }

        /* Focus — border-color only, no rings */
        *:focus { outline: none; }
        *:focus-visible { outline: 2px solid var(--brand-500); outline-offset: 1px; border-radius: var(--radius-xs); }
        input:focus-visible, textarea:focus-visible, select:focus-visible {
            outline: none;
            border-color: var(--brand-500);
        }

        html, body { height: 100%; }

        body {
            font-family: var(--font-sans);
            font-size: var(--font-size);
            font-feature-settings: 'cv11', 'ss01', 'ss03';
            -webkit-font-smoothing: antialiased;
            text-rendering: optimizeLegibility;
            background: var(--chrome);
            color: var(--chrome-foreground);
            line-height: 1.5;
        }

        /* Live indicator animations */
        @keyframes pulseDot {
            0%, 100% { opacity: 1; transform: scale(1); }
            50% { opacity: 0.45; transform: scale(0.85); }
        }
        .live-dot { animation: pulseDot 1.4s ease-in-out infinite; }
    "#
}

/// No theme switching needed — hub is always neutral.
pub fn theme_init_script() -> &'static str {
    ""
}

pub fn app_css() -> &'static str {
    r#"
        .app-shell {
            display: flex;
            flex-direction: column;
            height: 100vh;
            overflow: hidden;
        }

        .app-container {
            display: flex;
            flex: 1;
            min-height: 0;
            outline: none;
        }

        /* ── Sidebar Icon Rail (Strike48: 48px, left-border active indicator) ── */
        .sidebar-rail {
            display: flex;
            flex-direction: column;
            align-items: center;
            width: var(--rail-width);
            flex-shrink: 0;
            background: var(--ink-900);
            padding: 8px 0;
            user-select: none;
            overflow: hidden;
            border-right: 1px solid var(--ink-700);
        }

        .rail-logo {
            display: flex;
            align-items: center;
            justify-content: center;
            width: 32px;
            height: 32px;
            border-radius: var(--radius-md);
            background: var(--ink-800);
            margin-bottom: 4px;
            flex-shrink: 0;
            cursor: pointer;
        }

        .rail-separator {
            width: 24px;
            height: 1px;
            background: var(--ink-700);
            margin: 6px 0;
            flex-shrink: 0;
        }

        .rail-connectors {
            flex: 1;
            display: flex;
            flex-direction: column;
            align-items: center;
            gap: 2px;
            padding: 4px 0;
            overflow-y: auto;
            width: 100%;
        }

        .rail-item {
            position: relative;
            display: flex;
            align-items: center;
            justify-content: center;
            width: 36px;
            height: 36px;
            border-radius: var(--radius-md);
            cursor: pointer;
            transition: background 0.15s;
        }

        .rail-item:hover,
        .rail-item.hovered {
            background: var(--ink-750);
        }

        .rail-item.active {
            background: var(--ink-700);
        }

        .rail-item.active .rail-icon .connector-icon {
            color: var(--ink-100);
        }

        .rail-icon-wrapper {
            position: relative;
            display: flex;
            align-items: center;
            justify-content: center;
        }

        .rail-icon {
            display: flex;
            align-items: center;
            justify-content: center;
            color: var(--ink-400);
            transition: color 0.15s;
        }

        .rail-item:hover .rail-icon,
        .rail-item.hovered .rail-icon {
            color: var(--ink-200);
        }

        .rail-item.active .rail-icon {
            color: var(--ink-100);
        }

        .rail-status-dot {
            position: absolute;
            bottom: -2px;
            right: -2px;
            width: 8px;
            height: 8px;
            border-radius: 50%;
            border: 2px solid var(--ink-900);
        }

        .rail-status-dot.online  { background: var(--status-resolved); }
        .rail-status-dot.online.live-dot { animation: pulseDot 1.4s ease-in-out infinite; }
        .rail-status-dot.offline { background: var(--ink-500); opacity: 0.5; }
        .rail-status-dot.checking { background: var(--status-in-progress); }


        /* ── Rail footer actions ── */
        .rail-footer {
            display: flex;
            flex-direction: column;
            align-items: center;
            gap: 2px;
            padding-top: 6px;
            border-top: 1px solid var(--ink-700);
            margin-top: auto;
            width: 100%;
        }

        .rail-action {
            display: flex;
            align-items: center;
            justify-content: center;
            width: 36px;
            height: 36px;
            border-radius: var(--radius-sm);
            cursor: pointer;
            color: var(--ink-400);
            transition: background 0.15s, color 0.15s;
        }

        .rail-action:hover {
            background: var(--ink-750);
            color: var(--ink-200);
        }

        .rail-action.signed-in {
            color: var(--status-resolved);
        }

        .rail-action.signed-in:hover {
            color: var(--ink-200);
        }

        .rail-action.signing-in {
            opacity: 0.5;
            cursor: default;
        }

        .rail-settings {
            color: var(--ink-400);
        }

        .rail-settings.active {
            background: var(--ink-700);
            color: var(--ink-100);
        }

        /* ── Settings row + easy-mode toggle switch ── */
        .settings-row {
            display: flex;
            align-items: center;
            justify-content: space-between;
            gap: 24px;
            width: 100%;
            max-width: 480px;
            padding: 16px 18px;
            margin-bottom: 8px;
            background: var(--chrome-card);
            border: 1px solid var(--chrome-card-border);
            border-radius: var(--radius-lg);
        }
        .settings-row-text {
            display: flex;
            flex-direction: column;
            gap: 2px;
            text-align: left;
        }
        .settings-row-label {
            font-size: 14px;
            font-weight: 600;
            color: var(--ink-100);
        }
        .settings-row-desc {
            font-size: 12px;
            color: var(--ink-400);
        }

        /* iOS-style toggle switch (a <button>, not a checkbox — the liveview
           form-data path panics on checkbox onchange). `.easy-toggle-on` = on. */
        .easy-toggle {
            position: relative;
            display: inline-block;
            width: 46px;
            height: 28px;
            flex-shrink: 0;
            padding: 0;
            border: none;
            background: none;
            cursor: pointer;
        }
        .easy-toggle-track {
            position: absolute;
            inset: 0;
            background: var(--ink-600);
            border-radius: 999px;
            transition: background 0.2s ease;
        }
        .easy-toggle-track::before {
            content: "";
            position: absolute;
            top: 3px;
            left: 3px;
            width: 22px;
            height: 22px;
            background: #fff;
            border-radius: 50%;
            transition: transform 0.2s ease;
        }
        .easy-toggle.easy-toggle-on .easy-toggle-track { background: var(--accent); }
        .easy-toggle.easy-toggle-on .easy-toggle-track::before {
            transform: translateX(18px);
            background: var(--accent-foreground);
        }
        .easy-toggle:hover { background: none; }

        /* ── Content area ── */
        .content-area {
            flex: 1;
            display: flex;
            flex-direction: column;
            min-height: 0;
            background: var(--ink-900);
            overflow: hidden;
        }

        .content-frame-wrapper {
            flex: 1;
            position: relative;
            overflow: hidden;
            /* Dark backdrop behind the iframe so the fade-in reveals over the
               app's own dark theme, not a white gap. */
            background: var(--ink-900);
        }

        .content-webview {
            position: absolute;
            inset: 0;
            width: 100%;
            height: 100%;
            border: none;
            /* Hidden until the connector's page has loaded (and had a moment to
               apply its own CSS), then faded in — a central FOUC guard so each
               connector doesn't flash its unstyled first frame. */
            opacity: 0;
            transition: opacity 0.25s ease;
        }
        .content-webview.loaded {
            opacity: 1;
        }

        .content-empty, .content-offline, .setup-view {
            flex: 1;
            display: flex;
            flex-direction: column;
            align-items: center;
            justify-content: center;
            gap: 16px;
            color: var(--ink-400);
        }

        .content-empty h2, .setup-view h2, .content-offline h3 {
            font-weight: 600;
            color: var(--ink-100);
        }

        /* Issue #62: detail lines on the connector offline screen (went-offline
           notice, last start failure). */
        .content-offline-detail {
            color: var(--status-warning, var(--ink-300));
            font-size: 12px;
            max-width: 480px;
            text-align: center;
            line-height: 1.5;
        }

        .content-empty h2, .setup-view h2 { font-size: 18px; margin-bottom: 8px; }
        .content-offline h3 { font-size: 14px; }

        .content-offline p {
            font-size: 13px;
            max-width: 360px;
            text-align: center;
            color: var(--ink-400);
        }

        .connector-cards {
            display: flex;
            flex-wrap: wrap;
            gap: 12px;
            justify-content: center;
            max-width: 720px;
        }

        .connector-card {
            width: 200px;
            padding: 20px 16px 16px;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-lg);
            background: var(--ink-800);
            cursor: pointer;
            text-align: center;
            display: flex;
            flex-direction: column;
            align-items: center;
            position: relative;
            transition: border-color 0.15s, background 0.15s;
        }

        .connector-card:hover,
        .connector-card.hovered {
            border-color: var(--ink-600);
            background: var(--ink-750);
        }

        .connector-card.add-card {
            cursor: default;
        }

        .card-icon-wrapper {
            display: flex;
            align-items: center;
            justify-content: center;
            width: 44px;
            height: 44px;
            border-radius: var(--radius-md);
            background: var(--ink-700);
            margin-bottom: 12px;
        }

        .connector-card:hover .card-icon-wrapper,
        .connector-card.hovered .card-icon-wrapper {
            background: var(--ink-650);
        }

        .card-icon {
            color: var(--ink-400);
        }

        .connector-card:hover .card-icon,
        .connector-card.hovered .card-icon {
            color: var(--ink-200);
        }

        .card-name {
            font-size: 13px;
            font-weight: 600;
            color: var(--ink-100);
            margin-bottom: 4px;
        }

        .card-description {
            font-size: 11px;
            color: var(--ink-400);
            line-height: 1.4;
        }

        .card-socket-path {
            font-family: var(--font-mono);
            font-size: 10.5px;
            word-break: break-all;
            color: var(--ink-400);
        }

        .custom-socket-input {
            flex: 1;
            min-width: 0;
            padding: 6px 10px;
            font-size: 12px;
            font-family: var(--font-mono);
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-900);
            color: var(--ink-200);
            outline: none;
        }

        .custom-socket-input:focus { border-color: var(--brand-500); }

        /* ── Custom connector card ── */
        .custom-card-form {
            display: flex;
            gap: 6px;
            margin-top: 4px;
        }

        .custom-name-input {
            flex: 1;
            min-width: 0;
            padding: 6px 10px;
            font-size: 12px;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-900);
            color: var(--ink-200);
            outline: none;
        }

        .custom-name-input:focus { border-color: var(--brand-500); }

        .custom-add-btn {
            padding: 6px 12px;
            font-size: 12px;
            font-weight: 600;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-750);
            color: var(--ink-200);
            cursor: pointer;
            transition: all 0.15s;
        }

        .custom-add-btn:hover {
            border-color: var(--brand-500);
            background: var(--ink-700);
        }

        .card-remove-btn {
            position: absolute;
            top: 8px;
            right: 8px;
            display: flex;
            align-items: center;
            justify-content: center;
            width: 22px;
            height: 22px;
            background: none;
            border: 1px solid transparent;
            border-radius: var(--radius-sm);
            color: var(--ink-500);
            cursor: pointer;
            font-size: 14px;
            line-height: 1;
            padding: 0;
            transition: all 0.15s;
        }

        .card-remove-btn:hover {
            color: var(--status-critical);
            border-color: var(--status-critical);
            background: var(--err-bg);
        }

        /* ── Auth status (kept for setup view compatibility) ── */
        .auth-status {
            color: var(--status-resolved);
            font-weight: 600;
            font-size: 12px;
            font-family: var(--font-mono);
            text-transform: uppercase;
            letter-spacing: 0.05em;
        }

        /* ── Login overlay ── */
        .login-overlay {
            position: relative;
            flex: 1;
            display: flex;
            flex-direction: column;
            align-items: center;
            justify-content: center;
            gap: 16px;
            background: var(--ink-900);
            min-height: 0;
        }

        .strike48-logo {
            height: auto;
        }

        .login-title {
            font-size: 18px;
            font-weight: 600;
            color: var(--ink-100);
            margin-top: 4px;
        }


        .login-url-group {
            display: flex;
            flex-direction: column;
            gap: 6px;
            width: 320px;
            max-width: 90%;
        }

        .login-url-label {
            font-size: 11px;
            font-weight: 600;
            font-family: var(--font-mono);
            text-transform: uppercase;
            letter-spacing: 0.05em;
            color: var(--ink-400);
            text-align: left;
        }

        .login-url-input {
            padding: 8px 12px;
            font-size: 13px;
            font-family: inherit;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-850);
            color: var(--ink-200);
            outline: none;
            transition: border-color 0.15s;
        }

        .login-url-input:focus {
            border-color: var(--brand-500);
        }

        .login-url-input:disabled {
            opacity: 0.5;
            cursor: default;
        }

        .login-btn {
            margin-top: 8px;
            padding: 12px 28px;
            font-size: 14px;
            font-weight: 600;
            font-family: var(--font-sans);
            border: none;
            border-radius: var(--radius-pill);
            background: var(--accent);
            color: var(--accent-foreground);
            cursor: pointer;
            transition: background 0.15s;
        }

        .login-btn:hover { background: var(--accent-hover); }

        .login-btn.disabled,
        .login-btn:disabled {
            opacity: 0.6;
            cursor: default;
        }

        /* Waiting state for an in-flight OAuth flow (#379): the browser is
           doing the work — re-open the page, copy the link, or cancel. */
        .login-waiting {
            display: flex;
            flex-direction: column;
            align-items: center;
            gap: 10px;
            margin-top: 4px;
            max-width: 380px;
        }

        .login-waiting-text {
            font-size: 12px;
            color: var(--ink-400);
            text-align: center;
            line-height: 1.5;
            margin: 0;
        }

        .login-waiting-actions {
            display: flex;
            gap: 8px;
            flex-wrap: wrap;
            justify-content: center;
        }

        .login-waiting-btn {
            padding: 7px 14px;
            font-size: 12px;
            font-weight: 500;
            font-family: var(--font-sans);
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-pill);
            background: var(--ink-850);
            color: var(--ink-200);
            cursor: pointer;
            transition: border-color 0.15s, background 0.15s;
        }

        .login-waiting-btn:hover {
            border-color: var(--brand-500);
            background: var(--ink-800);
        }

        .login-waiting-cancel {
            color: var(--status-critical);
            border-color: rgba(217, 154, 154, 0.35);
        }

        .login-waiting-cancel:hover {
            border-color: var(--status-critical);
            background: var(--err-bg);
        }

        .login-error {
            margin-bottom: 8px;
            padding: 8px 14px;
            font-size: 13px;
            color: var(--status-critical);
            background: var(--err-bg);
            border: 1px solid rgba(217, 154, 154, 0.25);
            border-radius: var(--radius-sm);
            max-width: 320px;
            text-align: center;
        }

        .login-custom-url-link {
            margin-top: 4px;
            font-size: 13px;
            color: var(--brand-500);
            text-decoration: none;
            cursor: pointer;
        }

        .login-custom-url-link:hover {
            text-decoration: underline;
        }

        .login-clear-cache-link {
            margin-top: 12px;
            font-size: 12px;
            color: var(--ink-500);
            text-decoration: none;
            cursor: pointer;
        }

        .login-clear-cache-link:hover {
            text-decoration: underline;
            color: var(--ink-300);
        }

        .login-cache-msg {
            font-size: 12px;
            color: var(--status-resolved);
            margin: 4px 0 0 0;
        }

        .login-telemetry-notice {
            position: absolute;
            bottom: 24px;
            left: 50%;
            transform: translateX(-50%);
            font-size: 10px;
            color: var(--ink-600);
            text-align: center;
            max-width: 320px;
            line-height: 1.4;
            margin: 0;
        }

        /* ── TOS overlay ── */
        .tos-overlay {
            flex: 1;
            display: flex;
            flex-direction: column;
            align-items: center;
            justify-content: center;
            gap: 16px;
            background: var(--ink-900);
            min-height: 0;
        }

        .tos-icon {
            color: var(--status-in-progress);
        }

        .tos-heading {
            font-size: 18px;
            font-weight: 600;
            color: var(--ink-100);
        }

        .tos-body {
            max-width: 560px;
            max-height: 300px;
            overflow-y: auto;
            padding: 16px 20px;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-800);
        }

        .tos-text {
            font-size: 12px;
            color: var(--ink-400);
            line-height: 1.7;
        }

        .tos-text strong {
            color: var(--ink-200);
        }

        .tos-buttons {
            display: flex;
            gap: 10px;
            margin-top: 4px;
        }

        .tos-btn-accept {
            padding: 8px 28px;
            font-size: 13px;
            font-weight: 600;
            border: none;
            border-radius: var(--radius-sm);
            background: var(--brand-500);
            color: var(--accent-foreground);
            cursor: pointer;
            transition: background 0.15s;
        }

        .tos-btn-accept:hover { background: var(--brand-600); }

        .tos-btn-decline {
            padding: 8px 28px;
            font-size: 13px;
            font-weight: 600;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: transparent;
            color: var(--ink-400);
            cursor: pointer;
            transition: background 0.15s, color 0.15s;
        }

        .tos-btn-decline:hover {
            background: var(--ink-750);
            color: var(--ink-200);
        }

        .tos-link {
            color: var(--brand-500);
            text-decoration: underline;
            text-underline-offset: 2px;
        }

        .tos-link:hover {
            color: var(--brand-300);
        }

        /* ── Preflight wizard (Strike48 progress stepper pattern) ── */
        .preflight-overlay {
            flex: 1;
            display: flex;
            flex-direction: column;
            background: var(--ink-900);
            min-height: 0;
        }

        .preflight-header {
            display: flex;
            align-items: center;
            gap: 14px;
            padding: 16px 24px;
            border-bottom: 1px solid var(--ink-700);
            flex-shrink: 0;
        }

        .preflight-icon { color: var(--brand-500); flex-shrink: 0; }

        .preflight-header-text { flex: 1; min-width: 0; }

        .preflight-heading {
            font-size: 18px;
            font-weight: 600;
            color: var(--ink-100);
            margin: 0;
        }

        .preflight-step-label {
            font-size: 11px;
            font-family: var(--font-mono);
            text-transform: uppercase;
            letter-spacing: 0.05em;
            color: var(--ink-400);
            margin: 2px 0 0;
        }

        /* Step pills (Strike48 progress stepper) */
        .preflight-steps {
            display: flex;
            align-items: center;
            gap: 0;
            flex-shrink: 0;
        }

        .step-pill {
            width: 26px;
            height: 26px;
            border-radius: 50%;
            border: 2px solid var(--ink-700);
            background: transparent;
            color: var(--ink-500);
            font-size: 11px;
            font-weight: 600;
            cursor: pointer;
            display: flex;
            align-items: center;
            justify-content: center;
            transition: all 0.15s;
        }
        .step-pill.active {
            border-color: var(--brand-500);
            background: var(--brand-500);
            color: var(--accent-foreground);
        }
        .step-pill.done {
            border-color: var(--status-resolved);
            color: var(--status-resolved);
        }
        .step-pill:disabled {
            opacity: 0.5;
            cursor: default;
        }

        .step-connector {
            width: 20px;
            height: 2px;
            background: var(--ink-700);
        }

        /* Scrollable content */
        .preflight-scroll {
            flex: 1;
            overflow-y: auto;
            padding: 20px 24px;
            display: flex;
            flex-direction: column;
            align-items: center;
        }

        .preflight-checking-msg {
            font-size: 13px;
            color: var(--ink-400);
            text-align: center;
            padding: 40px 0;
        }

        .preflight-step-spinner {
            display: flex;
            align-items: center;
            gap: 10px;
            font-size: 13px;
            color: var(--ink-400);
            padding: 8px 0;
        }

        .preflight-body {
            max-width: 600px;
            width: 100%;
            display: flex;
            flex-direction: column;
            gap: 12px;
        }

        .preflight-intro {
            font-size: 13px;
            color: var(--ink-400);
            margin: 0 0 4px;
        }

        /* Collapsible groups */
        .preflight-group {
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-800);
            overflow: hidden;
        }

        .preflight-group-header {
            display: flex;
            align-items: center;
            gap: 10px;
            padding: 10px 14px;
            cursor: pointer;
            user-select: none;
            transition: background 0.1s;
        }
        .preflight-group-header:hover { background: var(--ink-750); }

        .preflight-group-chevron {
            font-size: 10px;
            color: var(--ink-500);
            width: 14px;
            text-align: center;
            flex-shrink: 0;
        }

        .preflight-group-name {
            font-size: 13px;
            font-weight: 600;
            color: var(--ink-200);
            margin: 0;
            flex: 1;
        }

        .group-summary {
            font-size: 10.5px;
            font-family: var(--font-mono);
            text-transform: uppercase;
            letter-spacing: 0.04em;
            color: var(--ink-500);
            flex-shrink: 0;
        }
        .group-summary.passed { color: var(--status-resolved); }

        .preflight-group-body {
            padding: 4px 14px 12px;
            display: flex;
            flex-direction: column;
            gap: 8px;
            border-top: 1px solid var(--ink-700);
        }

        .preflight-check-item {
            display: flex;
            gap: 10px;
            align-items: flex-start;
            padding: 4px 0;
        }

        .preflight-check-status {
            font-size: 14px;
            line-height: 1.4;
            flex-shrink: 0;
            width: 18px;
            text-align: center;
        }

        .preflight-check-item.passed .preflight-check-status { color: var(--status-resolved); }
        .preflight-check-item.failed .preflight-check-status { color: var(--status-critical); }
        .preflight-check-item.checking .preflight-check-status { color: var(--status-in-progress); }
        .preflight-check-item.warning .preflight-check-status { color: var(--status-high); }

        .preflight-check-content { flex: 1; min-width: 0; }

        .preflight-check-name {
            font-size: 13px;
            font-weight: 600;
            color: var(--ink-200);
        }

        .preflight-check-desc {
            font-size: 12px;
            color: var(--ink-400);
            margin-top: 2px;
        }

        .preflight-install-hint {
            font-size: 10.5px;
            font-family: var(--font-mono);
            color: var(--ink-300);
            background: var(--ink-900);
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            padding: 10px 12px;
            margin-top: 8px;
            white-space: pre-wrap;
            word-break: break-word;
            line-height: 1.6;
        }
        .preflight-install-action {
            margin-top: 8px;
        }
        .preflight-btn-install {
            display: inline-flex;
            align-items: center;
            gap: 6px;
            padding: 6px 16px;
            font-size: 12px;
            font-weight: 600;
            border: none;
            border-radius: var(--radius-sm);
            background: var(--brand-500);
            color: var(--accent-foreground);
            cursor: pointer;
            transition: background 0.15s;
        }
        .preflight-btn-install:hover { background: var(--brand-600); }
        .preflight-btn-install:disabled {
            opacity: 0.6;
            cursor: default;
        }
        .preflight-btn-install .preflight-spinner {
            width: 12px;
            height: 12px;
        }
        .preflight-install-output {
            font-size: 10.5px;
            font-family: var(--font-mono);
            color: var(--ink-200);
            background: var(--ink-900);
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            padding: 10px 12px;
            margin-top: 8px;
            white-space: pre-wrap;
            word-break: break-word;
            line-height: 1.5;
            max-height: 200px;
            overflow-y: auto;
        }

        /* Hint box (step 2 instructions) */
        .preflight-hint-box {
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-800);
            padding: 14px 16px;
        }
        .preflight-hint-title {
            font-size: 13px;
            font-weight: 600;
            color: var(--ink-200);
            margin: 0 0 8px;
        }
        .preflight-hint-steps {
            font-size: 12px;
            color: var(--ink-400);
            margin: 0;
            padding-left: 20px;
            line-height: 1.8;
        }
        .preflight-hint-steps strong {
            color: var(--ink-200);
        }
        .preflight-btn-logs {
            margin-top: 12px;
        }

        /* Fixed footer */
        .preflight-footer {
            display: flex;
            align-items: center;
            justify-content: flex-end;
            gap: 10px;
            padding: 12px 24px;
            border-top: 1px solid var(--ink-700);
            flex-shrink: 0;
        }

        .preflight-poll-status {
            display: flex;
            align-items: center;
            gap: 8px;
            font-size: 11px;
            font-family: var(--font-mono);
            color: var(--ink-500);
            margin-right: auto;
        }

        @keyframes preflight-spin {
            to { transform: rotate(360deg); }
        }
        .preflight-spinner {
            width: 14px;
            height: 14px;
            border: 2px solid var(--ink-700);
            border-top-color: var(--brand-500);
            border-radius: 50%;
            animation: preflight-spin 0.8s linear infinite;
        }

        .preflight-buttons {
            display: flex;
            gap: 8px;
        }

        .preflight-btn-continue {
            padding: 8px 24px;
            font-size: 13px;
            font-weight: 600;
            border: none;
            border-radius: var(--radius-sm);
            background: var(--brand-500);
            color: var(--accent-foreground);
            cursor: pointer;
            transition: background 0.15s;
        }
        .preflight-btn-continue:hover { background: var(--brand-600); }

        .preflight-btn-skip {
            padding: 8px 24px;
            font-size: 13px;
            font-weight: 600;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: transparent;
            color: var(--ink-400);
            cursor: pointer;
            transition: background 0.15s, color 0.15s;
        }
        .preflight-btn-skip:hover {
            background: var(--ink-750);
            color: var(--ink-200);
        }
        .preflight-btn-continue:disabled,
        .preflight-btn-skip:disabled {
            opacity: 0.5;
            cursor: default;
        }

        .preflight-btn-recheck {
            padding: 8px 24px;
            font-size: 13px;
            font-weight: 600;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: transparent;
            color: var(--ink-400);
            cursor: pointer;
            transition: background 0.15s, color 0.15s;
        }
        .preflight-btn-recheck:hover {
            background: var(--ink-750);
            color: var(--ink-200);
        }
        .preflight-btn-recheck:disabled {
            opacity: 0.5;
            cursor: default;
        }

        /* ── Account view ── */
        .account-view {
            flex: 1;
            display: flex;
            flex-direction: column;
            align-items: center;
            justify-content: center;
            background: var(--ink-900);
            min-height: 0;
        }

        .account-card {
            display: flex;
            flex-direction: column;
            align-items: center;
            gap: 4px;
            padding: 28px 36px;
            border: 1px solid var(--ink-700);
            border-radius: var(--radius-sm);
            background: var(--ink-800);
            min-width: 300px;
        }

        .account-avatar {
            display: flex;
            align-items: center;
            justify-content: center;
            width: 48px;
            height: 48px;
            border-radius: 50%;
            background: var(--ink-700);
            color: var(--status-resolved);
            margin-bottom: 8px;
            font-family: var(--font-mono);
            font-size: 14px;
            font-weight: 600;
        }

        .account-heading {
            font-size: 18px;
            font-weight: 600;
            color: var(--ink-100);
            margin: 0;
        }

        .account-status {
            font-size: 12px;
            font-family: var(--font-mono);
            text-transform: uppercase;
            letter-spacing: 0.05em;
            color: var(--status-resolved);
            font-weight: 600;
            margin: 0 0 12px;
        }

        .account-details {
            width: 100%;
            display: flex;
            flex-direction: column;
            gap: 8px;
            padding: 12px 0;
            border-top: 1px solid var(--ink-700);
            border-bottom: 1px solid var(--ink-700);
            margin-bottom: 16px;
        }

        .account-detail-row {
            display: flex;
            justify-content: space-between;
            align-items: baseline;
            gap: 16px;
        }

        .account-detail-label {
            font-size: 11px;
            font-family: var(--font-mono);
            text-transform: uppercase;
            letter-spacing: 0.05em;
            color: var(--ink-500);
            flex-shrink: 0;
        }

        .account-detail-value {
            font-size: 12px;
            font-family: var(--font-mono);
            color: var(--ink-200);
            text-align: right;
            word-break: break-all;
            min-width: 0;
        }

        .account-sign-out-btn {
            width: 100%;
            padding: 8px 24px;
            font-size: 13px;
            font-weight: 600;
            border: 1px solid var(--status-critical);
            border-radius: var(--radius-sm);
            background: transparent;
            color: var(--status-critical);
            cursor: pointer;
            transition: background 0.15s, color 0.15s;
        }

        .account-sign-out-btn:hover {
            background: var(--status-critical);
            color: var(--accent-foreground);
        }

        /* Issue #62: one-click access to the log directory from the account
           view. Neutral styling — opening logs is a diagnostic action, not a
           destructive one (sign-out gets the critical color). */
        .account-open-logs-btn {
            border-color: var(--ink-500, var(--ink-400));
            color: var(--ink-200, var(--ink-100));
            margin-top: 8px;
        }

        .account-open-logs-btn:hover {
            background: var(--ink-600, var(--ink-500));
            color: var(--ink-100);
        }

        /* Issue #62: connector-failure notices, stacked top-right over every
           screen. */
        .notice-stack {
            position: fixed;
            top: 12px;
            right: 12px;
            z-index: 1000;
            display: flex;
            flex-direction: column;
            gap: 8px;
            width: 380px;
            max-width: calc(100vw - 96px);
            pointer-events: none;
        }

        .notice {
            pointer-events: auto;
            background: var(--chrome-card);
            border: 1px solid var(--chrome-card-border);
            border-left: 3px solid var(--status-in-progress);
            border-radius: var(--radius-sm);
            box-shadow: var(--glass-sh);
            padding: 10px 12px;
            color: var(--ink-200);
            font-size: 12px;
            line-height: 1.45;
        }

        .notice-error {
            border-left-color: var(--status-critical);
            background: linear-gradient(var(--err-bg), var(--err-bg)), var(--chrome-card);
        }

        .notice-warning {
            background: linear-gradient(var(--warn-bg), var(--warn-bg)), var(--chrome-card);
        }

        .notice-head {
            display: flex;
            align-items: flex-start;
            justify-content: space-between;
            gap: 8px;
        }

        .notice-title {
            font-weight: 600;
            color: var(--ink-100);
            font-size: 13px;
        }

        .notice-error .notice-title { color: var(--status-critical); }
        .notice-warning .notice-title { color: var(--status-in-progress); }

        .notice-dismiss {
            background: transparent;
            border: none;
            color: var(--ink-400);
            cursor: pointer;
            font-size: 16px;
            line-height: 1;
            padding: 0 2px;
        }

        .notice-dismiss:hover { color: var(--ink-100); }

        .notice-body { margin: 4px 0 0; }

        .notice-detail-label {
            margin-top: 8px;
            color: var(--ink-400);
            font-size: 11px;
        }

        .notice-detail {
            margin: 4px 0 0;
            padding: 6px 8px;
            max-height: 140px;
            overflow: auto;
            background: var(--chrome-input-bg);
            border-radius: var(--radius-xs);
            font-family: var(--font-mono);
            font-size: 11px;
            white-space: pre-wrap;
            word-break: break-all;
            color: var(--ink-300, var(--ink-200));
        }

        .notice-action {
            margin-top: 8px;
            padding: 4px 10px;
            border: 1px solid var(--ink-500, var(--ink-400));
            border-radius: var(--radius-xs);
            background: transparent;
            color: var(--ink-200, var(--ink-100));
            font-size: 12px;
            cursor: pointer;
        }

        .notice-action:hover {
            background: var(--ink-600, var(--ink-500));
            color: var(--ink-100);
        }

        .rail-action.signed-in.active {
            background: var(--ink-700);
            color: var(--ink-100);
        }

        /* ── Locked sidebar items ── */
        .rail-item.locked,
        .rail-action.locked {
            opacity: 0.35;
            pointer-events: none;
            cursor: default;
        }

        .rail-status-dot.locked {
            background: var(--ink-600);
            opacity: 0.3;
        }

    "#
}
