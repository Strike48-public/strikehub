#!/usr/bin/env bash
# test-check-pii.sh - Regression tests for scripts/check-pii.sh.
#
# Runs the scanner through its exit-code contract, list-parsing, word-boundary
# matching, names joined by '_' or camelCase, redaction, and - most importantly -
# the metacharacter regression:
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
joined_file=""
shim_dir=""
eq_dir=""
trap 'rm -f "$EMPTY_LIST" "$joined_file"; [[ -z "$eq_dir" ]] || rm -rf "$eq_dir"; [[ -z "$shim_dir" ]] || rm -rf "$shim_dir"' EXIT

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

# --- joined names: '_' and camelCase must not hide a name ---
# grep -w treats '_' as a word character, so 'tenant_acmefake' has no word
# boundary around the name. Identifiers in code and config are where a customer
# name most often lands, so the scanner also checks each line with '_' as a
# space and with camelCase split. All names here are made up.
expect_exit 1 "name between underscores"      "acmefake"      "foo_acmefake_bar"
expect_exit 1 "name before an underscore"     "acmefake"      "acmefake_report = 1"
expect_exit 1 "name after an underscore"      "acmefake"      "tenant_acmefake"
expect_exit 1 "name inside double underscores" "acmefake"     "__acmefake__"
expect_exit 1 "name at a camelCase boundary"  "acmefake"      "AcmefakeReport"
expect_exit 1 "name after a camelCase boundary" "acmefake"    "tenantAcmefake"
expect_exit 1 "name after an acronym"         "acmefake"      "HTTPAcmefakeClient"
expect_exit 1 "multi-word name joined by '_'" "acme fake"     "acme_fake_report"
expect_exit 1 "multi-word name in camelCase"  "Acme Fake"     "AcmeFakeReport"
expect_exit 1 "camelCase name between '_'"    "AcmeFake"      "x_AcmeFake_y"
expect_exit 1 "name containing '_' still matches" "acme_fake" "x acme_fake y"
expect_exit 1 "joined name on a later line"   "acmefake"      $'clean line\nfoo_acmefake_bar'
# A name that itself contains '_' or camelCase, joined to other text.
expect_exit 1 "name with '_' between '_'"     "acme_fake"     "x_acme_fake_y"
expect_exit 1 "name with '_' in camelCase"    "acme_fake"     "MyAcmeFakeReport"
expect_exit 1 "camelCase name in camelCase"   "AcmeFake"      "MyAcmeFakeReport"
expect_exit 1 "camelCase name joined by '_'"  "AcmeFake"      "my_acme_fake_report"
# The name differs from the text only in case, so splitting the text hides it.
expect_exit 1 "differently cased name between '_'" "acmefake" "x_acmeFake_y"
expect_exit 1 "name with a leading '_'"       "_acmefake"     "tenant_acmefake"
# A name that is only '_' must not become a blank pattern that matches all.
expect_exit 0 "underscore-only name is inert" "_,acmefake"    "nothing, to see here"
expect_exit 0 "underscores-only name is inert" "__,acmefake"  "nothing,  to see here"
# Splitting must not turn a substring into a match.
expect_exit 0 "substring before '_' is clean" "acmefake"      "unacmefake_x"
expect_exit 0 "substring after '_' is clean"  "acmefake"      "x_acmefakery"
expect_exit 0 "lowercase run is not split"    "acmefake"      "acmefakereport"

# File mode goes through the same matching.
joined_file="$(mktemp)"
printf 'first line\nexport TENANT_ACMEFAKE_ID=1\n' > "$joined_file"
file_rc=0
env -u PII_NAMES_FILE PII_NAMES="acmefake" "$SCANNER" "$joined_file" >/dev/null 2>&1 || file_rc=$?
if [[ "$file_rc" == 1 ]]; then pass=$((pass + 1)); else
    fail=$((fail + 1)); printf 'FAIL: joined name in a file -> exit 1 (got %s)\n' "$file_rc" >&2
fi

# A relative file name holding '=' still gets its location line: awk would
# otherwise read such an operand as a variable assignment and print nothing.
eq_dir="$(mktemp -d)"
printf 'tenant_acmefake\n' > "${eq_dir}/a=b.txt"
eq_out="$(cd "$eq_dir" && env -u PII_NAMES_FILE PII_NAMES="acmefake" PII_REDACT=1 \
    "$SCANNER" 'a=b.txt' 2>&1 || true)"
if grep -qx 'a=b.txt:1: \[PII match redacted\]' <<< "$eq_out"; then
    pass=$((pass + 1))
else
    fail=$((fail + 1)); printf 'FAIL: hit in a file named a=b.txt lost its location line\n' >&2
fi
# A backslash in a file name is printed as it is, not read as an escape.
printf 'tenant_acmefake\n' > "${eq_dir}/back\\slash.txt"
bs_out="$(cd "$eq_dir" && env -u PII_NAMES_FILE PII_NAMES="acmefake" PII_REDACT=1 \
    "$SCANNER" 'back\slash.txt' 2>&1 || true)"
