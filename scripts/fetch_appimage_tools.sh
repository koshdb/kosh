#!/usr/bin/env bash
# Verify both the packaging tool and the executable runtime embedded in each AppImage.
set -euo pipefail
arch="${1:?missing architecture}"
dir="${2:?missing destination}"
mkdir -p "$dir"

fetch() {
    local project="$1" asset="$2" digest="$3" output="$4"
    curl --proto '=https' --proto-redir '=https' --retry 3 -fsSL \
        -H 'Accept: application/octet-stream' \
        "https://api.github.com/repos/AppImage/$project/releases/assets/$asset" \
        -o "$dir/$output"
    printf '%s  %s\n' "$digest" "$dir/$output" | sha256sum --check
}

case "$arch" in
    aarch64)
        fetch appimagetool 715388203 d6a061996de690434996c2a523eafedd0a23780aaf02d69ce364537e71607e94 appimagetool
        fetch type2-runtime 657373827 9a72a744d221576c9347ec074243acc5c3c7568896b12714e0e82e9f0bf47900 runtime
        ;;
    x86_64)
        fetch appimagetool 715388534 e8c1169c4af66c3184d7ee110713d4be04befe671fa358e2c1591ee840553b03 appimagetool
        fetch type2-runtime 657374641 617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46 runtime
        ;;
    *) echo "Unsupported architecture $arch" >&2; exit 1 ;;
esac
chmod 755 "$dir/appimagetool"
