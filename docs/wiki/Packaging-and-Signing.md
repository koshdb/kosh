# Cross-Platform Packaging, Signing & Auto-Updates

Every release tag `v*` triggers `.github/workflows/release.yml`, producing signed/verifiable installers with SHA-256 manifests (`SHA256SUMS.txt`):

| OS | Artifacts | Windowing Model |
| --- | --- | --- |
| **macOS (Universal)** | `.dmg`, `.pkg`, `Kosh.app`, per-arch `.tar.gz` | Unified transparent AppKit titlebar with native traffic lights (`Mod` = `Cmd`) |
| **Windows (x64 / arm64)** | `.msi` (WiX v5), `-setup.exe` (NSIS), portable `.zip` | Native Windows 10/11 caption controls (`appears_transparent: false`), embedded `.ico`, `windows_subsystem = "windows"` |
| **Linux (x64 / arm64)** | `.deb`, `.rpm`, `.AppImage` (with AppStream XML), `.tar.gz` | Native Server-Side Decorations on X11/KDE/Sway (`app_id = "cd.cc.kosh.Kosh"`), clean CSD fallback on GNOME Mutter Wayland, Arch `PKGBUILD` in `packaging/linux/arch/` |

## Release Signing Environment Secrets

When configured on GitHub Actions, releases sign & notarize automatically:
- **macOS**: `APPLE_SIGNING_IDENTITY`, `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID`, `APPLE_NOTARY_KEY_P8`
- **Windows**: `WINDOWS_PFX_BASE64`, `WINDOWS_PFX_PASSWORD`

## Built-in Auto-Updater & Post-Update Notes

Kosh checks GitHub Releases (`koshdb/kosh`), downloads the native archive for the running platform/arch, stages atomic self-replacement, preserves all open SQL Console tabs (`console_tabs.json`), saved queries, layout, and vault secrets, and opens **What's New** release notes on the first launch after upgrade.
