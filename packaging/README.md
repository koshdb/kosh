# Kosh Native Installers & Packaging

One Rust + GPUI codebase (`crates/desktop-application`) producing native installers across macOS, Windows, and Linux:

| Platform | Architectures | Installer Formats | Build Command / Manifest |
| --- | --- | --- | --- |
| **macOS (11.0+)** | Apple Silicon (`arm64`) + Intel (`x86_64`) Universal | `.app`, `.dmg`, `.pkg`, Homebrew Cask | `./packaging/macos/build_universal_dmg.sh universal` / `packaging/macos/kosh.rb` |
| **Windows (10/11)** | `x64`, `ARM64` | `.msi` (WiX v4), `.exe` (NSIS), `.msix`, Winget | `packaging/windows/wix/main.wxs`, `nsis/installer.nsi`, `msix/AppxManifest.xml`, `winget/cd.cc.kosh.Kosh.yaml` |
| **Debian / Ubuntu** | `amd64`, `arm64` | `.deb` | `cargo deb -p desktop-application` |
| **Fedora / RHEL / openSUSE** | `x86_64`, `aarch64` | `.rpm` | `cargo generate-rpm -p crates/desktop-application` or `packaging/linux/rpm/kosh.spec` |
| **Arch / Manjaro / EndeavourOS** | `x86_64`, `aarch64` | `makepkg` (`.pkg.tar.zst`) | `makepkg -si` using `packaging/linux/arch/PKGBUILD` |
| **NixOS / Nix** | `x86_64-linux`, `aarch64-linux`, `aarch64-darwin`, `x86_64-darwin` | Nix Flake | `nix build` / `nix run` via root `flake.nix` |
| **Flatpak** | `x86_64`, `aarch64` | `.flatpak` | `flatpak-builder build-dir packaging/linux/flatpak/cd.cc.kosh.Kosh.yml` |
| **AppImage** | `x86_64`, `aarch64` | `.AppImage` | `./packaging/linux/appimage/build_appimage.sh` |
| **Snap** | `amd64`, `arm64` | `.snap` | `snapcraft` using `packaging/linux/snap/snapcraft.yaml` |
