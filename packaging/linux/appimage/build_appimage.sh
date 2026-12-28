#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
DIST_DIR="$ROOT_DIR/dist/linux"
APPDIR="$DIST_DIR/Kosh.AppDir"
ARCH="${APPIMAGE_ARCH:-$(uname -m)}"
VERSION="${KOSH_VERSION:-0.6.4}"
BIN_PATH="${KOSH_BIN_PATH:-$ROOT_DIR/target/release/kosh}"

if [[ ! -x "$BIN_PATH" ]]; then
    KOSH_VERSION="$VERSION" cargo build --release -p desktop-application
    BIN_PATH="$ROOT_DIR/target/release/kosh"
fi

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/applications" "$APPDIR/usr/share/metainfo" "$APPDIR/usr/share/icons/hicolor/scalable/apps" "$APPDIR/usr/share/icons/hicolor/256x256/apps"

install -m 0755 "$BIN_PATH" "$APPDIR/usr/bin/kosh"
install -m 0644 "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.desktop" "$APPDIR/cd.cc.kosh.Kosh.desktop"
install -m 0644 "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.desktop" "$APPDIR/usr/share/applications/cd.cc.kosh.Kosh.desktop"
install -m 0644 "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.metainfo.xml" "$APPDIR/usr/share/metainfo/cd.cc.kosh.Kosh.appdata.xml"
install -m 0644 "$ROOT_DIR/packaging/linux/cd.cc.kosh.Kosh.metainfo.xml" "$APPDIR/usr/share/metainfo/cd.cc.kosh.Kosh.metainfo.xml"
install -m 0644 "$ROOT_DIR/packaging/assets/kosh.svg" "$APPDIR/cd.cc.kosh.Kosh.svg"
install -m 0644 "$ROOT_DIR/packaging/assets/kosh.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/cd.cc.kosh.Kosh.svg"
install -m 0644 "$ROOT_DIR/packaging/assets/kosh-256.png" "$APPDIR/cd.cc.kosh.Kosh.png"
install -m 0644 "$ROOT_DIR/packaging/assets/kosh-256.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/cd.cc.kosh.Kosh.png"
ln -sf cd.cc.kosh.Kosh.png "$APPDIR/.DirIcon"

# Minimal X11 installations may lack the XKB extension libraries.
# Resolve the native SONAMEs from the runner for both amd64 and arm64.
mkdir -p "$APPDIR/usr/lib" "$APPDIR/usr/share/doc"
dependencies="$(ldd "$APPDIR/usr/bin/kosh")"
for soname in libxkbcommon-x11.so.0 libxkbcommon.so.0 libxcb-xkb.so.1; do
    lib="$(awk -v name="$soname" '$1 == name && $2 == "=>" {print $3}' <<< "$dependencies")"
    if [[ ! -f "$lib" ]]; then
        echo "Missing runtime dependency: $soname" >&2
        exit 1
    fi
    install -m 0644 "$lib" "$APPDIR/usr/lib/$soname"
done
for package in libxkbcommon-x11-0 libxkbcommon0 libxcb-xkb1; do
    if [[ -f "/usr/share/doc/$package/copyright" ]]; then
        install -Dm644 "/usr/share/doc/$package/copyright" "$APPDIR/usr/share/doc/$package/copyright"
    fi
done
resolved="$(LD_LIBRARY_PATH="$APPDIR/usr/lib" ldd "$APPDIR/usr/bin/kosh")"
if grep -q 'not found' <<< "$resolved" || ! grep -Fq "libxkbcommon-x11.so.0 => $APPDIR/usr/lib/" <<< "$resolved"; then
    echo "$resolved" >&2
    exit 1
fi

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env sh
HERE="$(dirname "$(readlink -f "$0")")"
export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$HERE/usr/bin/kosh" "$@"
EOF
chmod 0755 "$APPDIR/AppRun"
# Directory permissions are embedded in the image, even with a private build umask.
find "$APPDIR" -type d -exec chmod 0755 {} +

if command -v appimagetool >/dev/null 2>&1; then
    args=()
    # Release builds use a current AppStream validator before packaging on 22.04.
    if [[ -n "${APPSTREAM_DIGEST:-}" ]]; then
        actual="$(sha256sum "$APPDIR/usr/share/metainfo/cd.cc.kosh.Kosh.metainfo.xml" | cut -d' ' -f1)"
        [[ "$actual" == "$APPSTREAM_DIGEST" ]] || { echo "AppStream metadata changed after validation" >&2; exit 1; }
        args+=(--no-appstream)
    fi
    if [[ -n "${APPIMAGE_RUNTIME:-}" ]]; then
        args+=(--runtime-file "$APPIMAGE_RUNTIME")
    fi
    APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" appimagetool "${args[@]}" "$APPDIR" "$DIST_DIR/Kosh-${VERSION}-${ARCH}.AppImage"
else
    echo "AppDir staged at $APPDIR (install appimagetool to produce .AppImage)"
fi
