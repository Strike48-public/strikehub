#!/usr/bin/env bash
# check-pii.sh - Scan text for customer names that must never appear in public artifacts.
#
# Usage:
#   scripts/check-pii.sh [file ...]           # Scan one or more files
#   echo "text" | scripts/check-pii.sh        # Scan stdin
#   scripts/check-pii.sh --text "some text"   # Scan inline text
#
# Exit codes:
#   0 - No PII found
#   1 - PII found (one or more customer names detected)
#   2 - Usage or configuration error (no name list available)
#
# The banned-name list is loaded at runtime from OUTSIDE this repository so the
# customer names themselves never live in a public artifact. Sources, in order:
#
#   1. $PII_NAMES       - newline- or comma-separated names (used by CI, fed
#                         from a repository secret/variable).
#   2. $PII_NAMES_FILE  - path to a file with one name per line.
#   3. .pii-names.local - a gitignored file at the repo root (local dev default).
#
# Lines beginning with '#' and blank lines in the file/variable are ignored.
# If no source yields at least one name, the scanner FAILS LOUD (exit 2) rather
# than silently passing - a scanner with an empty list protects nothing.
#
# Set PII_REDACT=1 (CI does this) to print only the location of a hit and never
# the matched text, so customer names never reach a public CI log. Unset (local
# dev) the offending line is shown so the developer can find and fix it.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
readonly REPO_ROOT
readonly LOCAL_NAMES_FILE="${REPO_ROOT}/.pii-names.local"
readonly REDACT="${PII_REDACT:-0}"

