#!/usr/bin/env bash
set -euo pipefail

# Builds a native Universal macOS Kosh.app (arm64 + x86_64), DMG, and PKG installer.
# Supports Apple Silicon (M1-M4) and Intel Macs running macOS 11.0+.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DIST_DIR="$ROOT_DIR/dist/macos"
APP_BUNDLE="$DIST_DIR/Kosh.app"
VERSION="${KOSH_VERSION:-0.6.6}"
MODE="${1:-universal}" # pass "native" for host arch only, or "universal" for lipo fat binary

mkdir -p "$DIST_DIR"

if [[ "$MODE" == "universal" ]]; then
    echo "==> Building Kosh for Apple Silicon (aarch64-apple-darwin)..."
    rustup target add aarch64-apple-darwin x86_64-apple-darwin || true
    MACOSX_DEPLOYMENT_TARGET=11.0 KOSH_VERSION="$VERSION" cargo build --locked --release --target aarch64-apple-darwin -p desktop-application
    echo "==> Building Kosh for Intel (x86_64-apple-darwin)..."
    MACOSX_DEPLOYMENT_TARGET=11.0 KOSH_VERSION="$VERSION" cargo build --locked --release --target x86_64-apple-darwin -p desktop-application
    mkdir -p "$APP_BUNDLE/Contents/MacOS"
    lipo -create \
        "$ROOT_DIR/target/aarch64-apple-darwin/release/kosh" \
        "$ROOT_DIR/target/x86_64-apple-darwin/release/kosh" \
        -output "$APP_BUNDLE/Contents/MacOS/kosh"
else
    echo "==> Building Kosh for host architecture..."
    KOSH_VERSION="$VERSION" cargo build --locked --release -p desktop-application
    mkdir -p "$APP_BUNDLE/Contents/MacOS"
    cp "$ROOT_DIR/target/release/kosh" "$APP_BUNDLE/Contents/MacOS/kosh"
fi

chmod +x "$APP_BUNDLE/Contents/MacOS/kosh"
mkdir -p "$APP_BUNDLE/Contents/Resources"
cp "$ROOT_DIR/packaging/macos/Info.plist" "$APP_BUNDLE/Contents/Info.plist"
if command -v /usr/libexec/PlistBuddy >/dev/null 2>&1; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP_BUNDLE/Contents/Info.plist" || true
fi

# Generate ICNS from SVG/PNG if iconutil + sips are available
if [[ ! -f "$ROOT_DIR/packaging/assets/kosh-1024.png" ]] && command -v qlmanage >/dev/null 2>&1; then
    qlmanage -t -s 1024 -o "$DIST_DIR" "$ROOT_DIR/packaging/assets/kosh.svg" >/dev/null 2>&1 || true
    if [[ -f "$DIST_DIR/kosh.svg.png" ]]; then
        mv "$DIST_DIR/kosh.svg.png" "$ROOT_DIR/packaging/assets/kosh-1024.png"
    fi
fi
if [[ -f "$ROOT_DIR/packaging/assets/kosh-1024.png" ]] && command -v iconutil >/dev/null 2>&1; then
    ICONSET="$DIST_DIR/Kosh.iconset"
    mkdir -p "$ICONSET"
    for sz in 16 32 64 128 256 512; do
        sips -z "$sz" "$sz" "$ROOT_DIR/packaging/assets/kosh-1024.png" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
        sz2=$((sz * 2))
        sips -z "$sz2" "$sz2" "$ROOT_DIR/packaging/assets/kosh-1024.png" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
    done
    iconutil -c icns "$ICONSET" -o "$APP_BUNDLE/Contents/Resources/Kosh.icns"
    rm -rf "$ICONSET"
fi

echo "==> Ad-hoc / Developer ID codesigning Kosh.app..."
SIGN_ID="${APPLE_SIGNING_IDENTITY:--}"
codesign --force --deep --options runtime \
    --entitlements "$ROOT_DIR/packaging/macos/entitlements.plist" \
    --sign "$SIGN_ID" "$APP_BUNDLE"

echo "==> Creating DMG drag-and-drop installer..."
DMG_STAGE="$DIST_DIR/dmg-stage"
rm -rf "$DMG_STAGE"
mkdir -p "$DMG_STAGE"
ditto "$APP_BUNDLE" "$DMG_STAGE/Kosh.app"
ln -s /Applications "$DMG_STAGE/Applications"
DMG_MB=$(( $(du -sm "$DMG_STAGE" | awk '{print $1}') + 64 ))
hdiutil create -volname "Kosh $VERSION" \
    -srcfolder "$DMG_STAGE" \
    -size "${DMG_MB}m" \
    -fs HFS+ \
    -ov -format UDZO \
    "$DIST_DIR/Kosh-${VERSION}-universal.dmg"
rm -rf "$DMG_STAGE"

echo "==> Creating native macOS .pkg installer..."
PKG_VERSION="${VERSION%%-*}"
pkgbuild --component "$APP_BUNDLE" \
    --install-location "/Applications" \
    --identifier "cd.cc.kosh.Kosh" \
    --version "$PKG_VERSION" \
    "$DIST_DIR/Kosh-${VERSION}-universal.pkg"

echo "Done! Outputs in $DIST_DIR"