if grep -qxF 'back\slash.txt:1: [PII match redacted]' <<< "$bs_out"; then
    pass=$((pass + 1))
else
    fail=$((fail + 1)); printf 'FAIL: backslash in a file name was not printed as written\n' >&2
fi

# --- lines that are not valid UTF-8 ---
# BSD grep (macOS) in a UTF-8 locale never matches a line holding an invalid
# byte, and BSD cut stops at one. These run in a UTF-8 locale: under C there is
# nothing to catch. CI's GNU grep matches such a line either way, so the cases
# that fail without the fix fail only on macOS.
utf8_locale=""
for candidate in en_US.UTF-8 C.UTF-8 C.utf8; do
    if [[ "$(LC_ALL="$candidate" locale charmap 2> /dev/null)" == "UTF-8" ]]; then
        utf8_locale="$candidate"
        break
    fi
done
# expect_utf8 <want-exit> <want-line> <desc> <names> <input>
# <want-line> is the line number a redacted hit must report, or '' for none.
expect_utf8() {
    local want="$1" want_line="$2" desc="$3" names="$4" input="$5" rc=0 out
    out="$(printf '%s\n' "$input" | env -u PII_NAMES_FILE PII_NAMES="$names" PII_REDACT=1 \
        LC_ALL="$utf8_locale" "$SCANNER" 2>&1)" || rc=$?
    if [[ "$rc" == "$want" ]] \
        && { [[ -z "$want_line" ]] || grep -qx "stdin:${want_line}: \[PII match redacted\]" <<< "$out"; }; then
        pass=$((pass + 1))
    else
        fail=$((fail + 1))
        printf 'FAIL: %s (want exit %s line %s, got exit %s)\n' "$desc" "$want" "${want_line:-none}" "$rc" >&2
    fi
}
if [[ -z "$utf8_locale" ]]; then
    fail=$((fail + 1)); printf 'FAIL: no UTF-8 locale to run the invalid-byte cases in\n' >&2
else
    expect_utf8 1 2 "name on a line with a stray byte" "acmefake" $'ok\ncaf\xe9 acmefake here'
    expect_utf8 1 2 "joined name on a line with a stray byte" "acmefake" $'ok\ncaf\xe9 x_acmefake_y'
    expect_utf8 1 2 "camelCase name on a line with a stray byte" "acmefake" $'ok\ncaf\xe9 myAcmefakeId'
    # Splitting camelCase hides this one, so only the spaced copy can find it.
    expect_utf8 1 2 "differently cased name beside a stray byte" "acmefake" $'ok\ncaf\xe9 x_acmeFake_y'
    expect_utf8 1 3 "name on a valid line after a stray byte" "acmefake" $'ok\ncaf\xe9\nacmefake'
    expect_utf8 1 1 "name beside a truncated character" "acmefake" $'acmefake \xe2\x82'
    expect_utf8 1 1 "name beside an overlong encoding" "acmefake" $'acmefake \xc0\xaf'
    expect_utf8 1 1 "name beside an overlong 3-byte form" "acmefake" $'acmefake \xe0\x80\xaf'
    expect_utf8 1 1 "name beside an overlong 4-byte form" "acmefake" $'acmefake \xf0\x80\x80\xaf'
    expect_utf8 1 1 "name beside an encoded surrogate" "acmefake" $'acmefake \xed\xa0\x80'
    expect_utf8 1 1 "name beside a too-large code point" "acmefake" $'acmefake \xf4\x90\x80\x80'
    expect_utf8 0 "" "stray byte without a name is clean" "acmefake" $'caf\xe9 noir'
    # Valid UTF-8 keeps its locale rules: an accented letter is part of the word
    # it is in, and folds case.
    expect_utf8 0 "" "accented letter is not a word boundary" "caf" $'un caf\xc3\xa9 noir'
    # One character from each row of the well-formed UTF-8 table, so no valid line
    # is taken for an invalid one.
    expect_utf8 0 "" "valid 2-byte character is not a stray byte" "caf" $'caf\xc3\xa9 \xc2\xa9'
    expect_utf8 0 "" "valid e0 character is not a stray byte" "caf" $'caf\xc3\xa9 \xe0\xa4\x85'
    expect_utf8 0 "" "valid 3-byte character is not a stray byte" "caf" $'caf\xc3\xa9 \xe2\x82\xac'
    expect_utf8 0 "" "valid ed character is not a stray byte" "caf" $'caf\xc3\xa9 \xed\x95\x9c'
    expect_utf8 0 "" "valid f0 character is not a stray byte" "caf" $'caf\xc3\xa9 \xf0\x9f\x98\x80'
    expect_utf8 0 "" "valid f1-f3 character is not a stray byte" "caf" $'caf\xc3\xa9 \xf3\xa0\x80\x81'
    expect_utf8 0 "" "valid f4 character is not a stray byte" "caf" $'caf\xc3\xa9 \xf4\x80\x80\x81'
    expect_utf8 1 1 "accented name folds case" $'m\xc3\xbcllerfake' $'x M\xc3\x9cLLERFAKE y'
