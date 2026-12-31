#!/usr/bin/env bash
# test-build-dmg.sh - Regression tests for the hdiutil retry in build-dmg.sh.
#
# Runs the real script in a temp dir with fake hdiutil, codesign and sleep
# commands first on PATH, so it needs no Mac and does not wait.
#
# No external dependencies (no bats). Exit 0 if all pass, 1 otherwise.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
readonly BUILD_DMG="${SCRIPT_DIR}/build-dmg.sh"
readonly DMG="StrikeHub-test-x86_64.dmg"

pass=0
fail=0
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# check <desc> <detail> <command...>: pass if the command succeeds.
check() {
    local desc="$1" detail="$2"
    shift 2
    if "$@"; then
        pass=$((pass + 1))
    else
        fail=$((fail + 1))
        printf 'FAIL: %s (%s)\n' "$desc" "$detail" >&2
    fi
}

contains() { [[ "$1" == *"$2"* ]]; }

mkdir -p "$work/bin"

# Fails FAKE_FAILURES times with FAKE_ERROR, then creates the DMG (last argument).
cat >"$work/bin/hdiutil" <<'FAKE'
#!/usr/bin/env bash
echo call >>"$FAKE_DIR/calls"
if [[ "$(wc -l <"$FAKE_DIR/calls")" -le "$FAKE_FAILURES" ]]; then
    echo "hdiutil: create failed - $FAKE_ERROR" >&2
    exit 1
fi
echo "hdiutil: WARNING: fake warning" >&2
touch "${!#}"
FAKE
cat >"$work/bin/sleep" <<'FAKE'
#!/usr/bin/env bash
echo "$1" >>"$FAKE_DIR/sleeps"
FAKE
printf '#!/usr/bin/env bash\n' >"$work/bin/codesign"
chmod +x "$work/bin/"*

# build <name> <failures> <error>: run build-dmg.sh, set rc, out, calls, sleeps, dir.
build() {
    dir="$work/$1"
    mkdir -p "$dir/target/x86_64-apple-darwin/release" "$dir/assets"
    touch "$dir/target/x86_64-apple-darwin/release/strikehub" "$dir/assets/StrikeHub.icns"
    : >"$dir/calls"
    : >"$dir/sleeps"
    rc=0
    out="$(cd "$dir" && env -u APPLE_TEAM_ID PATH="$work/bin:$PATH" FAKE_DIR="$dir" \
        FAKE_FAILURES="$2" FAKE_ERROR="$3" bash "$BUILD_DMG" test x86_64 2>&1)" || rc=$?
    calls="$(grep -c . "$dir/calls")"
    sleeps="$(paste -sd' ' "$dir/sleeps")"
}

build first_try 0 "unused"
check "works on the first try" "rc $rc: $out" test "$rc" = 0
check "first try calls hdiutil once" "got $calls" test "$calls" = 1
check "a warning on success is shown" "$out" contains "$out" "WARNING: fake warning"

build busy_twice 2 "Resource busy"
check "busy twice then works" "rc $rc: $out" test "$rc" = 0
check "busy twice makes three calls" "got $calls" test "$calls" = 3
check "waits longer each time" "got $sleeps" test "$sleeps" = "10 20"
check "busy twice leaves a DMG" "$out" test -f "$dir/$DMG"
check "the busy error is shown" "$out" contains "$out" "create failed - Resource busy"

build always_busy 99 "Resource busy"
check "always busy fails" "rc $rc" test "$rc" = 1
check "always busy stops after five calls" "got $calls" test "$calls" = 5
check "always busy says so" "$out" contains "$out" "still busy after 5 attempts"

build disk_full 99 "No space left on device"
check "another error fails" "rc $rc" test "$rc" = 1
check "another error is not retried" "got $calls" test "$calls" = 1
check "another error is shown" "$out" contains "$out" "No space left on device"

printf '%d passed, %d failed\n' "$pass" "$fail"
[[ "$fail" -eq 0 ]]
