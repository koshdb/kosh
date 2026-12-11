# Contributing to Kosh

Thank you for your interest in contributing to **Kosh**! Community bug reports, pull requests, driver adapters, theme packs, and documentation improvements are welcome.

## Development Prerequisites

- **Rust**: stable toolchain (`rustup toolchain install stable`) with Edition 2024 support.
- **macOS**: Xcode Command Line Tools (`xcode-select --install`).
- **Windows**: Visual Studio Build Tools (MSVC C++ + Windows SDK) + CMake.
- **Linux**: `pkg-config`, `cmake`, `clang`, `libfontconfig1-dev`, `libfreetype6-dev`, `libx11-dev`, `libxcb1-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libwayland-dev`, `libvulkan-dev`.

## Quick Start

```bash
# Run full workspace test suite
cargo test --workspace

# Check compilation across all workspace targets
cargo check --workspace --all-targets

# Launch the desktop application
cargo run -p desktop-application
```

## Workspace Layout

- `crates/database-domain`: Core value types, virtual grid model, selection ranges, staged SQL mutation engine, DDL builder, and SQL intelligence.
- `crates/database-drivers`: Native async database drivers (`rustls` TLS) and connection manager.
- `crates/driver-plugin-sdk`: JSON-RPC 2.0 out-of-process external driver SDK.
- `crates/extension-runtime`: Rhai extension sandbox, keymaps, theme specs, and user preferences.
- `crates/ui`: Customized GPUI widget library (`ui-components`) and bundled SVG/font assets (`ui-assets`).
- `crates/desktop-application`: Desktop application entrypoint, dockable panels, data grid, structured viewer, and modals.

## Pull Request Checklist

1. Fork the repository and create a topic branch from `main` (e.g. `fix/grid-navigation` or `feat/duckdb-arrays`).
2. Keep changes scoped and well-tested; add unit tests for new logic or bug fixes.
3. Verify locally:
   - `cargo test --workspace` passes cleanly without errors or new warnings.
   - `cargo check --workspace --all-targets` succeeds.
4. Open a Pull Request targeting `main` and fill out the PR template.

## Reporting Bugs & Feature Requests

Please use the GitHub Issue Templates so reports include OS, database engine/version, and clear reproduction steps.
