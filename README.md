# StrikeHub

A native desktop shell that unifies Strike48 connector applications into a single window. Discover, launch, and manage tools like KubeStudio, JiraStudio, GitLabStudio, StrikeOffice, and StrikeTeam without alt-tabbing between separate apps.

## Features

**Connector Management**
- Discover and display connectors in an icon rail sidebar
- Switch between connectors with click or `Cmd+N` shortcuts
- Start/stop connectors from the UI
- Status indicators (online/offline/checking) with periodic health checks
- Dynamic metadata fetching from `/connector/info` endpoints

**Dual Transport Modes**
- **IPC** - Child-process connectors communicating over Unix domain sockets (`connector://` custom protocol)
- **TCP** (legacy) - In-process or external HTTP servers on localhost ports with auth proxy

**Authentication**
- OIDC authentication with Matrix/Keycloak
- System-browser OAuth flow (opens default browser for login)
- Automatic token injection into connector HTML
- Token refresh loop with session management

**WebSocket Bridging**
- Single-port WsRelay bridges Dioxus liveview and Matrix GraphQL subscriptions
- Bidirectional frame forwarding over Unix sockets

**Configuration**
- TOML config at the platform config dir (`~/Library/Application Support/strikehub/connectors.toml` on macOS, `~/.config/strikehub/connectors.toml` on Linux, `%APPDATA%\strikehub\connectors.toml` on Windows)
- Builtin connector manifests with forward-compatible defaults
- Dynamic connector definitions loaded from config at runtime
- Allowlist controls which GitHub repos may provide connector binaries
- Custom connector registration by socket path
- Per-connector transport and environment overrides

## Installation

### Prerequisites

- **Rust 1.91.1+** (specified in `.tool-versions`)
- **A supported platform** (see below)
- **Matrix server** (optional, for authentication features)

### Supported Platforms

| OS | x86_64 | aarch64 |
|----|--------|---------|
| macOS | Yes | Yes |
| Linux | Yes | Yes |
| Windows | Yes | No (the x64 build runs under emulation) |

The list lives in `SUPPORTED_PLATFORMS` (`crates/sh-core/src/platform.rs`) and must
match the release matrix in `.github/workflows/release.yml`. On any other OS/CPU pair,
the step-1 Device Posture screen shows a non-blocking Platform warning. On Windows the
native CPU is read from the machine-wide registry, because an emulated x64 process
reports x86_64 on ARM64 hardware.

### Quick Start

#### Linux (AppImage)

```bash
# Build AppImage with all connectors included
./scripts/build-and-run-appimage.sh
```

This creates a portable AppImage that includes:
- StrikeHub desktop application
- KubeStudio connector (`ks-connector`)
- Pick connector (`pentest-agent`)
- Default configuration for Strike48 API

> **Linux support target:** the AppImage runs with **zero extra packages on
> stock Ubuntu 24.04/26.04 — including minimal/server images** (the GTK/WebKit
> runtime + the wayland/gbm/EGL load-time deps are bundled; no GL stack is
> needed — rendering uses the non-compositing software path). Verified on a
> strict zero-GL `ubuntu:24.04` container and an Ubuntu 26.04 VM (plus the
> NixOS host): the app launches to the sign-in UI bare, with no GL packages
> present. (Historical: stock 22.04 previously exited 127 on missing
> `libwayland-client.so.0` / `libgbm.so.1` / `libEGL.so.1`; 22.04 now falls
> below the 2.39 glibc floor.) If you build from source instead, install
> `libegl1 libgbm1 libwayland-client0 ca-certificates libwebkit2gtk-4.1-0`
> (desktop).

> **Running an AppImage from the Nix dev shell:** the dev shell keeps its Nix
> runtime libs off the global `LD_LIBRARY_PATH` (see `flake.nix`), so AppImages
> and host tools (`ssh`, `git`) are no longer force-loaded with glibc-2.42 libs.
> The shell does still set `GIO_EXTRA_MODULES` (via glib-networking's Nix setup
> hook), so prefer `just run-appimage` (defaults to the newest `StrikeHub-*.AppImage`,
> or pass a path), which clears it for that one launch. Equivalent one-off:
> `env -u LD_LIBRARY_PATH -u GIO_EXTRA_MODULES ./<image>.AppImage`.

