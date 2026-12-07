#!/usr/bin/env bash
# Regression tests for scripts/set-pii-names.sh (`just pii-sync`).
#
# Stub gh on PATH records what would be uploaded; HOME / XDG_CONFIG_HOME point
# at a temp tree. Covers: the default list is the shared one `just pii-pull`
# writes, a missing list points at `just pii-pull`, and no name is printed.
# All names here are fake. Exit 0 if all pass, 1 otherwise.
# shellcheck disable=SC2015

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly SRC="${SCRIPT_DIR}/set-pii-names.sh"

pass=0
fail=0
ok() { echo "  ok   $1"; pass=$((pass + 1)); }
no() { echo "  FAIL $1" >&2; fail=$((fail + 1)); }

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin" "$T/xdg/strike48"

# gh: records its argv and the secret value it was given on stdin.
cat >"$T/bin/gh" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" >"$T/gh.argv"
cat >"$T/gh.stdin"
EOF
chmod +x "$T/bin/gh"

run() {
    rc=0
    env PATH="$T/bin:$PATH" HOME="$T/home" XDG_CONFIG_HOME="$T/xdg" bash "$SRC" "$@" >"$T/out" 2>&1 || rc=$?
}

printf '# comment\nZyx Planted One\n\nQvw Planted Two\n' >"$T/xdg/strike48/pii-names"
run --repo
[[ $rc == 0 && "$(cat "$T/gh.stdin")" == $'Zyx Planted One\nQvw Planted Two' ]] \
    && grep -q '^secret set PII_NAMES --repo ' "$T/gh.argv" \
    && ok "uploads the shared list by default, comments and blanks stripped" \
    || no "uploads the shared list by default, comments and blanks stripped (rc=$rc)"
grep -qE 'Zyx|Qvw' "$T/out" && no "a name was printed" || ok "no name is printed"

rm "$T/xdg/strike48/pii-names" "$T/gh.argv"
run --repo
[[ $rc == 2 && ! -e "$T/gh.argv" ]] && grep -q "just pii-pull" "$T/out" \
    && ok "no shared list: exit 2, nothing uploaded, says to run just pii-pull" \
    || no "no shared list: exit 2, nothing uploaded, says to run just pii-pull (rc=$rc)"

echo "$pass passed, $fail failed"
[[ $fail == 0 ]]