fi

# A hit found only after splitting reports the line it is on, shows the line as
# written when not redacted, and never shows it when redacted.
loc_out="$(printf 'clean line\nfoo_acmefake_bar\n' \
    | env -u PII_NAMES_FILE PII_NAMES="acmefake" "$SCANNER" 2>&1 || true)"
if grep -qx 'stdin:2:foo_acmefake_bar' <<< "$loc_out"; then
    pass=$((pass + 1))
else
    fail=$((fail + 1)); printf 'FAIL: joined-name hit did not report line 2 as written\n' >&2
fi
loc_redacted="$(printf 'clean line\nfoo_acmefake_bar\n' \
    | env -u PII_NAMES_FILE PII_NAMES="acmefake" PII_REDACT=1 "$SCANNER" 2>&1 || true)"
if grep -qx 'stdin:2: \[PII match redacted\]' <<< "$loc_redacted" \
    && ! grep -qi 'acmefake' <<< "$loc_redacted"; then
    pass=$((pass + 1))
else
    fail=$((fail + 1)); printf 'FAIL: redacted joined-name hit leaked the line or lost its location\n' >&2
fi
# A line that matches as written and after splitting is reported once.
dup_count="$(printf 'acmefake and x_acmefake_y\n' \
    | env -u PII_NAMES_FILE PII_NAMES="acmefake" PII_REDACT=1 "$SCANNER" 2>&1 \
    | grep -c 'PII match redacted' || true)"
if [[ "$dup_count" == 1 ]]; then pass=$((pass + 1)); else
    fail=$((fail + 1)); printf 'FAIL: one line reported %s times (want 1)\n' "$dup_count" >&2
fi

# --- a failed rewrite must fail loud (exit 2), never read as clean or as PII ---
# A 'tr' on PATH that works for its first <ok> calls and then fails, and can
# also fail on one given call alone. The scanner calls tr twice to build the
# name list and once per scanned input.
shim_dir="$(mktemp -d)"
real_tr="$(command -v tr)"
cat > "${shim_dir}/tr" << EOF
#!/usr/bin/env bash
n=\$(( \$(cat "${shim_dir}/calls" 2> /dev/null || echo 0) + 1 ))
echo "\$n" > "${shim_dir}/calls"
if (( n > \${TR_OK_CALLS} || n == \${TR_FAIL_CALL:-0} )); then exit 1; fi
exec "${real_tr}" "\$@"
EOF
chmod +x "${shim_dir}/tr"
# expect_tr_failure <ok-calls> <desc> [fail-call]
expect_tr_failure() {
    local ok="$1" desc="$2" fail_call="${3:-0}" rc=0
    rm -f "${shim_dir}/calls"
    printf 'tenant_acmefake\n' | env -u PII_NAMES_FILE PII_NAMES="acmefake" \
        TR_OK_CALLS="$ok" TR_FAIL_CALL="$fail_call" PATH="${shim_dir}:${PATH}" \
        "$SCANNER" > /dev/null 2>&1 || rc=$?
    if [[ "$rc" == 2 ]]; then pass=$((pass + 1)); else
        fail=$((fail + 1)); printf 'FAIL: %s (want exit 2, got %s)\n' "$desc" "$rc" >&2
    fi
}
expect_tr_failure 0 "name list rewrite fails -> exit 2"
expect_tr_failure 2 "input rewrite fails -> exit 2"
# Only the first of the two name-list rewrites fails: half a list is not a list.
expect_tr_failure 99 "first name list rewrite alone fails -> exit 2" 1
# The shim itself must not be what turns the run red.
shim_rc=0
rm -f "${shim_dir}/calls"
printf 'tenant_acmefake\n' | env -u PII_NAMES_FILE PII_NAMES="acmefake" \
    TR_OK_CALLS=99 PATH="${shim_dir}:${PATH}" "$SCANNER" > /dev/null 2>&1 || shim_rc=$?
if [[ "$shim_rc" == 1 ]]; then pass=$((pass + 1)); else
    fail=$((fail + 1)); printf 'FAIL: working tr shim -> exit 1 (got %s)\n' "$shim_rc" >&2
fi

# A list with no usable name is a configuration error, like an empty list.
expect_exit 2 "underscore-only list -> exit 2" "_,__"        "anything"

# --- redaction: the matched customer name must never appear in output ---
redact_out="$(printf 'title uses AcmeCorp\n' \
    | env -u PII_NAMES_FILE PII_NAMES="AcmeCorp" PII_REDACT=1 "$SCANNER" 2>&1 || true)"
if grep -q "AcmeCorp" <<< "$redact_out"; then
    fail=$((fail + 1)); printf 'FAIL: redaction leaked the name into output\n' >&2
else
    pass=$((pass + 1))
fi

printf '\n%s passed, %s failed\n' "$pass" "$fail"
[[ "$fail" -eq 0 ]]
