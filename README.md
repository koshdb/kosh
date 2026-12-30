# Kosh

<img src="packaging/assets/kosh.svg" width="72" height="72" alt="Kosh application icon">

[![CI](https://github.com/koshdb/kosh/actions/workflows/ci.yml/badge.svg)](https://github.com/koshdb/kosh/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/koshdb/kosh?label=release)](https://github.com/koshdb/kosh/releases/tag/v0.6.5)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

Kosh is an open-source desktop database client for macOS, Windows and Linux. Browse tables, run queries and review pending cell changes in a native Rust workspace.

[Download 0.6.5](https://kosh.cc.cd/download) · [Workbench guide](https://github.com/koshdb/kosh/blob/main/docs/wiki/Workbench.md) · [Marketplace](https://kosh.cc.cd/marketplace/) · [Editor integration](https://github.com/koshdb/kosh/blob/main/docs/wiki/Workbench.md#local-tools-for-editors-and-agents)

The standard installer starts with SQLite, Database Client and MCP. MySQL and MariaDB share one optional driver. Open [the sidebar](docs/wiki/Workbench.md#combined-view-and-sidebar) to browse extensions and drivers. Choose another database in **New Connection** to see the download size and approve the verified driver. To build all drivers into the desktop from source, use `--features bundled`.

Use **Cmd/Ctrl+4** to see SQL and results together, **Cmd/Ctrl+8** to return to the grid or **Cmd/Ctrl+5** to browse S3 folders. Use the upper-left grip to switch or move a docked panel. Press **Shift+F10** for panel actions. [See workspace settings](https://github.com/koshdb/kosh/blob/main/docs/wiki/Workbench.md#choose-a-workspace).

Open **Sessions** with Cmd + Option + C on macOS or Ctrl + Alt + C on Windows and Linux. Tabs share a session for the same profile. Each running copy of Kosh reserves one profile per server address or database file. Disconnect before switching profiles on the same address. [See how limits work](https://github.com/koshdb/kosh/blob/main/docs/wiki/Workbench.md#control-server-load).

[Release notes](https://github.com/koshdb/kosh/releases/tag/v0.6.5) · [Test results](https://github.com/koshdb/kosh/blob/main/docs/wiki/Release-0.6.5.md) · [Checksums](https://github.com/koshdb/kosh/releases/download/v0.6.5/SHA256SUMS.txt) · [Documentation](https://github.com/koshdb/kosh/blob/main/docs/wiki/Home.md) · [Discussions](https://github.com/koshdb/kosh/discussions) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [License](LICENSE)

---

## Develop a component

| Repository | Start here |
| --- | --- |
| [Drivers](https://github.com/koshdb/drivers) | Add an engine or test a native driver package with the Rust SDK. |
| [Plugins](https://github.com/koshdb/plugins) | Build a completion provider or contribute SQL snippets. |
| [Packages](https://github.com/koshdb/packages) | Edit the theme catalog or test package verification. |
| [Registry](https://github.com/koshdb/registry/blob/main/CONTRIBUTING.md) | Register a public source revision and declare its permissions. |

The desktop and website display the same reviewed [source index](packaging/registry/index.json). Registration makes source discoverable. Only official driver assets pinned in a desktop build can be installed through its driver catalog. See [updating components](https://github.com/koshdb/kosh/blob/main/docs/wiki/Components.md) for the release process.

## Highlights & Capabilities

- **On-demand connections**. Restoring tabs and opening cached schemas work offline. A query or table read connects on demand. Use **Connect / Refresh Schema** for current metadata or **Disconnect Session** to release a profile. Disconnect before opening another profile for the same server address or file.
- **Idle connections**. By default, Kosh releases idle browsing connections after two minutes. Custom SQL and filtered reads retain the session until disconnect to preserve state. Refreshing an active profile reuses the session.
- **Query previews**. Plain table reads on MySQL, MariaDB, PostgreSQL and remote libSQL stop at the console cap plus one row. DuckDB and ClickHouse limit query results before the grid receives them. [See which queries still need an explicit limit](https://github.com/koshdb/kosh/blob/main/docs/wiki/Workbench.md#start-with-a-connection).
- **Memory use** varies with results and edits. The first-page cache shares grid cells until edited and holds up to three pages with an estimated 3 MiB cell budget. Clean inactive tabs can unload their grids. Redis and Valkey show collection sizes and up to 4 KiB per string in previews.
- **Drivers and extensions**. Search Marketplace for database drivers, 19 built-in themes and SQL Essentials completions.
- **Keyboard layouts**. Choose VS Code, DataGrip, DBeaver or Kosh bindings on first launch. Change individual commands in Settings.
- **Grid editing**. Select matching values in the visible column, edit them together and inspect the generated SQL. Updating or deleting rows requires a primary key.
- **Schema diagrams**. Inspect foreign-key links and copy a Graphviz graph from the local catalog.
- **Local integration**. Run `kosh --stdio` to check SQL syntax and list drivers. An optional schema snapshot enables metadata inspection.

---

## Install & Package Registries (`v0.6.5`)

All official binaries and source archives are verified via [`SHA256SUMS.txt`](https://github.com/koshdb/kosh/releases/download/v0.6.5/SHA256SUMS.txt) and [`https://kosh.cc.cd/release-manifest.json`](https://kosh.cc.cd/release-manifest.json).

| Platform | Registry / Channel | Package ID | Status | Install / Build Command | Links |
| --- | --- | --- | --- | --- | --- |
| **macOS** | **Homebrew Cask Tap** | `koshdb/tap/kosh` | **Live** | `brew install --cask koshdb/tap/kosh` | [koshdb/homebrew-tap](https://github.com/koshdb/homebrew-tap) · [Casks/kosh.rb](packaging/macos/kosh.rb) |
| **macOS** | **Universal DMG / PKG / tar.gz** | `Kosh.app` | **Live** | Open `Kosh-0.6.5-universal.dmg` or `Kosh-0.6.5-universal.pkg` | [GitHub Releases](https://github.com/koshdb/kosh/releases/tag/v0.6.5) |
| **Windows** | **Scoop Bucket** | `koshdb/kosh` | **Live** | `scoop bucket add koshdb https://github.com/koshdb/scoop-bucket && scoop install kosh` | [koshdb/scoop-bucket](https://github.com/koshdb/scoop-bucket) · [kosh.json](packaging/windows/scoop/kosh.json) |
| **Windows** | **Chocolatey** | `kosh` | [Check version](https://community.chocolatey.org/packages/kosh/0.6.5) | `choco install kosh` | [chocolatey.org/packages/kosh](https://community.chocolatey.org/packages/kosh) · [nuspec](packaging/windows/chocolatey/kosh.nuspec) |
| **Windows** | **WinGet** | `cd.cc.kosh.Kosh` | Submission pending | Use the MSI until the listing is approved. | [`microsoft/winget-pkgs#508348`](https://github.com/microsoft/winget-pkgs/pull/508348) · [Manifests](packaging/windows/winget/) |
| **Windows** | **MSI / NSIS / ZIP / MSIX** | `cd.cc.kosh.Kosh` | **Live** | Run `Kosh-0.6.5-x86_64.msi` or `Kosh-0.6.5-aarch64.msi`. MSIX packages are unsigned. | [MSIX Manifest](packaging/windows/msix/AppxManifest.xml) · [Releases](https://github.com/koshdb/kosh/releases/tag/v0.6.5) |
| **Linux** | **Debian / Ubuntu (`.deb`)** | `kosh` | **Live** | `curl -fsSLO https://github.com/koshdb/kosh/releases/download/v0.6.5/Kosh-0.6.5-amd64.deb && sudo apt install ./Kosh-0.6.5-amd64.deb` | [Releases (`amd64` / `arm64`)](https://github.com/koshdb/kosh/releases/tag/v0.6.5) |
| **Linux** | **Fedora / RHEL (`.rpm`)** | `kosh` | **Live** | `curl -fsSLO https://github.com/koshdb/kosh/releases/download/v0.6.5/Kosh-0.6.5-x86_64.rpm && sudo dnf install ./Kosh-0.6.5-x86_64.rpm` | [RPM Spec](packaging/linux/rpm/kosh.spec) · [Releases](https://github.com/koshdb/kosh/releases/tag/v0.6.5) |
| **Linux** | **Nix Flake** | `github:koshdb/kosh` | Source build | `nix run github:koshdb/kosh/v0.6.5` | [`flake.nix`](flake.nix) |
| **Linux** | **AppImage / AppImageHub** | `Kosh.AppImage` | Direct download · listing merged | `chmod +x Kosh-0.6.5-x86_64.AppImage && ./Kosh-0.6.5-x86_64.AppImage` | [`appimage.github.io#13787`](https://github.com/AppImage/appimage.github.io/pull/13787) · [Script](packaging/linux/appimage/build_appimage.sh) |
| **Linux** | **Arch Linux** | `kosh` / `kosh-bin` | Local recipes | `cd packaging/linux/arch/kosh-bin && makepkg -si` | [`packaging/linux/arch/`](packaging/linux/arch/) |
| **Linux** | **Flatpak / Flathub** | `cd.cc.kosh.Kosh` | Standalone download | `flatpak install --user ./Kosh-0.6.5-x86_64.flatpak` (also available for ARM64) | [`flathub#11653` Archive](https://github.com/flathub/flathub/pull/11653) · [Manifest](packaging/linux/flatpak/cd.cc.kosh.Kosh.yml) |
| **Linux** | **Snapcraft** | `kosh` | Local recipe | `snapcraft pack` *(from `packaging/linux/snap/`)* | [`snapcraft.yaml`](packaging/linux/snap/snapcraft.yaml) |
| **All OS** | **Cargo (From Source)** | `desktop-application` | SQLite source build | `cargo install --git https://github.com/koshdb/kosh --tag v0.6.5 desktop-application --locked` | [Cargo.toml](Cargo.toml) |

> **Checksum Verification**: Run `shasum -a 256 <file>` (macOS/Linux) or `Get-FileHash .\<file> -Algorithm SHA256` (Windows) and compare against [`SHA256SUMS.txt`](https://github.com/koshdb/kosh/releases/download/v0.6.5/SHA256SUMS.txt).

---

## Supported Database Engines & Type Codecs

Kosh supports 11 database backends, read-only RabbitMQ, Jenkins and Kubernetes connections, and [S3 browsing](https://github.com/koshdb/kosh/blob/main/docs/wiki/Database-Drivers.md#browse-s3-objects) through [native drivers](crates/database-drivers/Cargo.toml). The [driver catalog](https://kosh.cc.cd/drivers/) lists the engine families and their permissions.

| Engine | Driver Crate | Spatial, Nested & Complex Types Decoded | Schema Explorer Structure |
| --- | --- | --- | --- |
| **PostgreSQL** | `tokio-postgres` + `tokio-postgres-rustls` | PostGIS `geometry`/`geography` EWKB -> WKT, `point`/`line`/`lseg`/`box`/`path`/`polygon`/`circle`, `numeric`, `inet`/`cidr`, `macaddr`/`macaddr8`, `time`/`timetz`/`interval`, `bit`/`varbit`, `ltree`, `hstore`, `tsvector`, `pg_vector`, multi-dim arrays, ranges, multiranges, composites, enums, domains | Schemas -> Tables, Views, Mat Views, Functions, Triggers, Sequences, Types, Extensions |
| **MySQL** | `mysql_async` | `GEOMETRY`/`POINT`/`POLYGON` (`[4-byte LE SRID][WKB]` -> WKT), `JSON`, `BIT`, `DECIMAL`, `DATE`/`DATETIME`/`TIME` | Databases -> Tables, Views, Routines, Triggers, Events |
| **MariaDB** | `mysql_async` | MySQL wire compatibility plus MariaDB sequences, routines, spatial, JSON & decimal types | Databases -> Tables, Views, Sequences, Routines, Triggers, Events |
| **SQLite** | `rusqlite` (bundled) | Dynamic affinities, auto-detected JSON objects/arrays, spatial WKB blobs | Schemas (`main`/attached) -> Tables, Views, Indexes, Triggers |
| **libSQL / Turso** | `libsql` | Local file & remote HRANA TLS, SQLite types, JSON & spatial WKB blobs | Schemas -> Tables, Views, Indexes |
| **DuckDB** | `duckdb` (bundled) | `GEOMETRY` WKB -> WKT, `TIMESTAMP`, `DATE32`, `TIME64`, `INTERVAL`, `ENUM`, `LIST`, `ARRAY`, `STRUCT`, `MAP`, `UNION`, JSON, Parquet/CSV/JSON scanning | Catalogs / Schemas -> Tables, Views, Sequences |
| **MongoDB** | `mongodb` | BSON inference (`ObjectId`, `Decimal128`, RFC3339 `DateTime`, `Timestamp`, Binary UUID, `RegExp`, nested `Document`/`Array`), relaxed JS/mongosh `.find()` / `.aggregate()` & `$jsonSchema` DDL | Databases -> Collections, Views, Indexes |
| **Redis** | `redis` | Inline command execution, keyspace prefix grouping, structured JSON/scalar rendering | Keyspaces (`db0..`) -> Keys |
| **Valkey** | `redis` | Linux Foundation Valkey wire & TLS keyspace/command compatibility | Keyspaces (`db0..`) -> Keys |
| **ClickHouse** | `clickhouse` | `Int64`/`UInt64`/`Int128`, `UUID`, `Date`/`DateTime`, `Point`, `Array`, `Map`, `Tuple` | Databases -> Tables (MergeTree/Memory) & Views |
| **Amazon S3** | `rusty-s3` | Read-only folders, text, images, PDF, audio and video | Bucket → folders and objects |
| **RabbitMQ** | Management HTTP API | Read-only queues and exchanges | Virtual host → collections |
| **Jenkins** | Remote Access API | Read-only jobs and queue | Server → collections |
| **Kubernetes** | Kubernetes API | Read-only pods, services, deployments, stateful sets and jobs | Namespace → resources |
| **SQL Server (MSSQL)** | `tiberius` | `UNIQUEIDENTIFIER`, `XML`, `NUMERIC`, `DATE`/`TIME`/`DATETIME`/`DATETIME2`/`DATETIMEOFFSET`, `[MS-SSCLRT]` spatial UDT (`geometry`/`geography`) | Databases -> Schemas -> Tables, Views, Routines |

---

## Essential Keyboard Shortcuts

All defaults use lowercase keys with modifiers and can be rebound live in **UI & Theme Studio -> Shortcuts** (`Mod` = `Cmd` on macOS, `Ctrl` on Windows/Linux):

| Action | Shortcut | Action | Shortcut |
| --- | --- | --- | --- |
| Search Everywhere | `Mod+k` | Execute at Cursor / Selection | `Mod+Enter` |
| Quick Open (Tables / Files / Tabs) | `Mod+p` | Execute Entire Script | `Mod+Shift+Enter` |
| Switch Dock Panel Tabs | `Mod+Shift+p` | Explain Execution Plan | `Mod+Shift+e` |
| Find / Filter Active Panel | `Mod+f` | Format SQL / JSON | `Mod+Shift+f` |
| New Database Connection | `Mod+Shift+o` | Save Query / Save As | `Mod+s` / `Mod+Shift+s` |
| UI & Theme Studio | `Mod+,` | Edit Active Cell | `F2` |
| Micro-Tools & Rhai Console | `Mod+Shift+m` | Jump FK Relation (`IN (...)`) | `F4`, `Mod+g`, or `Mod+Click` |
| Transpose Grid (`Rows <-> Columns`) | `Mod+Shift+t` | Column Jumper / Top `WHERE` Bar | `Mod+Shift+l` / `Mod+Shift+w` |
| Copy Selection (TSV / SQL INSERT) | `Mod+c` / `Mod+Shift+c` | Refresh Active Grid / Explorer | `Mod+r` |
| Toggle Left / Bottom / Right Docks | `Mod+b` / `Mod+j` / `Mod+Shift+b` | UI Zoom Scale (+ / - / Reset) | `Mod+=` / `Mod+-` / `Mod+0` |

Full shortcut list: [`docs/wiki/Keyboard-Shortcuts.md`](https://github.com/koshdb/kosh/blob/main/docs/wiki/Keyboard-Shortcuts.md).

---

## Architecture & Repository Layout

```mermaid
flowchart LR
    subgraph App["Desktop IDE Layer"]
        UI["crates/user-interface (components + assets) — Customized GPUI Kit + SQL/JSON"]
        IDE["crates/desktop-application (kosh binary) — Workspace, DataGrid, Modals, Auto-Updater"]
        UI --> IDE
    end

    subgraph Engine["Core & Data Layer"]
        CORE["crates/database-domain — Value, GridData, GridSelection, StagedChanges, DDL"]
        EXT["crates/extension-runtime — Pure-Rust Rhai VM, 19 Themes, Snippets, Prefs"]
        DRV["crates/database-drivers — 11 database engines, S3, service drivers & ConnectionManager (rustls)"]
        SDK["crates/driver-plugin-sdk — JSON-RPC 2.0 Stdio ExternalDriver SDK"]
    end

    IDE --> CORE
    IDE --> EXT
    IDE --> DRV
    DRV --> CORE
    DRV --> SDK
    EXT --> CORE
```

| Path | Responsibility |
| --- | --- |
| [`crates/user-interface/components`](crates/user-interface/components) & [`assets`](crates/user-interface/assets) | Custom GPUI component library (split/dock panel compositor, flared tab bars, adaptive controls, overlay scrollbars, SQL AST highlighting, SVG icons, bundled IBM Plex Sans & Lilex fonts). |
| [`crates/database-domain`](crates/database-domain) | Compact `Value`/`GridData` representation, multi-cell selection, transactional `StagedChanges` SQL generator, DDL templates, `sqlparser` intelligence. |
| [`crates/database-drivers`](crates/database-drivers) | 11 database engines, S3, RabbitMQ, Jenkins and Kubernetes (`rustls`, strict timeouts, bounded pools) + shared OGC WKB/EWKB/WKT & complex type codecs + external JSON-RPC driver bridge. |
| [`crates/driver-plugin-sdk`](crates/driver-plugin-sdk) | Out-of-process JSON-RPC 2.0 stdio SDK (`ExternalDriver` trait + `serve_stdio`) and example plugin (`examples/community_driver.rs`). |
| [`crates/extension-runtime`](crates/extension-runtime) | Sandboxed pure-Rust **Rhai** engine (`100,000` ops cap), `extension.toml` manifest loader, 19 built-in themes, custom snippet packs, keymaps, and user preferences. |
| [`crates/desktop-application`](crates/desktop-application) | Main `kosh` binary: Explorer, lazy SQL Console (`console_tabs.json`), Data Grid & Inspector, UI & Theme Studio, encrypted `credentials.vault`, Auto-Updater, and Diagnostics. |
| [`packaging/`](packaging) & [`scripts/`](scripts) | Native macOS/Windows/Linux manifests, offline Flatpak (`cargo-sources.json`), Arch AUR, Nix [`flake.nix`](flake.nix), [`Packager.toml`](Packager.toml), and `update_registry_manifests.py`. |
| [`.github/workflows/`](.github/workflows) | Cross-platform CI (`ci.yml`), automated multi-arch release builders (`release.yml`), and offline Flatpak CI verification (`flatpak-verify.yml`). |

---

## Dev Mode: Prerequisites, Build & Run

- **Toolchain**: Stable Rust + Cargo via [rustup.rs](https://rustup.rs) (tested with Rust `1.94+`).
- **OS Build Dependencies**:
  - **macOS**: Xcode Command Line Tools (`xcode-select --install`). *Uses GPUI `runtime_shaders`; full Xcode Metal Toolchain download is not required.*
  - **Windows**: Visual Studio Build Tools (MSVC C++ + Windows SDK) + CMake.
  - **Linux (Debian/Ubuntu)**:
    ```bash
    sudo apt-get update && sudo apt-get install -y \
      libfontconfig1-dev libfreetype6-dev libx11-dev libxcb1-dev \
      libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev cmake clang
    ```

```bash
# 1. Check all crates, tests, and driver SDK examples
make check                      # cargo check --workspace --tests --examples

# 2. Run strict lints and workspace test suite
cargo clippy --locked --workspace --all-targets -- -D warnings
make test                       # cargo test --workspace

# 3. Launch in Dev Mode
make run                        # cargo run -p desktop-application

# 4. Build optimized Release binary (outputs target/release/kosh)
make build-release              # cargo build --release -p desktop-application

# 5. Optional: check pure-Rust network drivers only (excludes C/C++ SQLite/DuckDB)
cargo check -p database-drivers --no-default-features --features pure-rust
```

---

## Local Packaging & Release Automation

Every git tag `vX.Y.Z` triggers [`.github/workflows/release.yml`](.github/workflows/release.yml) across macOS Universal (`macos-15`), Windows x64 and ARM64 (MSI, MSIX and ZIP for both architectures, NSIS and Chocolatey for x64), and Linux `x86_64` & `aarch64` (`ubuntu-22.04` / `ubuntu-22.04-arm` targeting `glibc 2.35+`). You can also build any package locally:

- **macOS**: `make bundle-macos-universal` *(outputs Universal `.app`, `.dmg`, `.pkg`, and `.tar.gz` under `dist/macos/`)*
- **Windows**:
  ```powershell
  wix build packaging\windows\wix\main.wxs -d TargetDir="target\release" -arch x64 -o dist\windows\Kosh-0.6.5-x86_64.msi
  makensis packaging\windows\nsis\installer.nsi
  ```
- **Linux**:
  - `.deb`: `cargo install cargo-deb && cargo deb -p desktop-application`
  - `.rpm`: `cargo install cargo-generate-rpm && cargo build --release -p desktop-application && cargo generate-rpm -p crates/desktop-application`
  - `.AppImage`: `make bundle-appimage` *(see [`packaging/linux/appimage/build_appimage.sh`](packaging/linux/appimage/build_appimage.sh))*
  - Offline Flatpak: `flatpak-builder --user --install --force-clean build-dir packaging/linux/flatpak/cd.cc.kosh.Kosh.yml`
  - Arch AUR (`kosh` / `kosh-bin`): `cd packaging/linux/arch && makepkg -si`

More details: [`docs/wiki/Package-Registries.md`](https://github.com/koshdb/kosh/blob/main/docs/wiki/Package-Registries.md) & [`docs/wiki/Packaging-and-Signing.md`](https://github.com/koshdb/kosh/blob/main/docs/wiki/Packaging-and-Signing.md).

---

## Security, Configuration & Extending Kosh

- **Config & Vault Location**: Stored per OS under `cd.cc.kosh.Kosh` (`~/Library/Application Support/cd.cc.kosh.Kosh` on macOS, `%APPDATA%\cd.cc.kosh.Kosh` on Windows, `~/.config/cd.cc.kosh.Kosh` on Linux):
  - `credentials.vault` + `0o600` `vault.key`: **SHA-256-CTR + HMAC-SHA256** authenticated credential storage (never plaintext JSON).
  - `console_tabs.json`, `saved_queries.json`, `history.json`, `workspace_layout.json`, `preferences.json`: Crash-safe workspace & query persistence.
  - `diagnostics/`: Scrubbed panic/fault logs ready for 1-click GitHub reporting.
- **Extend with Pure-Rust Rhai (`init.rhai`)**: Edit live inside **Extensions -> PURE-RUST RHAI CONSOLE** or under `<config_dir>/extensions/<my-ext>/`:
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
- **Community Database Plugins (`driver-plugin-sdk`)**: Implement `driver_plugin_sdk::ExternalDriver` (`serve_stdio`) in Rust (see [`community_driver.rs`](crates/driver-plugin-sdk/examples/community_driver.rs)) and register the executable under `[driver]` in `extension.toml`.