#### Windows

Download the latest `strikehub-windows-x86_64.msi` from releases and run it (per-machine install). It adds Start Menu and desktop shortcuts plus the system env vars; everything is bundled, so no additional configuration is required.

- **VC++ runtime: NOT required of the user.** The installer carries the exact
  VC++ 2015-2022 runtime DLLs the app and bundled connectors import
  (app-local deployment), so it runs on a clean Windows 10/11 machine.
- **WebView2 runtime: required.** The window renders through the WebView2
  runtime (shipped by recent Windows updates, or present via Microsoft Edge).
  On a machine with neither the WebView2 runtime nor an Edge installation,
  the app logs an actionable error to `%LOCALAPPDATA%\StrikeHub\logs\
  strikehub.log` and the window will not render — install the
  [WebView2 Evergreen Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)
  and relaunch.

### Build from Source

```bash
git clone https://github.com/Strike48/strikehub.git
cd strikehub

# Desktop mode (native window with Wry webview)
cargo run --features desktop

# Server UI mode (web-based liveview, accessible via browser)
cargo run --bin strikehub-server --features server --no-default-features -p sh-ui
```

> **Inside the Nix dev shell** (`nix develop` / direnv), run the desktop app and
> tests via `just run` and `just test` instead of bare `cargo`. The shell keeps
> its WebKit/EGL runtime libs off the global environment (so they don't break
> `ssh`/`git`), and those recipes supply them to the app process only. With
> system-installed dependencies (outside Nix), the `cargo run` commands above
> work directly.

### Release Build

```bash
cargo build --release --features desktop
./target/release/strikehub
```

