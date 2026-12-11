#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
DIST_DIR="$ROOT_DIR/dist/linux"
APPDIR="$DIST_DIR/Kosh.AppDir"
ARCH="${APPIMAGE_ARCH:-$(uname -m)}"
VERSION="${KOSH_VERSION:-0.2.0-beta.6}"
BIN_PATH="${KOSH_BIN_PATH:-$ROOT_DIR/target/release/kosh}"

if [[ ! -x "$BIN_PATH" ]]; then
    KOSH_VERSION="$VERSION" cargo build --release -p desktop-application
    BIN_PATH="$ROOT_DIR/target/release/kosh"
fi

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo" "$APPDIR/usr/share/icons/hicolor/scalable/apps" "$APPDIR/usr/share/icons/hicolor/256x256/apps"

cp "$BIN_PATH" "$APPDIR/usr/bin/kosh"
chmod +x "$APPDIR/usr/bin/kosh"
cp "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.desktop" "$APPDIR/cd.cc.kosh.Kosh.desktop"
cp "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.desktop" "$APPDIR/usr/share/applications/cd.cc.kosh.Kosh.desktop"
cp "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.metainfo.xml" "$APPDIR/usr/share/metainfo/cd.cc.kosh.Kosh.appdata.xml"
cp "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.metainfo.xml" "$APPDIR/usr/share/metainfo/cd.cc.kosh.Kosh.metainfo.xml"
cp "$ROOT_DIR/packaging/assets/kosh.svg" "$APPDIR/cd.cc.kosh.Kosh.svg"
cp "$ROOT_DIR/packaging/assets/kosh.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/cd.cc.kosh.Kosh.svg"
cp "$ROOT_DIR/packaging/assets/kosh-256.png" "$APPDIR/cd.cc.kosh.Kosh.png"
cp "$ROOT_DIR/packaging/assets/kosh-256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/cd.cc.kosh.Kosh.png"
ln -sf cd.cc.kosh.Kosh.png "$APPDIR/.DirIcon"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/kosh" "$@"
EOF
chmod +x "$APPDIR/AppRun"

if command -v appimagetool >/dev/null 2>&1; then
    APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" appimagetool "$APPDIR" "$DIST_DIR/Kosh-${VERSION}-${ARCH}.AppImage"
else
    echo "AppDir staged at $APPDIR (install appimagetool to produce .AppImage)"
fi
