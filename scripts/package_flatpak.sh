#!/usr/bin/env bash
# Wrap the tested native executable, including its verified driver index.
# This builds a standalone bundle. It does not create a Flathub submission.
set -euo pipefail
if [[ $# -ne 3 ]]; then
    echo "Usage: $0 <path to kosh> <version> <architecture>" >&2
    exit 2
fi
binary=$1
version=$2
arch=$3
[[ "$arch" == "$(flatpak --default-arch)" && "$arch" =~ ^(x86_64|aarch64)$ ]]
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[a-zA-Z0-9.-]+)?$ ]]
[[ -x "$binary" && ! -L "$binary" ]]
app_id=cd.cc.kosh.Kosh
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
build="$stage/app"
files="$build/files"
bundle="Kosh-$version-$arch.flatpak"
flatpak build-init --arch="$arch" "$build" "$app_id" org.freedesktop.Sdk org.freedesktop.Platform 25.08
install -Dm755 "$binary" "$files/bin/kosh"
install -Dm644 "packaging/linux/$app_id.desktop" "$files/share/applications/$app_id.desktop"
install -Dm644 "packaging/linux/$app_id.metainfo.xml" "$files/share/metainfo/$app_id.metainfo.xml"
install -Dm644 packaging/assets/kosh.svg "$files/share/icons/hicolor/scalable/apps/$app_id.svg"
install -Dm644 packaging/assets/kosh-256.png "$files/share/icons/hicolor/256x256/apps/$app_id.png"
flatpak build-finish --command=kosh --share=ipc --share=network --socket=wayland \
    --socket=fallback-x11 --device=dri --filesystem=home --talk-name=org.freedesktop.secrets "$build"
python3 scripts/test_packaged_desktop.py --flatpak "$build" "$version"
flatpak build-export --arch="$arch" "$stage/repo" "$build" stable
flatpak build-bundle --arch="$arch" --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$stage/repo" "$stage/$bundle" "$app_id" stable
# Re-import the actual distribution file and compare the executable byte for byte.
ostree --repo="$stage/verified" init --mode=archive-z2
flatpak build-import-bundle "$stage/verified" "$stage/$bundle"
ostree --repo="$stage/verified" cat "app/$app_id/$arch/stable" /files/bin/kosh | cmp "$binary" -
mkdir -p dist/flatpak
mv "$stage/$bundle" "dist/flatpak/$bundle"