Connector binaries are downloaded automatically on first launch. See the [Connector Setup](#connector-setup) section for details.

## Connector Setup

### Runtime Download (default)

On first launch, StrikeHub automatically downloads connector binaries from
GitHub Releases and caches them in `~/.strike48/strikehub/bin/`. Subsequent
launches use the cached version and check for updates in the background.

- SHA256 checksums are verified when available (`SHA256SUMS.txt` or `.sha256` sidecar).
- On macOS, downloaded binaries are ad-hoc codesigned to satisfy Gatekeeper.
- If GitHub is unreachable, the last cached version is used as a fallback.

### CI / AppImage Bundling

When you push a tag to trigger a release, CI downloads connectors and bundles
them into the release artifact. The `build-appimage-with-connectors.sh` script
does the same for local AppImage builds.

### Manual Override

StrikeHub resolves connector binaries in this order:
1. Same directory as the `strikehub` binary
2. Sibling Cargo workspace `target/` dirs (development)
3. Cache dir (`~/.strike48/strikehub/bin/`)
4. System `PATH`

Placing a binary in location 1 or 2 takes precedence over the cached download.

## Configuration

### Environment Variables

| Variable | Purpose | Required |
|----------|---------|----------|
| `STRIKE48_API_URL` | Strike48 API / Keycloak server URL | For auth features |
| `MATRIX_TLS_INSECURE` | Skip TLS verification (`true` / `1`) | No |
| `STRIKEHUB_ALLOWED_SOURCES` | Comma-separated allowlist overriding config and compile-time defaults | No |
| `RUST_LOG` | Logging level (`info`, `debug`) | No |

### Connector Config

Connectors are configured in `connectors.toml` inside the platform config directory (auto-created on first run):

| Platform | Path |
|----------|------|
| macOS | `~/Library/Application Support/strikehub/connectors.toml` |
| Linux | `~/.config/strikehub/connectors.toml` |
| Windows | `%APPDATA%\strikehub\connectors.toml` |

```toml
[connectors.kubestudio]
display_name = "KubeStudio"
binary = "ks-connector"
port = 3030
icon = "hero-server-stack"
auto_start = true
transport = "ipc"

[connectors.custom-external]
display_name = "External Service"
icon = "app"
enabled = true
transport = "ipc"
socket_path = "/tmp/my-app.sock"
```

### Dynamic Connectors

Third-party or internal connectors can be added at runtime without recompiling StrikeHub. Define them in the `[[dynamic_connectors]]` array in `connectors.toml`:

```toml
[[dynamic_connectors]]
id = "internal-tool"
name = "Internal Tool"
description = "Custom internal dashboard"
icon = "hero-puzzle-piece"
github_repo = "my-corp/internal-tool"
binary_hint = "internal-tool-agent"
asset_pattern = "internal-tool-agent-{os}-{arch}.{ext}"
```

Dynamic connectors are fetched from GitHub Releases using the same download/cache/checksum pipeline as builtins, with two additional restrictions:

- The `github_repo` must be permitted by the **allowlist** (see below).
- A SHA256 checksum file (`SHA256SUMS.txt` or `{asset}.sha256`) **must** be present in the release. Dynamic connectors without checksums are refused.

If a dynamic connector's `id` collides with a builtin, the builtin always wins and the dynamic entry is skipped. Dynamic connectors without a `github_repo` (local socket-only) skip the allowlist check.

### Allowlist

The allowlist controls which GitHub `owner/repo` sources are permitted for connector binary downloads. It supports org-level wildcards and exact matches:

```toml
[allowlist]
sources = [
    "Strike48-public/*",
    "my-corp/internal-tool",
]
```

**Precedence (replace semantics):**

1. **Compile-time defaults** from `build-defaults.toml` (baked into the binary via `build.rs`)
2. **Config file** `[allowlist] sources` in `connectors.toml` — replaces compile-time defaults
3. **Environment variable** `STRIKEHUB_ALLOWED_SOURCES` (comma-separated) — replaces all

Builtin connectors (compiled into StrikeHub) always bypass the allowlist.

### Log Files

StrikeHub's logs live in the directory returned by `sh_core::log_dir()` — `%LOCALAPPDATA%\StrikeHub\logs` on Windows, `~/Library/Application Support/StrikeHub/logs` on macOS, and `~/.local/share/StrikeHub/logs` on Linux — and contain the daily-rotated `strikehub.log` plus, on Windows, one `connector-<id>.log` per managed connector.

## Architecture

```
strikehub/
├── crates/
│   ├── sh-core/        # Core library: config, IPC, auth, proxy, WebSocket relay,
│   │                   # connector binary fetch, dynamic registry, allowlist
│   └── sh-ui/          # UI components, desktop app (Wry), and server app (Axum liveview)
```

### Tech Stack

| Component | Technology |
|-----------|------------|
| Language | Rust 2024 edition |
| UI Framework | Dioxus 0.6 (desktop) |
| WebView | Wry |
| HTTP Server | Axum 0.7 |
| Async Runtime | Tokio |
| IPC | Unix domain sockets + Hyper |
| WebSocket | Tokio-tungstenite |
| Auth | OIDC / OAuth (Keycloak) |

### IPC Request Flow

1. Iframe loads `connector://kubestudio/liveview`
2. Wry custom protocol handler intercepts the request
3. HTTP request forwarded to the connector's Unix socket
4. HTML response rewritten (auth token, API URL, WebSocket URL injected)
5. Response returned to the webview
6. WebSocket traffic routed through the WsRelay bridge

### Preflight Checks

Before a connector starts, `sh-core` runs device prerequisite checks (kubectl,
(WSL 2 or Docker) on Windows, etc.). Each `PreflightCheck` may carry an `install_command` the UI can run
to fix a failed check; `PreflightCheck::is_start_action()` is true when that command
starts an already-installed dependency whose daemon is stopped, so the wizard offers
a "Start" button instead of "Install". Checks may also report a non-blocking
`Warning` (currently only the Platform check; see [Supported Platforms](#supported-platforms)).
See `crates/sh-core/src/preflight.rs`.

### Observability

Sentry is initialized at startup with a compile-time DSN (`sentry_init::init_sentry`, a no-op when no DSN is set) and tracks one Release Health session per app run. On the graceful shutdown paths (window close, server drain), both binaries call `sentry_init::shutdown_sentry` before dropping the init guard: it ends the current session and synchronously flushes the transport queue (5 s timeout), so a clean run always reports its final session — a killed process never does.

Telemetry keeps identity pseudonymous: after sign-in, `sentry_init::set_user_context` is called with only the opaque account id (the OIDC `sub` claim, read via `AuthManager::user_subject` in `sh_core::auth`) — its signature deliberately accepts no email or display name — and as defense in depth the `before_send` hook strips `user.email`/`user.username` from every event before it is sent.

## Customization

### Default Connector

After sign-in and preflight checks, StrikeHub auto-selects a default connector instead of showing the tile selection view. To change the default for a release, edit `DEFAULT_CONNECTOR_ID` in `crates/sh-core/src/registry.rs`:

```rust
pub const DEFAULT_CONNECTOR_ID: &str = "pick";  // Change to "kubestudio" etc.
```

## Development

```bash
# Run with debug logging
RUST_LOG=debug cargo run --features desktop

# Run with Matrix auth
STRIKE48_API_URL=https://studio.strike48.test cargo run --features desktop

# Run tests (matches CI)
cargo test --workspace --no-default-features --features desktop
```

Inside the Nix dev shell, use `just run` and `just test` (see the note under
[Build from Source](#build-from-source)); pass extra env inline, e.g.
`STRIKE48_API_URL=https://studio.strike48.test just run`.

See `PRD.md` and `PRD-IPC.md` for detailed requirements and IPC architecture.

### Git hooks and the PII name list

Customer and tenant names must never reach this public repo. The git hooks in
`.githooks/` (install with `just setup` or `scripts/install-hooks.sh`) scan
staged changes and commit messages with `scripts/check-pii.sh`. The banned-name list is secret, so it is not in
the repo; fetch it once per machine:

```bash
just pii-pull   # or: scripts/get-pii-names.sh
```

This decrypts `secrets/pii/names.sops.yaml` from the internal
`Strike48/dev-secrets` repo with `gh`, `sops` and `jq` (all on your PATH, and
`gh` logged in with access to that repo). Your key must be a recipient of the
file. An age identity you have configured (`SOPS_AGE_KEY_FILE`,
`SOPS_AGE_KEY`, `SOPS_AGE_KEY_CMD`, `SOPS_AGE_SSH_PRIVATE_KEY_FILE`) is used
as is. Otherwise the script uses `~/.ssh/id_ed25519`: most recipients are
`ssh-to-age` conversions of that key, so install
[`ssh-to-age`](https://github.com/Mic92/ssh-to-age) and the script derives the
matching age identity from it. It writes the list to
`${XDG_CONFIG_HOME:-~/.config}/strike48/pii-names` (mode 600) and never prints
the names. Every Strike48 repo with these hooks reads that one
file, so one pull covers them all; re-run it when the list changes.

`check-pii.sh` takes the first list it finds: `$PII_NAMES`, then the file named
by `$PII_NAMES_FILE`, then `.pii-names.local` at the repo root (an optional,
gitignored per-repo override; delete an old copy to use the shared list), then
the shared file. CI passes the list in the `PII_NAMES` secret; an org admin
updates that secret with `just pii-sync` after a pull.

With no list, the hooks block every commit with "no PII name list available;
run `just pii-pull`". Do not bypass them with `--no-verify`: fetch the list,
or ask for dev-secrets access if `just pii-pull` fails.

## License

This project is licensed under the **Mozilla Public License 2.0** (MPL-2.0). See [LICENSE](LICENSE) for the full text.

- You are free to use, modify, and distribute this software
- Modifications to MPL-licensed files must be shared under MPL-2.0
- MPL-2.0 is compatible with integration into larger works under other licenses

For the full Strike48 platform Terms of Service, see [strike48.com/terms-of-service](https://www.strike48.com/terms-of-service).

---

**Built with Rust and Dioxus**
