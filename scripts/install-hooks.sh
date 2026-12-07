#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(git rev-parse --show-toplevel)"
HOOKS_DIR="$REPO_ROOT/.githooks"

echo "Installing git hooks from $HOOKS_DIR..."
git config core.hooksPath "$HOOKS_DIR"
chmod +x "$HOOKS_DIR"/* "$REPO_ROOT/scripts/check-pii.sh"
echo "Git hooks installed successfully."

# Report where the PII hooks will get their name list. Do NOT seed a
# placeholder .pii-names.local: it would override the shared list that
# `just pii-pull` writes (scripts/check-pii.sh reads $PII_NAMES, $PII_NAMES_FILE,
# .pii-names.local, then the shared list). Without any list the hooks block.
SHARED_PII_LIST="${XDG_CONFIG_HOME:-${HOME:-}/.config}/strike48/pii-names"
if [[ -f "$REPO_ROOT/.pii-names.local" ]]; then
    echo "NOTE: .pii-names.local overrides the shared PII list; delete it to use $SHARED_PII_LIST."
elif [[ ! -f "$SHARED_PII_LIST" ]]; then
    echo "No PII name list yet: run 'just pii-pull' (needs access to Strike48/dev-secrets)."
    echo "Until then the PII hooks block every commit."
fi

# Check for required tools
if ! command -v gitleaks &> /dev/null; then
    echo "WARNING: gitleaks is not installed. Install it with: brew install gitleaks"
fi

if ! command -v cargo &> /dev/null; then
    echo "WARNING: cargo is not installed. Install Rust from https://rustup.rs"
fi
