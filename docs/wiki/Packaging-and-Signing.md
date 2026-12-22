# Cross-Platform Packaging, Signing & Auto-Updates

Every release tag `v*` triggers `.github/workflows/release.yml`, producing installers with SHA-256 manifests (`SHA256SUMS.txt`):

| OS | Artifacts | Windowing Model |
| --- | --- | --- |
| **macOS (Universal)** | `.dmg`, `.pkg`, `Kosh.app`, per-arch `.tar.gz` | Unified transparent AppKit titlebar with native traffic lights (`Mod` = `Cmd`) |
| **Windows (x64 / arm64)** | `.msi` (WiX v5), `-setup.exe` (NSIS), portable `.zip` | Native Windows 10/11 caption controls (`appears_transparent: false`), embedded `.ico`, `windows_subsystem = "windows"` |
| **Linux (x64 / arm64)** | `.deb`, `.rpm`, `.AppImage` (with AppStream XML), `.tar.gz` | Native Server-Side Decorations on X11/KDE/Sway (`app_id = "cd.cc.kosh.Kosh"`), clean CSD fallback on GNOME Mutter Wayland, Arch `PKGBUILD` in `packaging/linux/arch/` |

## Verify an installer

Compare the SHA-256 digest of the download with the entry for that filename in the release manifest. A checksum verifies that the bytes match the release. The macOS application uses an ad hoc signature. The macOS installer package and Windows installers are unsigned. There is no Apple notarization or verified publisher identity for these builds.

## Built-in Auto-Updater & Post-Update Notes

Kosh checks GitHub Releases (`koshdb/kosh`), downloads the native archive for the running platform/arch, stages atomic self-replacement, preserves all open SQL Console tabs (`console_tabs.json`), saved queries, layout, and vault secrets, and opens **What's New** release notes on the first launch after upgrade.
