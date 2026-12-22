#!/usr/bin/env bash
# pii-diff-input.sh - Print the text the PII scan must check for a diff.
#
# Shared by .githooks/pre-commit (staged changes) and the "Check changed file
# contents" step in .github/workflows/pii-check.yml (a PR's commit range), so
# the local and CI scans read the same input. Pipe the output to
# scripts/check-pii.sh.
#
# Usage:
#   scripts/pii-diff-input.sh --cached       # staged changes
#   scripts/pii-diff-input.sh BASE..HEAD     # a commit range
#
# What is printed:
#   - Added lines only, so unchanged history and removed content never trip
#     the scan. Added lines are marked '>' so one whose own text starts with
#     '+' is not mistaken for the '+++ b/<path>' header and skipped.
#   - The paths of added, copied and renamed files: a file named after a
#     customer leaks the name even when its content is clean. Paths print
#     unquoted (core.quotePath=false) so non-ASCII names match. The scanner
#     matches whole words and '_' is a word character, so each path is printed
#     three ways: as-is, with '_' as a space, and with camelCase also split
#     ('NameReport' -> 'Name Report'). The as-is line still matches a name
#     that contains '_', and the spaced line one that is itself camelCase.
#
# The patch is forced to plain text: --no-color and --no-ext-diff so a user's
# color.diff or diff.external config cannot change the line markers, and
# --text so a .gitattributes 'binary' or '-diff' entry cannot turn added lines
# into "Binary files differ". Any of those would otherwise drop the added
# lines from the scan without an error.
#
# Prints nothing when there is nothing to scan. Exits non-zero if git fails,
# so a broken diff is never read as "nothing to scan".

set -euo pipefail

if [[ $# -ne 1 || "$1" == -h || "$1" == --help ]]; then
    echo "usage: $0 --cached | BASE..HEAD" >&2
    exit 2
fi

# The scanner and its workflow name the excluded paths, not customer names.
scope=(-- . ':!scripts/check-pii.sh' ':!.github/workflows/pii-check.yml')

patch="$(git diff --no-color --no-ext-diff --text --output-indicator-new='>' "$1" "${scope[@]}")"
paths="$(git -c core.quotePath=false diff --no-ext-diff --name-only --diff-filter=ACR "$1" "${scope[@]}")"

# grep exits 1 when no line was added (a deletion-only diff); git's own
# failure already stopped the script above.
added="$(printf '%s\n' "$patch" | grep -E '^>' || true)"

[[ -z "$added" && -z "$paths" ]] && exit 0

spaced="$(printf '%s\n' "$paths" | tr '_' ' ')"
split="$(printf '%s\n' "$spaced" | sed -E 's/([a-z])([A-Z])/\1 \2/g; s/([A-Z])([A-Z][a-z])/\1 \2/g')"
printf '%s\n' "$added" "$paths" "$spaced" "$split"
