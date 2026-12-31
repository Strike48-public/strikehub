#!/bin/bash
set -e

# Build a macOS .dmg installer for StrikeHub

VERSION=${1:-latest}
ARCH=${2:-aarch64}
APP_NAME="StrikeHub"
BUNDLE_ID="com.strike48.strikehub"
DMG_NAME="${APP_NAME}-${VERSION}-${ARCH}.dmg"
APP_DIR="${APP_NAME}.app"
STAGING_DIR="dmg-staging"

if [ "$ARCH" = "aarch64" ]; then
    RUST_TARGET="aarch64-apple-darwin"
elif [ "$ARCH" = "x86_64" ]; then
    RUST_TARGET="x86_64-apple-darwin"
else
    echo "Unsupported architecture: $ARCH"
    exit 1
fi

echo "Building ${APP_NAME} DMG for ${ARCH}..."

# Clean up previous builds
rm -rf "$APP_DIR" "$STAGING_DIR" "$DMG_NAME"

# Create .app bundle structure
mkdir -p "$APP_DIR/Contents/MacOS"
mkdir -p "$APP_DIR/Contents/Resources"

# Copy the real binary and create a wrapper that sets default env vars
cp "target/${RUST_TARGET}/release/strikehub" "$APP_DIR/Contents/MacOS/strikehub-bin"
chmod +x "$APP_DIR/Contents/MacOS/strikehub-bin"

cat > "$APP_DIR/Contents/MacOS/strikehub" << 'WRAPPER'
#!/bin/bash
HERE="$(dirname "$(readlink -f "$0" 2>/dev/null || echo "$0")")"

# Set default Strike48 URLs if not already set
if [ -z "$STRIKE48_API_URL" ]; then
    export STRIKE48_API_URL="https://studio.strike48.com"
fi
if [ -z "$STRIKE48_URL" ]; then
    export STRIKE48_URL="wss://studio.strike48.com"
fi

exec "$HERE/strikehub-bin" "$@"
WRAPPER
chmod +x "$APP_DIR/Contents/MacOS/strikehub"

# Copy connectors if they exist
if [ -f "dist/ks-connector" ]; then
    echo "Adding ks-connector..."
    cp "dist/ks-connector" "$APP_DIR/Contents/MacOS/"
    chmod +x "$APP_DIR/Contents/MacOS/ks-connector"
fi

if [ -f "dist/pentest-agent" ]; then
    echo "Adding pentest-agent..."
    cp "dist/pentest-agent" "$APP_DIR/Contents/MacOS/"
    chmod +x "$APP_DIR/Contents/MacOS/pentest-agent"
fi

# App icon, rendered from crates/sh-ui/src/assets/icons/strike48-appicon.svg.
# If the SVG changes, render it again (rsvg-convert, then iconutil -c icns) and
# commit the result.
cp "assets/StrikeHub.icns" "$APP_DIR/Contents/Resources/StrikeHub.icns"

# Create Info.plist
cat > "$APP_DIR/Contents/Info.plist" << PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>strikehub</string>
    <key>CFBundleIconFile</key>
    <string>StrikeHub</string>
    <key>CFBundleIdentifier</key>
    <string>${BUNDLE_ID}</string>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>11.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.developer-tools</string>
</dict>
</plist>
PLIST

# Sign the bundle with Developer ID if available, otherwise ad-hoc
if [ -n "$APPLE_TEAM_ID" ]; then
    echo "Signing with Developer ID..."
    codesign --force --deep --options runtime \
        --entitlements entitlements.plist \
        --sign "Developer ID Application: Devo Inc. ($APPLE_TEAM_ID)" \
        "$APP_DIR"
else
    echo "No APPLE_TEAM_ID set, using ad-hoc signature..."
    codesign --force --deep --sign - "$APP_DIR"
fi

# Create DMG staging area with app and Applications symlink
mkdir -p "$STAGING_DIR"
cp -R "$APP_DIR" "$STAGING_DIR/"
ln -s /Applications "$STAGING_DIR/Applications"

# Create the DMG. hdiutil sometimes fails with "Resource busy" on a CI runner and
# works on a later try, so retry that error only. Any other error stops the build.
MAX_ATTEMPTS=5
HDIUTIL_ERR="$(mktemp)"
trap 'rm -f "$HDIUTIL_ERR"' EXIT

echo "Creating DMG..."
attempt=1
until hdiutil create -volname "$APP_NAME" \
    -srcfolder "$STAGING_DIR" \
    -ov -format UDZO \
    "$DMG_NAME" 2>"$HDIUTIL_ERR"; do
    cat "$HDIUTIL_ERR" >&2
    if ! grep -q "Resource busy" "$HDIUTIL_ERR"; then
        exit 1
    fi
    if [ "$attempt" -ge "$MAX_ATTEMPTS" ]; then
        echo "hdiutil was still busy after $MAX_ATTEMPTS attempts" >&2
        exit 1
    fi
    delay=$((attempt * 10))
    echo "hdiutil was busy (attempt $attempt of $MAX_ATTEMPTS), trying again in ${delay}s..."
    sleep "$delay"
    attempt=$((attempt + 1))
done
cat "$HDIUTIL_ERR" >&2

# Clean up
rm -rf "$APP_DIR" "$STAGING_DIR"

echo ""
echo "DMG created: $DMG_NAME"
