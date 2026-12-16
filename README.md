# Kosh

[![CI](https://github.com/koshdb/kosh/actions/workflows/ci.yml/badge.svg)](https://github.com/koshdb/kosh/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/koshdb/kosh?label=release)](https://github.com/koshdb/kosh/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

**Native GPU-accelerated multi-database IDE** built in **Rust** and **GPUI**, matching **DataGrip** and **DBeaver** ergonomics with multi-cell/multi-row editing, staged transactional SQL diffs, schema-aware autocomplete, sandboxed **pure-Rust Rhai** customization, built-in auto-updater with release notes, local crash diagnostics, and native installers for **macOS**, **Windows**, and **Linux**.

- **Website & Downloads**: [https://kosh.cc.cd](https://kosh.cc.cd)
- **Latest Release**: [`v0.5.4`](https://github.com/koshdb/kosh/releases/tag/v0.5.4)
- **Documentation & Wiki**: [`docs/wiki/Home.md`](docs/wiki/Home.md) · **Discussions**: [GitHub Discussions](https://github.com/koshdb/kosh/discussions)
- **Contributing & Security**: [`CONTRIBUTING.md`](CONTRIBUTING.md) · [`SECURITY.md`](SECURITY.md)

---

## Architecture & Folder Map

```mermaid
flowchart LR
    subgraph App["Desktop IDE Layer"]
        UI["crates/ui (ui-components + ui-assets) — Customized GPUI Kit + SQL/JSON"]
        IDE["crates/desktop-application (kosh binary) — Workspace, DataGrid, Modals, Auto-Updater"]
        UI --> IDE
    end

    subgraph Engine["Core & Data Layer"]
        CORE["crates/database-domain — Value, GridData, GridSelection, StagedChanges, DDL"]
        EXT["crates/extension-runtime — Pure-Rust Rhai VM, Themes, Snippets, Prefs"]
        DRV["crates/database-drivers — Async Session & ConnectionManager (rustls)"]
        SDK["crates/driver-plugin-sdk — JSON-RPC 2.0 Stdio ExternalDriver SDK"]
    end

    subgraph Targets["Database Targets"]
        BUILTINS["PostgreSQL, MySQL, MariaDB, SQLite, libSQL, DuckDB, MongoDB, Redis, Valkey, ClickHouse, MSSQL"]
        PLUGINS["Community External Driver Binaries"]
    end

    IDE --> CORE
    IDE --> EXT
    IDE --> DRV
    DRV --> CORE
    DRV --> BUILTINS
    DRV --> SDK
    SDK --> PLUGINS
    EXT --> CORE
```

### Repository Structure

```mermaid
flowchart TD
    ROOT["kosh/ (Workspace Root · Cargo.toml · Makefile · flake.nix · Packager.toml)"]
    ROOT --> CRATES["crates/"]
    ROOT --> PKG["packaging/"]
    ROOT --> DIST["dist/ (Generated macOS/Windows/Linux bundles)"]
    ROOT --> CI[".github/workflows/release.yml (Cross-platform CI)"]

    CRATES --> C1["ui/assets & ui/core (Vendored gpui-kit UI, IBM Plex Sans + Lilex fonts, SVG icons)"]
    CRATES --> C2["database-domain (Grid memory model, multi-cell diff, DDL synthesis, autocomplete)"]
    CRATES --> C3["database-drivers (11 built-in async engines + external JSON-RPC bridge)"]
    CRATES --> C4["driver-plugin-sdk (Out-of-process driver trait + stdio RPC + example)"]
    CRATES --> C5["extension-runtime (Sandboxed pure-Rust Rhai script host, themes, preferences)"]
    CRATES --> C6["desktop-application (Main GUI binary `kosh`, DataGrid, Editor, Updater, Diagnostics)"]

    PKG --> P1["macos/ (Info.plist, entitlements, DMG/PKG script, Homebrew cask)"]
    PKG --> P2["windows/ (WiX MSI, NSIS .exe, MSIX manifest, .rc icon, Winget YAML)"]
    PKG --> P3["linux/ (.desktop, AppStream XML, Arch PKGBUILD, RPM spec, Flatpak, AppImage, Snap)"]
    PKG --> P4["assets/ (Vector app icon kosh.svg)"]
```

| Path | Role |
| --- | --- |
| [`crates/user-interface/components`](crates/user-interface/components) & [`crates/user-interface/assets`](crates/user-interface/assets) | Customized GPUI components cloned from `longbridge/gpui-kit` (stripped of `webview`/`chart`/25+ unused grammars; tuned splitters, titlebar, IBM Plex Sans & Lilex fonts, SQL/JSON highlighting). |
| [`crates/database-domain`](crates/database-domain) | Compact `Value`/`GridData` storage, multi-cell & multi-row `GridSelection`, `StagedChanges` SQL generator, DDL & routine templates, `sqlparser` autocomplete. |
| [`crates/database-drivers`](crates/database-drivers) | Async drivers for PostgreSQL, MySQL, MariaDB, SQLite, libSQL, DuckDB, MongoDB, Redis, Valkey, ClickHouse, MSSQL (`rustls`, zero OpenSSL dependency, bounded pools & timeouts). |
| [`crates/driver-plugin-sdk`](crates/driver-plugin-sdk) | JSON-RPC 2.0 stdio SDK (`ExternalDriver` trait + `serve_stdio`) and demo driver in `examples/community_driver.rs`. |
| [`crates/extension-runtime`](crates/extension-runtime) | Sandboxed pure-Rust **Rhai** runtime (`100k` ops cap), `extension.toml` loader, themes, custom SQL snippets, and saved UI preferences. |
| [`crates/desktop-application`](crates/desktop-application) | Native `kosh` desktop binary wiring workspace tabs, virtualized grid, Visual Table Designer, DDL inspector, auto-updater, diagnostics, and live Rhai console. |
| [`packaging/`](packaging) | Native platform manifests & installer scripts for macOS, Windows, and Linux; [`flake.nix`](flake.nix) for Nix; [`Packager.toml`](Packager.toml) for `cargo-packager`. |

---

## Dev Mode: Prerequisites, Build & Run

- **Toolchain**: Rust (`stable`, tested on `1.94.1`) + Cargo (`rustup` from [rustup.rs](https://rustup.rs)).
- **OS build deps**:
  - **macOS**: Xcode Command Line Tools (`xcode-select --install`). *Uses GPUI `runtime_shaders` so optional Metal Toolchain download is not required.*
  - **Windows**: Visual Studio Build Tools (MSVC C++ + Windows SDK) + CMake.
  - **Linux (Debian/Ubuntu)**:
    ```bash
    sudo apt-get update && sudo apt-get install -y \
      libfontconfig1-dev libfreetype6-dev libx11-dev libxcb1-dev \
      libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev cmake clang
    ```

```bash
# 1. Type-check all crates, tests, and driver SDK examples
make check                      # cargo check --workspace --tests --examples

# 2. Run unit & integration tests (core, SDK, SQLite/DuckDB drivers, Rhai extensions, UI)
make test                       # cargo test --workspace

# 3. Launch in Dev Mode (fast debug build + hot local iteration)
make run                        # cargo run -p desktop-application

# 4. Build optimized Release binary (outputs target/release/kosh)
make build-release              # cargo build --release -p desktop-application

# 5. Install locally into ~/.cargo/bin/kosh
cargo install --path crates/desktop-application --locked

# Optional: check pure-Rust network drivers only (excludes C/C++ SQLite/DuckDB)
cargo check -p database-drivers --no-default-features --features pure-rust
```

---

## Platform Builds, Installers & How to Open

### macOS (Apple Silicon `arm64` & Intel `x86_64`, macOS 11.0+)

| Task | Command / Action |
| --- | --- |
| **Build Universal `.app` / `.dmg` / `.pkg`** | `make bundle-macos-universal` *(runs `./packaging/macos/build_universal_dmg.sh universal`)* |
| **Build Host-Arch Only** | `make bundle-macos-native` *(outputs in `dist/macos/`)* |
| **Open `.app` directly** | `open dist/macos/Kosh.app` *(if Gatekeeper warns on ad-hoc builds: `xattr -dr com.apple.quarantine dist/macos/Kosh.app`)* |
| **Open from `.dmg`** | `open dist/macos/Kosh-0.5.4-universal.dmg` -> drag **Kosh.app** into **Applications** |
| **Install from `.pkg`** | `sudo installer -pkg dist/macos/Kosh-0.5.4-universal.pkg -target /` |
| **Homebrew Tap** | `brew install --cask koshdb/tap/kosh` *(manifest in [`packaging/macos/kosh.rb`](packaging/macos/kosh.rb))* |

### Windows (`x64` & `ARM64`, Windows 10/11)

- **Winget**: `winget install cd.cc.kosh.Kosh` *(manifests in [`packaging/windows/winget/`](packaging/windows/winget/))*
- **Scoop**: `scoop bucket add kosh https://github.com/koshdb/scoop-bucket && scoop install kosh` *(manifest in [`packaging/windows/scoop/kosh.json`](packaging/windows/scoop/kosh.json))*
- **Chocolatey**: `choco install kosh` *(package definition in [`packaging/windows/chocolatey/`](packaging/windows/chocolatey/))*

```powershell
# Dev / Release executable -> open directly
cargo build --release -p desktop-application
.\target\release\kosh.exe

# Cross-compile ARM64 Windows release
rustup target add aarch64-pc-windows-msvc
cargo build --release --target aarch64-pc-windows-msvc -p desktop-application

# Build WiX v5 MSI installer (requires `dotnet tool install --global wix`)
wix build packaging\windows\wix\main.wxs -d TargetDir="target\release" -arch x64 -o dist\windows\Kosh-0.5.4-x86_64.msi

# Build NSIS user installer (requires NSIS / makensis) -> outputs dist\windows\Kosh-Setup.exe
makensis packaging\windows\nsis\installer.nsi
```

- **Open / Install**: Double-click `Kosh-0.5.4-x86_64.msi` (or `msiexec /i dist\windows\Kosh-0.5.4-x86_64.msi`), run `Kosh-0.5.4-x86_64-setup.exe`, or install `Kosh-0.5.4-x86_64.msix` (Microsoft Store / MSIX manifest in `packaging/windows/msix/AppxManifest.xml`).

### Linux (`x86_64` & `aarch64`)

| Distro / Format | Build Command | Install & Open Command |
| --- | --- | --- |
| **Debian / Ubuntu (`.deb`)** | `cargo install cargo-deb && cargo deb -p desktop-application` | `sudo apt install ./target/debian/kosh_*.deb && kosh` |
| **Fedora / RHEL / openSUSE (`.rpm`)** | `cargo install cargo-generate-rpm && cargo build --release -p desktop-application && cargo generate-rpm -p crates/desktop-application` | `sudo dnf install ./target/generate-rpm/kosh-*.rpm && kosh` |
| **Arch / Manjaro (`makepkg`)** | `cd packaging/linux/arch && makepkg -si` | Installed cleanly via `pacman`; run `kosh` |
| **Nix / NixOS (`flake.nix`)** | `nix build` | Run directly with `nix run` or `./result/bin/kosh` (`nix develop` for dev shell) |
| **AppImage** | `make bundle-appimage` *(uses `./packaging/linux/appimage/build_appimage.sh`)* | `chmod +x dist/linux/Kosh-*.AppImage && ./dist/linux/Kosh-*.AppImage` *(or `./dist/linux/Kosh.AppDir/AppRun`)* |
| **Flatpak** | `flatpak-builder --user --install --force-clean build-dir packaging/linux/flatpak/cd.cc.kosh.Kosh.yml` | `flatpak run cd.cc.kosh.Kosh` |
| **Snap** | `snapcraft` *(from repo root using `packaging/linux/snap/snapcraft.yaml`)* | `sudo snap install kosh_*.snap --dangerous && kosh` |

*(CI automation for macOS Universal, Windows MSI, and Linux `.deb`/`.rpm`/AppImage runs automatically on `v*` tags via [`.github/workflows/release.yml`](.github/workflows/release.yml).)*

---

## Using & Extending Kosh

```mermaid
flowchart LR
    A["Launch kosh (Seeds SQLite Playground + DuckDB Analytics)"] --> B["Connect Engine or Double-click Table/Routine"]
    B --> C["Write SQL or Inspect JSON (Tree-Sitter Highlight + Autocomplete)"]
    C --> D["Bottom Tabs: Grid, Plan, SqlDiff, History (Multi-cell edit -> Preview -> Commit)"]
    B --> E["Right Panel: Inspector, Ddl, Customize, Extensions (Sliders + Rhai Console)"]
```

- **First Run Config & Starter Pack**: Automatically creates your OS config directory (`cd.cc.kosh.Kosh` / migrates prior config) containing `preferences.json` and `extensions/community-starter/{extension.toml, init.rhai}`.
- **Safe Multi-Cell Edits**: Click/drag or Shift-select ranges in the DataGrid, edit inline or batch-stage changes, inspect generated transactional `UPDATE`/`INSERT`/`DELETE` statements in the **SqlDiff** tab, then commit.
- **Extend with Pure-Rust Rhai (`init.rhai`)**: Edit live inside **Extensions -> PURE-RUST RHAI CONSOLE** or drop a folder under `<config_dir>/extensions/<my-ext>/`:
  ```rhai
  // extension.toml: kind = "rust_script", entry_script = "init.rhai"
  kosh::log("Loaded custom extension!");
  kosh::register_snippet("sql", #{
      trigger: "pg_locks",
      label: "pg_locks (Active PostgreSQL Locks)",
      body: "SELECT pid, state, query FROM pg_stat_activity WHERE state <> 'idle';"
  });
  kosh::ui_set_defaults(#{ theme: "darcula", font_size: 14.0, row_height: 28.0 });
  ```
- **Add Community Database Drivers (`driver-plugin-sdk`)**: Implement `driver_plugin_sdk::ExternalDriver` (`serve_stdio`) in Rust (see [`community_driver.rs`](crates/driver-plugin-sdk/examples/community_driver.rs), test building with `cargo build -p driver-plugin-sdk --examples`) and register the binary under `[driver]` in `extension.toml`.
