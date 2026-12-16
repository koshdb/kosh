# Architecture & Memory Model

Kosh follows a modular workspace design across cleanly separated crates:

1. **`database-domain`**: Compact stack/Arc `Value` enum (`CompactString` inline short text, `Arc<str>` JSON, `Arc<[u8]>` binary), columnar `GridData`, selection geometry, ACID transactional diff staging (`StagedChanges`), and `sqlparser` intelligence.
2. **`database-drivers`**: Strictly bounded async database sessions using `rustls` (zero OpenSSL C deps). Includes shared spatial WKB/EWKB/WKT & wire binary decoders (`spatial_and_type_codecs.rs`) across all 11 engines.
3. **`driver-plugin-sdk`**: Out-of-process JSON-RPC 2.0 stdio SDK so third-party drivers run in isolated OS processes.
4. **`extension-runtime`**: Sandboxed pure-Rust Rhai runtime (`100k` ops cap), dynamic theme catalog (OLED/dark/high-contrast/light), keymap registry, and UI preferences.
5. **`user-interface/assets` & `user-interface/components`**: Embedded SVG/icon kit and GPU-accelerated widgets (dock panels, overlay scrollbars painted over content with zero reserved gutters, customizable splitters, virtual table, markdown & SQL/JSON editors).
6. **`desktop-application`**:
   - **Encrypted Credential Vault (`encrypted_credential_vault.rs`)**: Encrypts secrets locally in `credentials.vault` with SHA-256-CTR + HMAC-SHA256 (Encrypt-then-MAC) backed by an owner-restricted `0o600` 256-bit key in `vault.key`, keeping plain-text JSON profiles and scrubbed diagnostics free of passwords and URIs.
   - **Lazy SQL Console Persistence (`console_tabs.json`)**: Saves open console tabs atomically across restarts & updates while hydrating inactive tabs lazily on demand to keep RAM minimal.
   - **Lazy Font Loading**: Only the active UI & monospace font families are registered with CoreText/FreeType until switched.
   - **Bounded Cache**: `table_cache` keeps at most the 8 most recently visited tables for instant re-opening.