# Populate PII_NAMES from the first available source. Returns non-zero if none
# of the sources provided any names.
load_names() {
    local raw=""

    if [[ -n "${PII_NAMES:-}" ]]; then
        raw="$PII_NAMES"
    elif [[ -n "${PII_NAMES_FILE:-}" && -f "${PII_NAMES_FILE}" ]]; then
        raw="$(cat "${PII_NAMES_FILE}")"
    elif [[ -f "${LOCAL_NAMES_FILE}" ]]; then
        raw="$(cat "${LOCAL_NAMES_FILE}")"
    else
        return 1
    fi

    # Split on newlines and commas; trim whitespace; drop blanks and comments.
    NAMES=()
    local line name
    while IFS= read -r line; do
        line="${line//,/$'\n'}"
        while IFS= read -r name; do
            name="${name#"${name%%[![:space:]]*}"}"  # ltrim
            name="${name%"${name##*[![:space:]]}"}"  # rtrim
            [[ -z "$name" || "$name" == \#* ]] && continue
            NAMES+=("$name")
        done <<< "$line"
    done <<< "$raw"

    [[ ${#NAMES[@]} -gt 0 ]]
}

# Filters used to rewrite both the scanned text and the name list, one output
# line per input line. They run in the C locale so bytes that are not valid in
# the current locale cannot make tr or sed fail; neither '_' nor an ASCII letter
# occurs inside a multi-byte UTF-8 character.
underscores_to_spaces() {
    LC_ALL=C tr '_' ' '
}

# 'NameReport' -> 'Name Report', 'HTTPName' -> 'HTTP Name'.
split_camel_case() {
    LC_ALL=C sed -E 's/([a-z])([A-Z])/\1 \2/g; s/([A-Z])([A-Z][a-z])/\1 \2/g'
}

# Blank every line that is valid UTF-8, keeping the line numbering, so that what
# is left is the lines a UTF-8 grep may skip. One alternative per row of the
# well-formed UTF-8 table (Unicode, table 3-7); ASCII is written as "not a high
# byte" because a NUL cannot appear in an argument.
only_invalid_utf8_lines() {
    local tail=$'[\x80-\xbf]'
    local char=$'[^\x80-\xff]'
    char+=$'|[\xc2-\xdf]'"${tail}"
    char+=$'|\xe0[\xa0-\xbf]'"${tail}"
    char+=$'|[\xe1-\xec\xee\xef]'"${tail}${tail}"
    char+=$'|\xed[\x80-\x9f]'"${tail}"
    char+=$'|\xf0[\x90-\xbf]'"${tail}${tail}"
    char+=$'|[\xf1-\xf3]'"${tail}${tail}${tail}"
    char+=$'|\xf4[\x80-\x8f]'"${tail}${tail}"
    LC_ALL=C sed -E "s/^(${char})*\$//"
}

# Match the banned names against the stream on this function's stdin.
#
# Matching is FIXED-STRING (grep -F), not regex: a customer name may contain
# regex metacharacters (an unbalanced '(' or '[', a '+', a '.'), and folding it
# raw into an alternation would corrupt the pattern - grep would error and, if
# that error were mistaken for "no match", the scanner would silently pass every
# name. Fixed strings are immune to that, and grep errors (exit >= 2) FAIL LOUD.
#
# Whole-word (grep -w) alone misses a name joined to other text: '_' is a word
# character, so 'tenant_acmefake' has no boundary around the name, and neither
# does 'AcmefakeReport'. Identifiers are where a name most often lands, so the
# input is not matched as written. Two rewritten copies are matched instead:
#   spaced  - '_' as a space. Catches 'tenant_acmefake', and 'x_acmeFake_y'
#             against the name 'acmefake' (splitting it would hide the name).
#   split   - spaced, with camelCase also split ('NameReport' -> 'Name Report').
# The name list gets the same two rewrites (see main), so a name that itself
# contains '_' or camelCase is found both alone and joined to other text
# ('acme_fake', 'x_acme_fake_y', 'MyAcmeFakeReport'). A whole-word match in the
# input as written is always a match in the spaced copy too, so nothing the
# plain scan caught is lost. The copies keep the line numbering of the input,
# and a hit in either is reported against the original line.
#
# BSD grep (macOS) in a UTF-8 locale never matches a line that holds an invalid
# byte, so such lines are matched a second time in the C locale. Only those: the
# C locale takes every accented letter for a word boundary, so on a valid line
# it would find the name 'caf' in the word 'café'.
# Known gap there: a non-ASCII name in a different case is not matched, because
# the C locale folds ASCII case only. CI's GNU grep does match it.
#
# Reads the named file, or this function's stdin when no file is given.
# Returns 1 if a name was found, 0 if clean; exits 2 if grep or a rewrite fails.
match_stream() {
    local label="$1" src="${2:-}"
    local spaced="${WORK_DIR}/spaced" split="${WORK_DIR}/split"
    local spaced_raw="${WORK_DIR}/spaced-raw" split_raw="${WORK_DIR}/split-raw"
    # The caller runs this function under '||', which turns 'set -e' off in
    # here, so each step is checked by hand: a copy that failed to write would
    # otherwise be scanned empty and read as clean.
    if [[ -z "$src" ]]; then
        src="${WORK_DIR}/input"
        cat > "$src" || prepare_failed "$label"
    fi
    underscores_to_spaces < "$src" > "$spaced" || prepare_failed "$label"
    split_camel_case < "$spaced" > "$split" || prepare_failed "$label"
    only_invalid_utf8_lines < "$spaced" > "$spaced_raw" || prepare_failed "$label"
    only_invalid_utf8_lines < "$split" > "$split_raw" || prepare_failed "$label"

    local variant out rc nums hits="" locale="${LC_ALL:-${LC_CTYPE:-${LANG:-C}}}"
    for variant in "$spaced" "$split" "$spaced_raw" "$split_raw"; do
        rc=0
        if [[ "$variant" == *-raw ]]; then locale=C; fi
        # -F fixed strings, -i case-insensitive, -w whole-word, -n line numbers,
        # -a so a NUL byte cannot replace the numbered lines with a one-line
        # "Binary file matches" notice.
        out="$(LC_ALL="$locale" grep -Fiwna -f "$NAMES_FILE" -- "$variant" 2>/dev/null)" || rc=$?
        case "$rc" in
            0)
                # In the C locale: BSD cut stops at a byte it cannot decode.
                nums="$(LC_ALL=C cut -d: -f1 <<< "$out")" || prepare_failed "$label"
                hits+="${nums}"$'\n'
                ;;
            1) : ;; # no match in this copy
            *)
                echo "ERROR: PII scanner grep failed (exit $rc) while scanning ${label}." >&2
                exit 2
                ;;
        esac
    done
    [[ -z "$hits" ]] && return 0

    # A name was found. Emit locations on stderr (diagnostic), once per line. In
    # redact mode print only the line number so the name never reaches a public
    # CI log; otherwise show the line as written, not a normalized copy.
    # One awk pass over the hit list and then the input, whatever the hit count.
    # awk reads an operand like 'a=b.txt' as a variable assignment, not a file,
    # so a relative path is anchored with './'.
    local awk_src="$src"
    [[ "$awk_src" == /* ]] || awk_src="./${awk_src}"
    # The label goes in through the environment: 'awk -v' would process escape
    # sequences in it and drop a backslash from a file name.
    PII_LABEL="$label" awk -v redact="$REDACT" '
        BEGIN { label = ENVIRON["PII_LABEL"] }
        NR == FNR { if ($1 != "") hit[$1] = 1; next }
        !(FNR in hit) { next }
        redact == "1" { printf "%s:%d: [PII match redacted]\n", label, FNR; next }
        { printf "%s:%d:%s\n", label, FNR, $0 }
    ' - "$awk_src" <<< "$hits" >&2 || prepare_failed "$label"
    return 1
}

# A step that prepares or reports a scan failed. FAIL LOUD: never let it read as
# "clean" (exit 0) or as "PII found" (exit 1).
prepare_failed() {
    echo "ERROR: PII scanner could not process ${1}." >&2
    exit 2
}

main() {
    if ! load_names; then
        echo "ERROR: no PII name list available." >&2
        echo "Provide names via \$PII_NAMES (CI secret), \$PII_NAMES_FILE, or ${LOCAL_NAMES_FILE}." >&2
        echo "See scripts/check-pii.sh header for the format." >&2
        exit 2
    fi

    # Materialize the names as a fixed-string pattern file for grep -F -f.
    # WORK_DIR also holds the copies match_stream scans.
    WORK_DIR="$(mktemp -d)"
    trap 'rm -rf "$WORK_DIR"' EXIT
    NAMES_FILE="${WORK_DIR}/names"
    # Each name with '_' as a space, and with camelCase also split, to line up
    # with the two copies match_stream scans. The spaces a leading or trailing
    # '_' turns into are trimmed, and a name that was nothing but '_' is
    # dropped: a blank pattern would match every line. The '&&' matters: without
    # it only the second rewrite's status counts, and a failed first one would
    # leave half a list that still scans and can read as clean.
    {
        printf '%s\n' "${NAMES[@]}" | underscores_to_spaces \
            && printf '%s\n' "${NAMES[@]}" | underscores_to_spaces | split_camel_case
    } | sed -E 's/^[[:space:]]+//; s/[[:space:]]+$//; /^$/d' > "$NAMES_FILE" \
        || prepare_failed "the name list"
    if [[ ! -s "$NAMES_FILE" ]]; then
        echo "ERROR: the PII name list has no usable name." >&2
        exit 2
    fi

    local found=0

    if [[ $# -eq 0 ]]; then
        # stdin mode. Empty input is valid (nothing to scan = no PII).
        local input
        input="$(cat)"
        if [[ -n "$input" ]]; then
            match_stream "stdin" <<< "$input" || found=1
        fi
    elif [[ "$1" == "--text" ]]; then
        if [[ $# -lt 2 ]]; then
            echo "Error: --text requires an argument" >&2
            exit 2
        fi
        match_stream "text" <<< "$2" || found=1
    else
        # File mode
        for file in "$@"; do
            if [[ ! -f "$file" ]]; then
                echo "Warning: $file is not a regular file, skipping" >&2
                continue
            fi
            match_stream "$file" "$file" || found=1
        done
    fi

    if [[ $found -eq 1 ]]; then
        echo "" >&2
        echo "ERROR: Customer names (PII) detected in the content above." >&2
        # Do NOT echo the name list here - this output reaches public CI logs.
        echo "Replace with neutral placeholders like '<tenant-id>' or 'customer tenant'." >&2
        exit 1
    fi

    exit 0
}

main "$@"
