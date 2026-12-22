#!/usr/bin/env bash
# test-pii-diff-input.sh - Regression tests for scripts/pii-diff-input.sh.
#
# Builds a throwaway git repo per case, stages or commits a change, pipes
# pii-diff-input.sh into check-pii.sh with a planted (fictional) name list,
# and checks the scan's exit code. Covers names in added, renamed and
# directory paths, '+'-prefixed added lines, '_' and camelCase path forms,
# non-ASCII paths, user config and .gitattributes that would hide added lines,
# and git failures, which must fail the scan rather than pass it empty.
# Every case runs with PII_REDACT=1 and checks that no name is printed.
#
# No external dependencies. Exit 0 if all pass, 1 otherwise.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly INPUT="${SCRIPT_DIR}/pii-diff-input.sh"
readonly SCANNER="${SCRIPT_DIR}/check-pii.sh"
readonly NAMES=$'Zyxcorp\nQvw Planted\nZyxc\xc3\xb6rp\nQvwHub'

pass=0
fail=0

T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
n=0

# new_repo: a repo with one commit holding clean files and one pre-existing
# hit (bad_old.txt), so deleting it must pass. Sets $repo and $base.
new_repo() {
    n=$((n + 1))
    repo="$T/r$n"
    mkdir -p "$repo"
    git -C "$repo" init -q
    git -C "$repo" config user.email test@example.invalid
    git -C "$repo" config user.name test
    git -C "$repo" config commit.gpgsign false
    printf 'hello\n' >"$repo/keep.txt"
    printf 'clean\n' >"$repo/old_clean.md"
    printf 'legacy Zyxcorp line\n' >"$repo/bad_old.txt"
    git -C "$repo" add -A
    git -C "$repo" commit -qm base
    base="$(git -C "$repo" rev-parse HEAD)"
}

# scan <mode> [range]: runs the input script in $repo (staged changes for
# --cached, else a commit range) piped into the scanner; sets $rc and $out.
scan() {
    local arg="$1"
    rc=0
    out="$(cd "$repo" && bash "$INPUT" "$arg" \
        | env -u PII_NAMES_FILE PII_NAMES="$NAMES" PII_REDACT=1 "$SCANNER" 2>&1)" || rc=$?
}

# expect <want-rc> <desc>: checks $rc, and that no name reached the output.
expect() {
    local want="$1" desc="$2"
    if [[ "$rc" != "$want" ]]; then
        fail=$((fail + 1))
        printf 'FAIL: %s (want exit %s, got %s)\n' "$desc" "$want" "$rc" >&2
    elif grep -qiE 'zyxc|qvw' <<<"$out"; then
        fail=$((fail + 1))
        printf 'FAIL: %s printed a name\n' "$desc" >&2
    else
        pass=$((pass + 1))
    fi
}

# case_both <want-rc> <desc> <setup-fn>: runs the setup in a fresh repo, then
# scans it both staged (--cached, as the hook does) and committed (BASE..HEAD,
# as CI does).
case_both() {
    local want="$1" desc="$2" setup="$3"
    new_repo
    (cd "$repo" && "$setup")
    git -C "$repo" add -A
    scan --cached
    expect "$want" "$desc (staged)"
    git -C "$repo" commit -qm change
    scan "$base..HEAD"
    expect "$want" "$desc (range)"
}

s_clean() { printf 'nothing here\n' >docs.md; }
s_clean_path() { mkdir -p docs && printf 'x\n' >docs/user_guide_SnakeCase.md; }
s_delete() { git rm -q bad_old.txt; }
s_content() { printf 'hello\nworking with zyxcorp\n' >keep.txt; }
s_plus_line() { printf 'hello\n+Zyxcorp rollout\n' >keep.txt; }
s_new_path() { mkdir -p docs && printf 'clean\n' >docs/zyxcorp-report.md; }
s_dir_path() { mkdir -p Zyxcorp && printf 'clean\n' >Zyxcorp/notes.md; }
s_rename() { git mv old_clean.md zyxcorp.md; }
s_underscore() { printf 'c\n' >zyxcorp_report.md; }
s_camel() { printf 'c\n' >ZyxcorpReport.md; }
s_acronym() { printf 'c\n' >ACMEZyxcorp.md; }
s_multiword() { printf 'c\n' >qvw_planted_notes.md; }
s_camel_name() { printf 'c\n' >QvwHub_notes.md; }
s_attr_diff() { printf '*.md -diff\n' >.gitattributes && printf 'zyxcorp here\n' >notes.md; }
s_attr_binary() { printf '*.txt binary\n' >.gitattributes && printf 'hello\nzyxcorp\n' >keep.txt; }
s_color() { git config color.diff always && printf 'hello\nzyxcorp\n' >keep.txt; }
s_copy() { git config diff.renames copies && cp old_clean.md zyxcorp.md && printf 'more\n' >>old_clean.md; }
s_ext_diff() { git config diff.external false && printf 'hello\nzyxcorp\n' >keep.txt; }
s_non_ascii() { printf 'c\n' >$'zyxc\xc3\xb6rp.md'; }

case_both 0 "clean change" s_clean
case_both 0 "clean snake_case/camelCase path" s_clean_path
case_both 0 "deleting a file that names a customer" s_delete
case_both 1 "added line names a customer" s_content
case_both 1 "added line starting with '+'" s_plus_line
case_both 1 "new file path names a customer" s_new_path
case_both 1 "directory names a customer" s_dir_path
case_both 1 "rename to a customer-named path" s_rename
case_both 1 "copy to a customer-named path (diff.renames=copies)" s_copy
case_both 1 "name joined by '_' in a path" s_underscore
case_both 1 "name as a camelCase part of a path" s_camel
case_both 1 "name after an acronym in a path" s_acronym
case_both 1 "multi-word name joined by '_'" s_multiword
case_both 1 "camelCase name joined by '_'" s_camel_name
case_both 1 "non-ASCII name in a path" s_non_ascii
case_both 1 ".gitattributes -diff cannot hide added lines" s_attr_diff
case_both 1 ".gitattributes binary cannot hide added lines" s_attr_binary
case_both 1 "color.diff=always cannot hide added lines" s_color
case_both 1 "a failing diff.external cannot hide added lines" s_ext_diff

# Nothing staged: no output at all, so the hook does not need a name list.
new_repo
bytes="$(cd "$repo" && bash "$INPUT" --cached | wc -c | tr -d ' ')"
if [[ "$bytes" == 0 ]]; then pass=$((pass + 1)); else
    fail=$((fail + 1)); printf 'FAIL: nothing staged prints nothing (%s bytes)\n' "$bytes" >&2
fi

# --cached scans what is staged, not the working tree: an unstaged hit
# must not block a clean commit.
new_repo
printf 'clean\n' >"$repo/docs.md"
git -C "$repo" add docs.md
printf 'hello\nzyxcorp\n' >"$repo/keep.txt"
scan --cached
expect 0 "unstaged change is not scanned"

# A git failure must fail the script, never print an empty scan.
new_repo
printf 'hello\nzyxcorp\n' >"$repo/keep.txt"
git -C "$repo" commit -qam change
rc=0
(cd "$repo" && bash "$INPUT" "0123456789abcdef0123456789abcdef01234567..HEAD") >/dev/null 2>&1 || rc=$?
if [[ "$rc" != 0 ]]; then pass=$((pass + 1)); else
    fail=$((fail + 1)); printf 'FAIL: unknown base commit exits non-zero\n' >&2
fi

printf '\n%s passed, %s failed\n' "$pass" "$fail"
[[ "$fail" -eq 0 ]]
