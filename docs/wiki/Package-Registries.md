# Package Registries & Automated Distribution

Kosh ships natively across cross-platform package managers from immutable `v*` GitHub Releases and `SHA256SUMS.txt`.

| Platform | Registry / Channel | Command | Manifest / Automation Source |
| --- | --- | --- | --- |
| **macOS** | Homebrew Tap (`koshdb/homebrew-tap`) | `brew install --cask koshdb/tap/kosh` | [`packaging/macos/kosh.rb`](../../packaging/macos/kosh.rb) |
| **macOS** | GitHub Releases (Universal `.dmg`/`.pkg`) | Download `Kosh-<ver>-universal.dmg` | [`packaging/macos/build_universal_dmg.sh`](../../packaging/macos/build_universal_dmg.sh) |
| **Windows** | Winget (`microsoft/winget-pkgs`) | `winget install cd.cc.kosh.Kosh` | [`packaging/windows/winget/`](../../packaging/windows/winget/) |
| **Windows** | Scoop Bucket (`koshdb/scoop-bucket`) | `scoop bucket add koshdb https://github.com/koshdb/scoop-bucket && scoop install kosh` | [`packaging/windows/scoop/kosh.json`](../../packaging/windows/scoop/kosh.json) |
| **Windows** | Chocolatey Community (`chocolatey.org`) | `choco install kosh` | [`packaging/windows/chocolatey/`](../../packaging/windows/chocolatey/) |
| **Windows** | Microsoft Store / MSIX | Install via `.msix` or Microsoft Store | [`packaging/windows/msix/AppxManifest.xml`](../../packaging/windows/msix/AppxManifest.xml) |
| **Linux** | Flathub (`cd.cc.kosh.Kosh`) | `flatpak install flathub cd.cc.kosh.Kosh` | [`packaging/linux/flatpak/cd.cc.kosh.Kosh.yml`](../../packaging/linux/flatpak/cd.cc.kosh.Kosh.yml) |
| **Linux** | AppImageHub / Portable AppImage | `./Kosh-<ver>-x86_64.AppImage` | [`packaging/linux/appimage/build_appimage.sh`](../../packaging/linux/appimage/build_appimage.sh) |
| **Linux** | Arch Linux AUR (`kosh-bin` & `kosh`) | `yay -S kosh-bin` | [`packaging/linux/arch/`](../../packaging/linux/arch/) |
| **Linux** | Debian / Ubuntu (`.deb`) | `sudo apt install ./Kosh-<ver>-amd64.deb` | [`crates/desktop-application/Cargo.toml`](../../crates/desktop-application/Cargo.toml) |
| **Linux** | Fedora / RHEL / openSUSE (`.rpm`) | `sudo dnf install ./Kosh-<ver>-x86_64.rpm` | [`packaging/linux/rpm/kosh.spec`](../../packaging/linux/rpm/kosh.spec) |
| **Linux** | Snapcraft (`snapcraft.yaml`) | `sudo snap install kosh` | [`packaging/linux/snap/snapcraft.yaml`](../../packaging/linux/snap/snapcraft.yaml) |
| **Linux / macOS** | Nix Flake (`flake.nix`) | `nix run github:koshdb/kosh` | [`flake.nix`](../../flake.nix) |

---

## Automated Release Sync (`v*`)

1. Pushing tag `vX.Y.Z` triggers [`.github/workflows/release.yml`](../../.github/workflows/release.yml).
2. Builds compile across `macos-15` (Universal `arm64` + `x86_64`), `windows-latest` (`x64` WiX MSI, MSIX, NSIS EXE, Portable ZIP, Chocolatey `.nupkg`), `windows-11-arm` (`arm64` WiX MSI, MSIX, Portable ZIP), and `ubuntu-22.04` / `ubuntu-22.04-arm` (`glibc 2.35+` `.deb`, `.rpm`, `.AppImage`, `.tar.gz`).
3. [`.github/workflows/flatpak-verify.yml`](../../.github/workflows/flatpak-verify.yml) builds the sandboxed Flatpak completely offline using `packaging/linux/flatpak/cargo-sources.json` and runs `appstreamcli validate --pedantic` + `flatpak-builder-lint`.
4. [`scripts/update_registry_manifests.py`](../../scripts/update_registry_manifests.py) reads `SHA256SUMS.txt` and extracted MSI `ProductCode` GUIDs to keep Homebrew, Scoop, Winget (`1.10.0` multi-file), Chocolatey, AUR (`kosh` + `kosh-bin` + `.SRCINFO`), and Flatpak manifests synchronized.

### Optional Repository Secrets & Variables
- **`CHOCOLATEY_API_KEY`** (Repository Secret): Enables automatic `choco push` to `https://push.chocolatey.org/` during releases.
- **`REGISTRY_PUSH_TOKEN`** (Repository Secret): Fine-grained token with `contents:write` on `koshdb/homebrew-tap` and `koshdb/scoop-bucket` for automatic cask/bucket sync on release tags.
- **`KOSH_MSIX_IDENTITY_NAME`** & **`KOSH_MSIX_PUBLISHER`** (Repository Variables): Overrides default MSIX `<Identity>` fields in `AppxManifest.xml` to match your reserved Microsoft Partner Center Store identity so generated `.msix` packages can be submitted directly to **Partner Center -> Apps and games** (signed free by Microsoft Store without requiring a commercial EV certificate).
