# Architecture & Memory Model

Kosh follows a modular workspace design across cleanly separated crates:

1. **`database-domain`**: Compact stack/Arc `Value` enum (`CompactString` inline short text, `Arc<str>` JSON, `Arc<[u8]>` binary), row-major, copy-on-write `GridData`, selection geometry, ACID transactional diff staging (`StagedChanges`), and `sqlparser` intelligence.
2. **`database-drivers`**: Strictly bounded async database sessions using `rustls` (zero OpenSSL C deps). Includes shared spatial WKB/EWKB/WKT & wire binary decoders (`spatial_and_type_codecs.rs`) for database results. The optional [S3 adapter](Database-Drivers.md#browse-s3-objects) serializes requests and drops the HTTP client on idle.
3. **`driver-plugin-sdk`**: Out-of-process JSON-RPC 2.0 stdio SDK so third-party drivers run in isolated OS processes.
4. **`extension-runtime`**: Sandboxed pure-Rust Rhai runtime (`100k` ops cap), dynamic theme catalog (OLED/dark/high-contrast/light), keymap registry, and UI preferences.
5. **`user-interface/assets` & `user-interface/components`**: Embedded SVG/icon kit and GPU-accelerated widgets (dock panels, overlay scrollbars painted over content with zero reserved gutters, customizable splitters, virtual table, markdown & SQL/JSON editors).
6. **`desktop-application`**:
   - **Encrypted Credential Vault (`encrypted_credential_vault.rs`)**: Encrypts secrets locally in `credentials.vault` with SHA-256-CTR + HMAC-SHA256 (Encrypt-then-MAC) backed by an owner-restricted `0o600` 256-bit key in `vault.key`, keeping plain-text JSON profiles and scrubbed diagnostics free of passwords and URIs.
   - **Lazy SQL Console Persistence (`console_tabs.json`)**: Saves open console tabs atomically across restarts & updates while hydrating inactive tabs lazily on demand to keep RAM minimal.
   - **Lazy Font Loading**: Only the active UI & monospace font families are registered with CoreText/FreeType until switched.
   - **Table cache**. Kosh retains up to three first pages with an estimated cell budget of 3 MiB. Cloning a result shares the row buffer until an edit or append. New grids reserve at most 4,096 cells up front. Larger results grow as rows arrive.
   - **Inactive tabs**. Kosh can unload clean background editors and grids while keeping the two most recently used eligible tabs ready. Unsaved SQL, staged edits and in-flight reads are protected. Open results, the renderer and database drivers use memory outside the cache budget.

## Managing server connections

Opening a saved workspace, expanding a cached schema or binding a console does not require a remote login. The first table read or query connects on demand. Choose **Connect / Refresh Schema** in Explorer to request current metadata. The refresh uses the existing session, so it shares transaction state with the console.

Concurrent opens for the same profile share one session. Separate profiles and app instances are independent. A driver can have additional monitoring sockets, particularly MongoDB in a replica set. Hiding a profile or closing a tab leaves the shared session available to other tabs. Finish any transaction and use **Disconnect Session** to close it explicitly.

MySQL, MariaDB and PostgreSQL release browsing connections after two idle minutes by default. In the connection editor, choose 30 seconds, 2 minutes, 5 minutes or Never. Tab to the control and use the arrow keys to change it. The profile field `options.browser_idle_secs` accepts custom seconds as a string up to 86400, with `"0"` disabling idle release. The next read reconnects with the selected database or schema. Concurrent catalog requests share the same refresh. A failed login cancels queued opens for that profile. User SQL, custom filters and batch edits keep the session open until disconnect to protect session state. A server timeout can still interrupt a transaction. If a write loses its connection, check what the server committed before retrying.

## Reproducing the driver checks

The ordinary workspace suite runs offline. The live driver tests use disposable servers on loopback. The MySQL and PostgreSQL fixtures each need a table named `sample` with an integer `id` column and two rows.

| Engine | Port | Fixture |
| --- | --- | --- |
| MySQL | 33789 | Database `kosh`, user `root` |
| PostgreSQL | 54789 | Database `postgres`, user `kosh` |
| ClickHouse | 8431 | HTTP interface, database `default`, user `default`, read access to `system.one` |
| Redis | 63789 | String `preview:large` with 1 million ASCII characters and set `preview:items` with three members |

Run `cargo test -p database-drivers --test session_reuse -- --ignored` and `cargo test -p database-drivers --lib mysql_idle_browser -- --ignored`. The session test checks 32 concurrent opens, three schema refreshes, 24 page requests and a stale handle after disconnect. The idle test uses a shortened timer.

Run `cargo test -p database-drivers --no-default-features --features driver-clickhouse --test clickhouse -- --ignored` for ClickHouse. It checks repeated page reads, 30,000 rows spanning multiple response chunks, the response size limit and a subsequent ping. The separate [desktop package test](Components.md) requires a native driver bundle.
