# Workbench

[Download Kosh](https://kosh.cc.cd/download) · [Driver catalog](https://kosh.cc.cd/drivers/) · [Extensions and themes](https://kosh.cc.cd/extensions/)

## Choose a workspace

The Table workspace opens tables in the results dock. Use the left bar to switch between Explorer, Projects and Extensions. Select the active icon again to collapse its sidebar. Drag the divider to resize the sidebar. SQL, History, Inspector, DDL, SQL Diff, Plan, Tools and Settings stay docked. Hover the six dots at the upper left of a panel to see its name. Click the grip or press **Shift+F10** to select a panel, maximize it or minimize it to the shelf. Drag the grip toward an edge to split the workspace or to the middle of a panel to group them. To keep the traditional tab bars, select **Compact tabs** or **Full Header** in **Settings → Panel controls**.

**Pop out into new window** moves the live panel to a separate, resizable window. Use the grip menu or **Mod+Alt+O**. Drag the window to another display. Queries, staged edits and connections stay in the same workspace. Opening that panel again brings its window forward.

Use **Dock back**, **Mod+Alt+O**, **Mod+W** or the window close control to return to the original group. If the group no longer exists, Kosh returns the panel to the same edge. For a different destination, open the arrow beside **Dock back** or use **Move panel** in a docked panel’s menu. Choose left, right, bottom or center. Keep at least one panel in the center.

Quick Open lists separate windows and their **Dock … back** commands. A layout preset closes separate windows and applies the new layout. If you quit with a panel still detached, use **Restore** after restarting. Kosh saves its location without reopening windows on a missing display.

Minimizing the last panel on an edge gives its space back to the work area. **Mod+3** brings Explorer back. **Mod+B** toggles the sidebar. **Mod+Shift+B** toggles the right dock, where new Table layouts keep Inspector and DDL. Saved layouts keep their existing panel positions.

When the shelf is set to **Auto**, minimized panels and tabs appear under **Restore** in the left bar. If the left bar is off, a shelf appears when you minimize something. You can also use **Quick Open** and search for “Restore” followed by a panel or tab name. Selecting a different panel while maximized brings back the split when needed.

With **Corner grip**, a single document has no tab row. Open another document to see the tab strip. Use **Ctrl+Tab** and **Ctrl+Shift+Tab** in the editor or grid to cycle through visible documents. In a split view the editor and table share one strip.

Use the **×** on a document or **Mod+W** to close it. The last document stays open. Closing a tab with a draft or staged grid changes asks before discarding them. Press **Esc** to keep editing. Closing a tab does not undo database writes.

Select the table name next to **WHERE**, the **SQL** icon in the left bar, or **… → Open SQL editor** for the editor and full grid toolbar. Choose **Table** in the editor to switch back. **… → Refresh current page** reruns the applied filter at the same offset. Switching views shares the same result and session. To keep the editor and grid visible together, choose a split layout in Settings. **Open Tables in Table View** controls new table tabs. **Show Activity Bar** is independent of the panel shelf. Existing dock layouts and per-tab choices are restored on launch.

Type a condition such as `id > 900000` in **WHERE** and press Enter. Click a column header to cycle between ascending, descending and unsorted results. Click the displayed row range and enter a row number to jump within filtered results. The first result is row 1. Use **…** for page size, recent filters, scrolling or the full grid toolbar. Large offsets can take time on the server. Use an indexed filter to narrow the range first.

Restoring a tab does not run SQL or contact the database. Choose **Load rows** to reload a saved table. Review pending changes before switching filters or pages.

### Combined view and sidebar

Table view stays the default. Press **Mod+4** to open SQL above the current result. Drag the divider to resize the editor. The clock opens query history. Use **Mod+Enter** in the editor to run a selection or the statement at the cursor. Focus the table to refresh the current filter. **Mod+8** restores the table view. Switching presentations preserves staged edits and uses the same session. Restoring a layout never runs the saved query.

**Mod+6** opens Projects. Type a name and press Enter to create a project. Select a project to filter Explorer, then open Projects again to assign or remove individual connections. Each connection belongs to at most one folder. In Quick Open, type “Switch to” and a project name or “Show all connections”. To move a connection, activate it first and search for “Move”. Quick Open offers this action only for the active, non-hidden connection. Kosh selects a recently used matching tab when possible. Open documents keep their original connection, including when the selected project has no tabs.

**Mod+7** focuses the package search. Choose All, Installed or Available and narrow the list by package type. Press Enter to open the selected details in the work area. From there use **/** to search again, **1**, **2** and **3** to change the filter, or **F** to install a matching file. The minus button hides the sidebar. Select the same activity icon to bring it back. View changes do not run hidden SQL.

**Mod+9** focuses the activity menu. Use Left and Right to switch activities, Up and Down to select a command and Enter to open it. Under **Focus and navigation** you can hide individual icons or the entire bar. Hiding an icon keeps the extension enabled. In **Installed**, open a package to disable it or turn it back on.

See [S3 folders and media](Database-Drivers.md#files-panel) for **Mod+5**.

## Start with a connection

Kosh includes SQLite. If you are upgrading from 0.6.3, install the shared MySQL and MariaDB driver when prompted. Open **New Connection** to add a profile. The first request for an optional driver shows the download size and asks for consent. Cancelling leaves the saved profile disconnected. Driver packages run as native programs with the same operating system permissions as Kosh. They receive the selected profile over a private pipe. Treat this as a grant of access to the database and the local account.

### Control server load

**Save offline** stores a profile without downloading a driver or making a connection. Use Shift + Enter from a profile field, or Tab to the button and press Enter. Editing an open profile closes the old session on save. Finish transactions first.

After MySQL reports that the server or account has reached its connection limit, the desktop waits 15 seconds before allowing a new login to that endpoint. Account limits affect only the matching username. Wait until a slot is free and connect again. The desktop does not automatically replay SQL.

Select **Sessions** on the status bar, run **Manage connection sessions** in the command palette or press Cmd + Option + C on macOS and Ctrl + Alt + C elsewhere. Open profiles come first. Press R to refresh the snapshot without sending a database query. Use the arrow keys and Enter to edit a profile, connect or disconnect all its tabs. Disconnect asks for confirmation and keeps your SQL text.

Commit or roll back pending edits before disconnecting. Cancelling the prompt keeps the session and transaction open. Confirming stops new work on that session and waits for the driver to close. Check the result of any in-flight writes before trying again. Running a query after disconnect opens a fresh session. Other profiles stay connected.

| State | What it means |
| --- | --- |
| Offline | No session for this profile |
| Connecting | A driver is preparing or logging in |
| Disconnecting | The driver is finishing active work and releasing this profile’s slot |
| Session open | A driver session exists. This does not check the server. |
| Browsing | A connection is open for browsing |
| Idle · Socket released | A new request reconnects on demand |
| Kept open for commands | Disconnect explicitly when finished with commands or transactions |
| Busy | The driver is handling another operation |
| Unavailable | Check the server and driver before reconnecting |

Kosh reserves **one session per address** in a running instance. All tabs on a profile share its session. A second profile using the same host and port must wait until you disconnect the first, even if it specifies another user or database. Older two-session settings no longer override this rule. Login, idle release and disconnect all keep the slot reserved until the profile closes.

If MySQL rejects a login because the server is full (1040), Kosh pauses new logins to that address for 15 seconds. An account limit (1203 or 1226 for max_user_connections) pauses only that account. Open sessions remain available. Retry manually when a slot is free. After a connection loss, check whether your last statement took effect before running it again.

Three people running Kosh can still use three connections. A shared account or a busy application server can exhaust its quota even when each person uses just one. Compare active sessions, the account quota and the server connection limit with your database administrator.

MongoDB also uses a monitoring socket. The count measures reserved profiles. DNS aliases, additional replica members, HTTP transport pools, separate app instances and third-party drivers can have their own sockets. SQLite, DuckDB and local libSQL reserve one slot per configured file path. Private in-memory databases are independent.

### Credentials and transport

Use **Parse URI** or press Enter in the URI field to fill the connection form. A saved URI takes precedence over a manually entered host and port. Clear the URI to use individual fields. Changing database engines clears the URI, password, file path and driver options. Masked fields accept paste and block copy and cut.

MySQL, MariaDB, PostgreSQL, Redis, Valkey, MongoDB, ClickHouse, SQL Server, S3 and remote libSQL release idle browsing connections after two minutes. Tab to **Release idle browsing connections after** and use the arrow keys to select 30 seconds, 2 minutes, 5 minutes or Never. Browsing reconnects on demand. Custom SQL, SQL filters, edits and Redis or Valkey console commands keep a session open to preserve temporary tables, transactions and other session state. Key previews with a MATCH pattern can still release their socket.

Local and development SQLite profiles normally run in the desktop process. Each profile has its own connection. Select **Dedicated** under **SQLite process** for an isolated worker, for example when using `ATTACH`. Staging, production and URI profiles always use separate workers. A worker failure ends its session. Kosh never replays queries after a crash. Local and remote libSQL profiles use the optional libSQL package.

**SQL Console Query Cap** in Settings controls the number of rows in a query preview. For a plain table read such as `SELECT * FROM orders`, MySQL, MariaDB, PostgreSQL and remote libSQL request one extra row to check for more data. Kosh keeps the original text in the editor and history. For joins, filters, locking reads and expressions, add your own `LIMIT` when you want to bound server output. A small result can still require a full scan or sort.

ClickHouse applies the cap to the final result. DuckDB limits query results before building the grid and starts with one execution thread. Use `SET threads = 4` in a writable DuckDB session for more parallelism. Large sorts and aggregates can require extra memory or temporary disk space.

For remote connections choose **Require** or **Verify Full**. Both require a trusted server certificate in the built-in network drivers. A server using an untrusted certificate can stop connecting after this update. Configure a certificate trusted by the driver. **Prefer** is engine-specific and can use plaintext. PostgreSQL can proceed without encryption if the server explicitly declines TLS in Prefer mode. A failed handshake or login ends the attempt. Local files have no network transport.

Kosh stores complete connection URIs, remote file URLs, passwords and recognized secret options in `credentials.vault`. Connection names, hosts, database names, usernames and local paths can appear in `connections.json`. Protect the configuration directory and back up `connections.json`, `credentials.vault` and `vault.key` together. Anyone who can read the vault and key can recover credentials. If Kosh reports an unreadable profile store, check permissions or restore the matching files before restarting. A failed save leaves the edit form open and the existing session connected.

### Install a driver offline

The standard build accepts only a release asset whose length and SHA-256 digest match the target-specific index embedded at build time. It checks the file before opening a new profile session. The website catalog does not authorize executable code. To install offline, copy the matching file from the [driver catalog](https://kosh.cc.cd/drivers/) to the target machine. Use **Mod+7**, open the driver and press **F** to choose the file. The release index is named `kosh-drivers-<version>-<target>.json`. Each desktop version pins its own driver builds. Updating Kosh can therefore require another download.

| Driver package | Engines |
| --- | --- |
| Included | SQLite |
| mysql | MySQL, MariaDB |
| postgresql | PostgreSQL |
| libsql | libSQL and Turso |
| duckdb | DuckDB |
| mongodb | MongoDB |
| redis | Redis, Valkey |
| clickhouse | ClickHouse |
| sqlserver | SQL Server |
| s3 | [Amazon S3 and compatible endpoints](Database-Drivers.md#browse-s3-objects) |
| rabbitmq | [RabbitMQ queues and exchanges](Database-Drivers.md#read-only-service-drivers) |
| jenkins | [Jenkins jobs and build queue](Database-Drivers.md#read-only-service-drivers) |
| kubernetes | [Kubernetes namespace resources](Database-Drivers.md#read-only-service-drivers) |

Source builds without an index can still use the included SQLite driver. Use `cargo build --release --locked -p desktop-application --features bundled` for an offline build with all engines. The source-based Arch, RPM, Nix and Flatpak recipes opt into this mode.

## Keyboard and mouse

Press **Mod+Shift+Y** to select interface text, then **Tab** or **Shift+Tab** to cycle through visible labels. You can also drag over a label to select its text. On buttons, tabs and grid values, hold **Alt** (**Option** on macOS) while dragging to select text without activating the control. With the same modifier, click once for the whole label or twice for a word. Use **Shift+Left/Right** to adjust the selection, **Mod+A** for the full label, **Mod+C** to copy and **Esc** to clear. Kosh copies plain text, preserving spaces and explicit line breaks. Password fields stay protected.

When a panel is too narrow for its contents, scroll sideways with a trackpad or use the horizontal scrollbar along the bottom. Code editors have their own horizontal scrollbars for long lines.

In SQL, DDL, JSON and script editors, **Alt+Up/Down** moves the current line or selected lines. **Mod+D** duplicates the line or the selected text and **Mod+/** toggles line comments. Change the bindings in **Settings → Shortcuts**. Use **Mod+Z** to undo a command. Typing an opening bracket can add its matching closer. Enter between brackets indents a new line. Select text and type a bracket or quote to wrap it. Pasting and running a query do not insert bracket pairs.

The default shortcuts Mod+4 through Mod+9 now open workbench views. To restore numbered tab selection, clear or reassign those bindings in Settings. Mod means Command on macOS and Control on Linux and Windows.

In **Settings → Fonts**, filter by family, then choose **Preview** to see a SQL sample without changing preferences. Apply a family to the interface or choose a monospaced family for the editor. Only selected and previewed fonts are registered for the session.

Use **Mod+1** to focus the SQL editor, then **Ctrl+Tab** or **Ctrl+Shift+Tab** to change tabs. The editor in the new tab keeps keyboard focus. By default the text cursor stays visible without a timer. To enable blinking, open **Focus, Cursor & Explorer** in settings and turn on **Blink text cursor**.

Mod means Command on macOS and Control on Windows and Linux. First launch offers VS Code, DataGrip, DBeaver and Kosh layouts. Each preset changes a subset of bindings. Settings → Shortcuts lets you record individual overrides. Switching presets retains bindings that differ from the previous preset.

| Command | Default | Mouse |
| --- | --- | --- |
| Marketplace | Mod+Alt+M | Puzzle icon |
| Choose keyboard layout | Mod+Alt+K | Search for “Choose keyboard layout” |
| Edit bindings | Mod+Shift+/ | Info icon |
| Schema diagram | Mod+Alt+D | Map icon |
| Quick Open | Mod+P | Search loaded tables and open tabs from the title bar |
| Select matching values | Mod+Alt+A | Right-click a cell → Select Matching Values in Column |
| Edit selection | F2 | Right-click → Edit Cell In Place |
| Review staged changes | Mod+S with grid focus | Commit in the grid |
| Undo a staged edit | Mod+Z with grid focus | Undo in the grid |

In Marketplace, D opens drivers, E opens extensions, T opens themes and R opens the source registry. Use arrows, Page Up, Page Down, Home, End and Enter to choose an entry. Escape closes the panel. SQL Essentials adds `sample_rows`, `duplicate_keys` and `group_counts` completions. Change the example identifiers before execution. The extension can be disabled from the same panel.

GitHub imports accept a single theme or snippet pack from a repository’s main or master branch. The importer allows up to 1,024 entries and 16 MiB, both compressed and expanded. It rejects links, scripts and native driver declarations. For code, inspect the files first and install a local folder only if you trust its contents. Use the Extensions panel to disable or remove an installed package before replacing it. Removal deletes the installed copy, so keep your source folder separately. Kosh keeps the last 256 script log messages in memory, up to 1,024 bytes each.

### Schema diagram

Press **Mod+Alt+D** to explore the cached schema. Search for a table to center its relationships. Drag the background to move, use **+** and **−** to zoom and **0** to fit. Large schemas show up to 24 cards at a time. Use **L** for the relationship list. Select a link and press **Enter** for the source DDL or **R** for the target. A table without foreign keys still has a card. The list shows up to 8,192 entries. Refresh the schema and reopen the diagram to pick up structural changes. Kosh synthesizes DDL from cached metadata when the driver did not supply the original definition.

Press C or click **Copy DOT** for a Graphviz graph of the cached schema, including tables without foreign keys. Export includes identifiers and types, and omits rows, comments and stored DDL. The graph is limited to 500 tables and approximately 1 MiB. It resolves references within the same database and skips unresolved targets.

The registry shows package versions and publisher-declared permissions. Select a listing and press Enter to open its exact source revision in your browser. Browsing the list works offline and installs nothing. Permissions describe intended access and do not restrict a native program. See [component maintenance and registration](Components.md).

## Editing and recovery

Kosh restores saved tabs without running their SQL. Inactive scripts and unsaved drafts of at least 256 KiB are compressed in memory when that saves at least 25%. Opening a tab restores its full text. A blank draft stays distinct from the last saved version. The session file still contains plain SQL, so protect local app data and avoid putting credentials in queries.

Matching selection compares typed values, including NULLs, within visible loaded rows. It includes pending values. Filtering a page locally never fetches more pages to fill the viewport. Automatic paging pauses during inserts so new data cannot change staged row indices. An append stops if the grid estimate plus the incoming page exceeds 4 MiB or if the columns changed. SQL previews stop at a whole row before the estimated decoded cell buffer would exceed 4 MiB. The **Partial result** indicator explains when data was omitted. A single large value can leave the grid empty. Narrow the projection or filter in SQL. Manual console results never append pages from an inferred table, so filters, ordering and expressions cannot silently change on scroll.

This limit covers the retained grid. Individual values, database engine buffers, labels and serialized data can still allocate extra memory. SQLite uses existing planner statistics in the explorer and reads one extra row per table page to detect more results. MongoDB paging also uses one extra document, avoiding a separate count request.

Grid updates and deletes require every column of the primary key, with no null values. For example, if the key is `(tenant_id, id)`, include both columns in the result. Kosh binds console edits only to direct columns from one identifiable table. Queries with aliases on columns, calculated fields, multiple statements or duplicate column names remain available for reading. Open the table directly if the result cannot be edited. Review the generated statements and the target database before committing. While changes are being applied, the grid blocks duplicate submissions. Edits stay staged if a write fails. An unfiltered table refreshes only when the same result and session are still active. For custom queries or filters, refresh the result yourself after checking the query. Undo covers staged changes. A failed transactional batch can roll back on engines that support it. Committed SQL, DDL, external writes and non-transactional operations have no general undo. Verify backups and the engine’s transaction semantics before destructive work. If a driver times out, check database state before submitting a write again.

The status bar adds the desktop and connected driver processes in decimal MB. It samples resident memory on macOS and Linux and the working set on Windows. Click RAM or open Diagnostics to refresh the breakdown. Kosh also samples after opening the window, connecting and completing queries. It does not poll idle sessions. A dash means a process could not be measured. Shared pages can be counted more than once, and short peaks between samples can be missed.

### Reproduce the session measurement

After building the optional drivers for the host with `cargo xtask build`, set `KOSH_DRIVER_DIR` to the absolute path of `dist/drivers`. Build the separate check with `cargo build --locked --release -p desktop-application --features session-check --example session-check`. On a graphical desktop run `python3 scripts/test_desktop_session.py target/release/examples/session-check --require-budget`. On Windows use `python` and append `.exe` to the example path.

The check opens a fresh temporary profile and real window for each process mode, shared and dedicated. Leave the window untouched until it closes. It restores 12 short queries without connecting, then runs five console queries against three independent in-memory SQLite databases. It also tests a failed edit, a corrected edit, duplicate submission, switching tabs during the write and reading back the saved value. It verifies separate temporary tables, each result and the expected driver process IDs. It opens the session list, cancels a disconnect, previews a font and saves a profile offline. It samples the desktop and registered drivers about every five milliseconds. It can miss work during launch or between samples. Shared mode must stay below 150,000,000 bytes for publication. Dedicated workers add a process per profile. In that mode a run at 150,000,000 bytes triggers a warning and a run at 500,000,000 bytes blocks publication. These checks measure a test workload and impose no runtime memory limit. A smaller sample describes this workload only. The installer never includes the test example.

## Linux rendering

Kosh draws with the CPU by default on supported 24-bit X11 displays and little-endian Wayland systems. This avoids loading large Vulkan drivers at startup. Kosh paints strips of up to 4 MiB. X11 keeps a window-sized pixmap on the X server. Wayland uses up to two shared frame buffers and waits for the compositor to release each buffer before reusing it. The memory display measures Kosh and its drivers. It excludes the display server and may omit shared buffers.

If scrolling is slow or text looks wrong, try `KOSH_RENDERER=vulkan kosh`. This may increase memory use. Omit the variable to restore the default. The setting applies to X11 and Wayland. macOS and Windows use their usual renderers.

## Update checks

Use **Check for Updates Automatically** in settings to allow a check on launch. Kosh waits six hours between automatic attempts, including unsuccessful attempts. To change the interval, set `update_interval_hours` in `preferences.json` while Kosh is closed. The minimum is one hour. No timer runs while the app is idle.

**Check for Updates Now** skips the launch interval. Overlapping checks are ignored. If the service requests a delay, automatic checks, manual checks and installer downloads wait for that deadline, even after a restart. The app never schedules automatic retries.

## Diagnostics and privacy

A session marker helps Kosh recognize interrupted launches. A second instance cannot clear the running instance’s marker. An unclean shutdown alone cannot identify the cause.

Open **Diagnostics** to view recent events and memory totals. Kosh indexes up to 24 recent report files when you first open the list. It reads reports up to 2 MiB and shows up to six matches. Older and larger files remain in the diagnostics folder. After an interruption, recovery reads at most the last 128 KiB of the session log.

**Open GitHub draft** prepares a form with the current build version and platform. It leaves the report local. **Copy details** includes the incident message and trace. **Copy diagnostics** in the Tools panel includes recent events and memory totals. Review copied text for private data before sharing it.

## Local tools for editors and agents

For editors that support portable plugins, install [Kosh Tools](https://github.com/koshdb/plugins/tree/71ad6d74fe55d66f946cd2f9e58bd2f712fe536a/plugins/kosh-tools) from the [plugin marketplace](https://github.com/koshdb/plugins). The editor must resolve `kosh` to a trusted Kosh executable (0.6.1 through 0.6.4). The plugin uses the same local protocol as the manual settings below. Use one integration per editor.

Kosh implements a subset of the [Model Context Protocol over standard input and output](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports). Configure a client that supports local stdio servers to launch the installed binary with `--stdio`. This path skips the UI, driver startup and saved connection loading. It does not listen on a port.

```json
{
  "mcpServers": {
    "kosh": {
      "command": "/absolute/path/to/kosh",
      "args": ["--stdio"]
    }
  }
}
```

For a client using TOML, the equivalent is

```toml
[mcp_servers.kosh]
command = "/absolute/path/to/kosh"
args = ["--stdio"]
```

- `list_drivers` reports built-in engines and whether the build carries an optional package entry.
- `list_packages` reads the local source index, including revision and declared permissions. Pass `nextOffset` as `offset` to fetch the next 25 entries. A null value ends the list.
- `check_sql` takes `engine` and `sql` and runs offline syntax checks up to 32 KiB. It cannot evaluate server semantics.
- `describe_schema` requires a snapshot filename passed as a second launch argument. The file must be a Kosh catalog JSON file up to 4 MiB. Each page contains up to ten tables and views. Pass the returned `nextOffset` as `offset`. Each object is limited to 100 columns and 100 foreign keys.

An operator can select a file from the application's `catalog_cache` directory. The client cannot choose another path via a tool request. A snapshot can contain sensitive metadata. Only grant access to clients trusted to see its database, schema, table and column names. This interface does not execute SQL or provide shared editing.

## Package and verify

Use a current Rust toolchain with edition 2024 support. At the repository root run

```sh
cargo xtask build
cargo xtask smoke
KOSH_DRIVER_DIR="$PWD/dist/drivers" cargo build --release --locked -p desktop-application
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The Rust smoke test runs in-memory queries against SQLite, libSQL and DuckDB. Other drivers must reject requests before login. Live connection tests require disposable local servers. The Linux packaging workflow checks the AppImage tool and embedded runtime against pinned SHA-256 hashes. It launches the AppImage on Xvfb, rejects a single-color window, then tests keyboard navigation through the marketplace at 720 × 480. Software Vulkan uses a single sample for paths to reduce buffer memory. Hardware rendering retains multisampling where supported.


The Linux session test launches the extracted RPM in a private Xvfb display. It restores twelve SQL tabs without opening a database, runs four queries through keyboard shortcuts and checks the saved SQL and database for each one. It checks both modes. Three SQLite sessions must use the desktop process or three dedicated workers. The fourth query must reuse the first profile. The test reports idle CPU, the desktop resident high-water mark and samples of combined desktop and driver RSS. The larger measurement must stay below 150,000,000 bytes in shared mode and 500,000,000 bytes in dedicated mode when publishing. Dedicated mode also warns at 150,000,000 bytes. Rehearsals report an overrun as a warning so installer verification can finish. Passing this workload alone cannot establish an upper bound for all sessions.
