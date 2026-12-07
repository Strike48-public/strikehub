#!/usr/bin/env bash
# test-check-pii.sh - Regression tests for scripts/check-pii.sh.
#
# Runs the scanner through its exit-code contract, list-parsing, word-boundary
# matching, redaction, and - most importantly - the metacharacter regression:
# a banned name containing an unbalanced '(' or '[' must still be caught, and
# must never silently pass (that was the original defect this suite guards).
#
# No external dependencies (no bats). Exit 0 if all pass, 1 otherwise.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly SCANNER="${SCRIPT_DIR}/check-pii.sh"

pass=0
fail=0

# An empty regular file used as PII_NAMES_FILE forces the "no list" path
# regardless of whether a developer has a real .pii-names.local present
# (PII_NAMES_FILE is consulted before .pii-names.local).
EMPTY_LIST="$(mktemp)"

# Never read the developer's real shared list (see the source order in
# check-pii.sh); the cases below build their own sources under $PII_T.
PII_T="$(mktemp -d)"
export XDG_CONFIG_HOME="$PII_T/xdg-empty"
trap 'rm -f "$EMPTY_LIST"; rm -rf "$PII_T"' EXIT

# expect_exit <want> <desc> <names> <input> [PII_REDACT]
# Runs the scanner on <input> via stdin with PII_NAMES=<names>; asserts exit code.
expect_exit() {
    local want="$1" desc="$2" names="$3" input="$4" redact="${5:-}"
    local rc=0
    printf '%s\n' "$input" | env -u PII_NAMES_FILE PII_NAMES="$names" PII_REDACT="$redact" \
        "$SCANNER" >/dev/null 2>&1 || rc=$?
    if [[ "$rc" == "$want" ]]; then
        pass=$((pass + 1))
    else
        fail=$((fail + 1))
        printf 'FAIL: %s (want exit %s, got %s)\n' "$desc" "$want" "$rc" >&2
    fi
}

# --- exit-code contract ---
# No list configured -> fail loud (exit 2), even if a .pii-names.local exists.
no_list_rc=0
printf 'anything\n' | env -u PII_NAMES PII_NAMES_FILE="$EMPTY_LIST" "$SCANNER" >/dev/null 2>&1 || no_list_rc=$?
if [[ "$no_list_rc" == 2 ]]; then pass=$((pass + 1)); else
    fail=$((fail + 1)); printf 'FAIL: no list -> exit 2 (got %s)\n' "$no_list_rc" >&2
fi

expect_exit 1 "detect a name"                 "AcmeCorp"      "uses AcmeCorp here"
expect_exit 0 "clean input"                   "AcmeCorp"      "nothing to see"
expect_exit 1 "case-insensitive"              "AcmeCorp"      "acmecorp lower"
expect_exit 1 "comma-separated list"          "Foo,Bar,Baz"   "has Bar in it"
expect_exit 0 "word-boundary (no substring)"  "Acme"          "Acmestical is fine"
expect_exit 1 "multi-word name"               "Acme Corp"     "the Acme Corp tenant"

# --- metacharacter regression (the core guard) ---
# Each banned name below contains a regex metacharacter. With the old raw-regex
# scanner these silently passed (exit 0); fixed-string matching must catch them.
expect_exit 1 "unbalanced '(' in name"        'Acme(Corp'     "leak Acme(Corp data"
expect_exit 1 "unbalanced '[' in name"        'Acme[Inc'      "leak Acme[Inc data"
expect_exit 1 "unbalanced ')' in name"        'Foo)Bar'       "leak Foo)Bar data"
expect_exit 1 "one bad name must not disable others" $'RealCustomer\nFoo)Bar' "leak RealCustomer secret"
# A literal '.' must match a literal dot, not an arbitrary character.
expect_exit 1 "literal dot matches dot"       'acme.io'       "tenant acme.io here"
expect_exit 0 "literal dot is not wildcard"   'acme.io'       "unrelated acmeXio text"

# --- redaction: the matched customer name must never appear in output ---
redact_out="$(printf 'title uses AcmeCorp\n' \
    | env -u PII_NAMES_FILE PII_NAMES="AcmeCorp" PII_REDACT=1 "$SCANNER" 2>&1 || true)"
if grep -q "AcmeCorp" <<< "$redact_out"; then
    fail=$((fail + 1)); printf 'FAIL: redaction leaked the name into output\n' >&2
else
    pass=$((pass + 1))
fi

# --- Name-list sources and hook messages ---
# A copy of the scanner and both hooks runs in a throwaway git repo under
# $PII_T, so this checkout's .pii-names.local and your real shared list are
# never read. All names are fake.
pt_ok() { pass=$((${pass:-0} + 1)); printf 'ok   - %s\n' "$1"; }
pt_no() { fail=$((${fail:-0} + 1)); printf 'FAIL - %s\n' "$1" >&2; }
PT_REPO="$PII_T/repo"
PT_XDG="$PII_T/xdg"
PT_SHARED="$PT_XDG/strike48/pii-names"
mkdir -p "$PT_REPO/scripts" "$PT_REPO/.githooks" "$PT_XDG/strike48" "$PII_T/homedir/.config/strike48"
cp "$SCANNER" "$PT_REPO/scripts/check-pii.sh"
cp "$SCRIPT_DIR/../.githooks/pre-commit" "$SCRIPT_DIR/../.githooks/commit-msg" "$PT_REPO/.githooks/"
chmod +x "$PT_REPO/scripts/check-pii.sh" "$PT_REPO/.githooks/"*
git -C "$PT_REPO" init -q

