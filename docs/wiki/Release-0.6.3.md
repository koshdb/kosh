# Kosh 0.6.3 release checks

These results cover the [0.6.3 source](https://github.com/koshdb/kosh/tree/v0.6.3) and the [release workflow](https://github.com/koshdb/kosh/actions/runs/51361209896). The workload used disposable servers and synthetic data. Memory numbers use decimal MB. They describe the sampled workloads and do not set a runtime limit.

## Connections under pressure

Three separate Linux desktop clients each restored 12 tabs against a million orders. Each client then ran 12 queries. The MySQL server allowed three connections. MariaDB limited the test account to three connections. The two runs used separate servers.

| Observation | MySQL 8.4.13 | MariaDB 11.4.14 |
| --- | ---: | ---: |
| Logins when restoring 36 tabs | 0 | 0 |
| Server sessions for 36 queries | 3 | 3 |
| New login attempts from six rapid retries by a fourth client | 1 | 1 |
| Manual retry after freeing a slot | Passed | Passed |
| Sessions after all clients closed | 0 | 0 |

A second test opened nine profiles for three endpoints. Both saved limit values, one and two, allowed one live profile per endpoint in a single app. The other six profiles were refused locally. Queries on the original sessions still worked. Each app instance makes its own reservations. Three users can still fill a server with a three-connection limit.

After the default two-minute browsing timeout, PostgreSQL, MySQL, MariaDB, Redis and Valkey had no browsing sockets. The transaction and interruption checks confirmed rollback on close where tested and no unexpected writes after interruption. MongoDB used two sockets while active, including its topology monitor, one while idle and zero after disconnect.

## Desktop memory

The Linux x64 release build restored 12 tabs, ran 12 queries and exited in each workspace below. The measurement samples desktop and child process resident memory. Each workspace finished with no open connections.

| Engines | Peak sampled MB | Idle CPU |
| --- | ---: | ---: |
| PostgreSQL, MySQL, Redis | 56.3 | 0.0% |
| MariaDB, Valkey, MongoDB | 58.7 | 0.2% |
| SQLite, local libSQL, DuckDB | 91.8 | 0.2% |
| ClickHouse, libSQL, DuckDB | 95.2 | 0.2% |

Local macOS testing with 12 tabs, five queries, grid edits and three SQLite sessions measured 122.8 MB with a shared worker and 124.5 MB with separate workers. Operating systems measure memory differently. These figures are not directly comparable across platforms.

## Driver and extension coverage

- The server and file tests used one million rows per fixture for MySQL, MariaDB, PostgreSQL, ClickHouse, SQLite, DuckDB, MongoDB, local libSQL and self-hosted remote libSQL. Redis and Valkey each used one million keys. Tests checked paging, query totals, read-only enforcement and session cleanup where applicable.
- SQL Server 2022 passed a separate lifecycle test covering session reuse, disconnect, Unicode data, rollback on close, lock release and recovery after a statement error.
- Signed MinIO tests covered prefix restrictions, continuation tokens, special characters in keys, bounded UTF-8 previews and rejection of writes. The Linux desktop loaded 12 S3 tabs offline, then used one socket per session to list keys and preview text. Hosted AWS S3 and hosted Turso were not tested.
- The component checker compared all 18 pinned source revisions. The Marketplace tests covered the nine optional driver packages, an unavailable download, a partial file, a digest mismatch and concurrent installation. Separate checks covered SQL Essentials, Query Recipes, Kosh Tools and the theme packs.

See the [workbench guide](Workbench.md) for session controls and [driver setup](Database-Drivers.md#browse-s3-objects) for S3 endpoints and permissions.
