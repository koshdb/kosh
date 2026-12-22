# Contributing to Kosh

For a driver, theme, plugin or third-party registration, start with the [component guide](docs/wiki/Components.md). This repository integrates reviewed revisions and owns the desktop, packaging and workbench.

## Development Prerequisites

- **Rust**: stable toolchain (`rustup toolchain install stable`) with Edition 2024 support.
- **macOS**: Xcode Command Line Tools (`xcode-select --install`).
- **Windows**: Visual Studio Build Tools (MSVC C++ + Windows SDK) + CMake.
- **Linux**: `pkg-config`, `cmake`, `clang`, `libfontconfig1-dev`, `libfreetype6-dev`, `libx11-dev`, `libxcb1-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libwayland-dev`, `libvulkan-dev`.

## Quick Start

```bash
# Run strict Clippy checks (zero warnings enforced)
cargo clippy --workspace --all-targets --locked -- -D warnings

# Run full workspace test suite
cargo test --workspace --locked

# Launch the desktop application
cargo run -p desktop-application
```

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| [`crates/database-domain`](crates/database-domain) | Compact `Value`/`GridData` storage, selection geometry, staged mutation SQL generator, DDL & syntax validation. |
| [`crates/database-drivers`](crates/database-drivers) | Async drivers for PostgreSQL, MySQL, MariaDB, SQLite, libSQL/Turso, DuckDB, MongoDB, Redis, Valkey, ClickHouse, MSSQL (`rustls`), WKB/EWKB spatial & binary codecs, external driver RPC bridge. |
| [`crates/driver-plugin-sdk`](crates/driver-plugin-sdk) | JSON-RPC 2.0 out-of-process stdio driver SDK (`ExternalDriver` trait + `serve_stdio`). |
| [`crates/extension-runtime`](crates/extension-runtime) | Sandboxed pure-Rust Rhai extension VM, keymap registry, dynamic themes, UI preferences. |
| [`crates/user-interface/assets`](crates/user-interface/assets) | Embedded SVG icons, application emblem, and UTF-8 UI/monospace fonts loaded lazily per family. |
| [`crates/user-interface/components`](crates/user-interface/components) | Customized GPU-accelerated GPUI UI components (overlay scrollbars, dockable tabs, splitters, virtual table, markdown & SQL/JSON code editor). |
| [`crates/desktop-application`](crates/desktop-application) | Main native `kosh` application (workspace, Explorer, Data Grid, Inspector, DDL, encrypted vault, auto-updater, diagnostics). |

## Engineering Standards

1. Keep files and symbols cleanly modularized with zero brand hardcoding in generic components (SOLID & ACID persistence principles).
2. Always run `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked` before opening a PR.
3. Add unit tests for new type codecs, SQL translation, UI layout logic, and keybindings.
4. For security vulnerabilities, see [`SECURITY.md`](SECURITY.md) instead of opening public issues.