# pt_scan <input> [--no-xdg] [ENV=VAL...]: scanner exit status, stderr in
# $PII_T/err. PII_NAMES and PII_NAMES_FILE are unset unless passed;
# XDG_CONFIG_HOME is $PT_XDG, or unset with --no-xdg.
pt_scan() {
    local input="$1" rc=0 xdg=(XDG_CONFIG_HOME="$PT_XDG")
    shift
    if [[ "${1:-}" == "--no-xdg" ]]; then xdg=(); shift; fi
    printf '%s\n' "$input" | env -u PII_NAMES -u PII_NAMES_FILE -u XDG_CONFIG_HOME "${xdg[@]}" "$@" \
        "$PT_REPO/scripts/check-pii.sh" >/dev/null 2>"$PII_T/err" || rc=$?
    echo "$rc"
}
# pt_only <winner> [ENV=VAL...]: true when, of the four planted names, only
# <winner> is banned under that configuration.
pt_only() {
    local winner="$1" n want
    shift
    for n in Zyxenv Zyxfile Zyxlocal Zyxshared; do
        want=0
        [[ "$n" == "$winner" ]] && want=1
        [[ "$(pt_scan "mentions $n" "$@")" == "$want" ]] || return 1
    done
}

printf 'Zyxshared\n' >"$PT_SHARED"
if [[ "$(pt_scan 'mentions Zyxshared')" == 1 && "$(pt_scan 'clean text')" == 0 ]]; then
    pt_ok "shared list \$XDG_CONFIG_HOME/strike48/pii-names is read when nothing else is set"
else
    pt_no "shared list \$XDG_CONFIG_HOME/strike48/pii-names is read when nothing else is set"
fi

printf 'Zyxhome\n' >"$PII_T/homedir/.config/strike48/pii-names"
if [[ "$(pt_scan 'mentions Zyxhome' --no-xdg HOME="$PII_T/homedir")" == 1 ]]; then
    pt_ok "without XDG_CONFIG_HOME the shared list is ~/.config/strike48/pii-names"
else
    pt_no "without XDG_CONFIG_HOME the shared list is ~/.config/strike48/pii-names"
fi

# Walk down the chain, removing the winning source each step.
printf 'Zyxfile\n' >"$PII_T/file-list"
printf 'Zyxlocal\n' >"$PT_REPO/.pii-names.local"
if pt_only Zyxenv PII_NAMES=Zyxenv PII_NAMES_FILE="$PII_T/file-list" \
    && pt_only Zyxfile PII_NAMES_FILE="$PII_T/file-list" \
    && pt_only Zyxlocal && grep -q 'overrides the shared list' "$PII_T/err" \
    && rm "$PT_REPO/.pii-names.local" && pt_only Zyxshared; then
    pt_ok "precedence: PII_NAMES > PII_NAMES_FILE > .pii-names.local (with a note) > shared list"
else
    pt_no "precedence: PII_NAMES > PII_NAMES_FILE > .pii-names.local (with a note) > shared list"
fi
rm -f "$PT_REPO/.pii-names.local" "$PT_SHARED"

# pt_hook <pre-commit|commit-msg> [ENV=VAL...]: runs the hook in the throwaway
# repo against a staged file / message containing "Zyxhook"; output in
# $PII_T/hook.out, exit status echoed.
printf 'adds Zyxhook\n' >"$PT_REPO/note.txt"
git -C "$PT_REPO" add note.txt
printf 'msg: adds Zyxhook\n' >"$PII_T/msg"
pt_hook() {
    local hook="$1" rc=0 args=()
    shift
    [[ "$hook" == commit-msg ]] && args=("$PII_T/msg")
    (cd "$PT_REPO" && env -u PII_NAMES -u PII_NAMES_FILE XDG_CONFIG_HOME="$PII_T/no-such-dir" "$@" \
        ".githooks/$hook" "${args[@]}") >"$PII_T/hook.out" 2>&1 || rc=$?
    echo "$rc"
}
# The backticks below are literal text in the hook message, not expansions.
# shellcheck disable=SC2016
for hook in pre-commit commit-msg; do
    if [[ "$(pt_hook "$hook")" == 1 ]] \
        && grep -qF 'no PII name list available; run `just pii-pull` (needs dev-secrets access)' "$PII_T/hook.out" \
        && ! grep -qi 'names (PII) found' "$PII_T/hook.out" \
        && [[ "$(pt_hook "$hook" PII_NAMES=Zyxhook)" == 1 ]] \
        && grep -q 'customer names (PII) found' "$PII_T/hook.out" \
        && ! grep -q 'no PII name list available' "$PII_T/hook.out"; then
        pt_ok "$hook: no list blocks with 'run just pii-pull', not 'found'; a hit still says 'found'"
    else
        pt_no "$hook: no list blocks with 'run just pii-pull', not 'found'; a hit still says 'found'"
    fi
done

printf '\n%s passed, %s failed\n' "$pass" "$fail"
[[ "$fail" -eq 0 ]]
