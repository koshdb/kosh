# Kosh 0.6.4 release checks

[Download 0.6.4](https://github.com/koshdb/kosh/releases/tag/v0.6.4) · [Source](https://github.com/koshdb/kosh/tree/v0.6.4) · [Installer checks](https://github.com/koshdb/kosh/actions/runs/52376221768) · [Desktop tests](https://github.com/koshdb/kosh/actions/runs/52300128125)

## Upgrading

The standard installer includes SQLite. When opening a MySQL or MariaDB profile, approve the shared driver download. The package must match the desktop version, operating system and processor. See the [workbench guide](Workbench.md) for offline installation and the [shortcuts](Keyboard-Shortcuts.md) for the new sidebar, combined view and S3 browser.

## Sessions under load

Three Linux clients each restored 12 tabs without logging in. Each ran 12 queries against one million synthetic orders. MySQL allowed three connections on the server. MariaDB allowed three per account. Each application kept one session, and both servers returned to zero test sessions after disconnect.

While the server was full, six manual attempts from a fourth client caused one login attempt. After a slot became available and the 15-second cooldown expired, a manual retry succeeded. An idle browsing connection also released its slot and resumed on demand. No query was replayed automatically.

The reservation applies to one application process and a normalized endpoint. Different host aliases and separate processes can use additional connections. MongoDB can open a separate monitoring socket. Filters, writes and custom SQL can keep a session open. Use [Sessions](Workbench.md#control-server-load) to see the current state.

## Memory on the release runners

Each run restored 12 tabs across three SQLite profiles. The figures show peak memory in decimal MB for these workloads. They do not impose a runtime cap.

| Platform | Built-in SQLite | Dedicated workers |
| --- | ---: | ---: |
| Windows x64 | 71.5 | 121.2 |
| Windows Arm64 | 74.5 | 132.3 |
| Linux x86-64 | 40.8 | 79.7 |
| Linux Arm64 | 36.3 | 75.4 |
| macOS universal on Apple silicon | 90.8 | 116.5 |

Windows and macOS sampled the desktop and its workers during five queries and grid edits. Linux ran four queries and used the larger of sampled combined resident memory and the desktop high-water mark. Results vary with the platform, data and extensions. A separate local Apple silicon run reached 114.0 MB with built-in SQLite and 151.5 MB with dedicated workers.

## Driver and package checks

Each platform ran 14 marketplace tests and checked the installed driver lifecycle. The six driver indexes identify 54 binaries. The [checksums](https://github.com/koshdb/kosh/releases/download/v0.6.4/SHA256SUMS.txt) cover all 85 files. The editor integration test checked driver discovery, package listings, SQL syntax, rejection of SQL execution and shutdown on macOS across desktop versions 0.6.1 through 0.6.4.

Database tests used disposable instances of SQL Server 2022 Developer, MySQL, MariaDB, PostgreSQL, ClickHouse, MongoDB, Redis and Valkey. A separate libSQL server on the test machine handled token authentication and TLS over a network connection. Local SQLite, DuckDB and libSQL checks covered reads, writes and shutdown. The [S3 browser](Database-Drivers.md#files-panel) used an isolated test endpoint for folders, pagination, text and ranged reads. The tests excluded hosted Turso and live AWS buckets.
