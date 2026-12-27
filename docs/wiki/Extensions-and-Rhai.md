# Extensions and scripts

Open Marketplace with **Mod+Alt+M**. Mod is Command on macOS and Control on Linux and Windows. Press **E** to install or toggle SQL Essentials, **T** to choose a theme or **D** to select a database driver. The 19 built-in themes work offline. The SQL Essentials manifest ships with Kosh and the host reads it as data. These actions do not start the script engine.

## Sidebar activities in development builds

Database Client and MCP are enabled on first launch. The database extension provides the SQLite connection menu and hosts optional engines. Disconnect sessions and finish driver installs in all windows that share this profile before disabling it. New connections check the saved policy even if another window still shows an older menu. Use Reload Extensions to refresh that menu. The MCP extension enables the local standard input and output interface. No server port opens on launch.

To add a sidebar menu, save this as `extension.toml` in its own folder and install the folder locally. Use **Mod+9** and the arrow keys to explore enabled activities. **Focus and navigation** in Settings remembers which icons you hide.

```toml
id = "local.browse"
name = "Browse"
version = "1.0.0"
author = "Local"
description = "Inspect tables and queries."
kind = "ui_profile"

[[contributes.activities]]
id = "browse"
name = "Browse"
icon = "table"
items = [
  { label = "Open table", action = "table" },
  { label = "SQL and grid", action = "worksheet" },
  { label = "Show history", action = "history" }
]
```

Each package can contribute up to eight activities with one to 24 commands each. Activity IDs are unique within a package. Labels and names have a 48-character limit. The desktop supplies the icons, focus behavior and commands. Menu entries cannot launch arbitrary executables.

| Field | Allowed values |
| --- | --- |
| `icon` | `database`, `table`, `terminal`, `folder`, `layers`, `puzzle`, `palette`, `settings`, `history`, `search` |
| `action` | `explorer`, `projects`, `query`, `table`, `worksheet`, `files`, `sessions`, `history`, `diagram`, `drivers`, `extensions`, `themes`, `settings`, `keys`, `quick_open`, `mcp_config` |

A driver defaults to `koshdb.db-client`. For a different host, the driver declares `requires_extension = "example.client"` under `[contributes]`. The client declares `accepts_drivers = ["example.engine"]` in its own `[contributes]` section, using the driver's manifest ID. Install and enable the client first. Kosh checks the pairing on install and reload. This dependency check does not sandbox native code. Only install native binaries you trust.

## Install a package

In the tools panel, choose **Open Folder** to see the active profile’s extension directory. Use **Install URL / Path** to install a copy of an extension from a separate folder or a GitHub repository. The installer checks the manifest and staged files. It rejects duplicate IDs, linked files and source folders that overlap the managed extension directory.

GitHub imports accept one declarative theme or snippet pack on the main or master branch. For scripts and external drivers, review the code and install from a trusted local folder. An enabled local script runs during installation and on reload. Back up any edits to your installed copy before selecting **Remove**. See the [workbench guide](Workbench.md) for limits and the [source registry](Components.md) for registration.

## Create a snippet pack

Save this example in a new folder as `extension.toml`. Choose that folder in the installer. Type `today_sql` in a SQL editor to find the completion. Check the SQL dialect before running it.

```toml
id = "local.dates"
name = "Dates"
version = "1.0.0"
author = "Local"
description = "Insert a current date query."
kind = "dialect_pack"
enabled = true

[[snippets]]
dialect = "sql"
trigger = "today_sql"
label = "Current date"
body = "SELECT CURRENT_DATE;"
```

## Write a script

**Create Starter** creates a local manifest, an `init.rhai` script and a README. Edit the script and choose **Reload**. The host limits a script to 100,000 operations and caps the retained script registrations at 1 MiB of accounted text and registration overhead. The script log holds up to 256 recent messages, each up to 1,024 bytes. A failed activation discards the script’s partial registrations. The host skips malformed manifests and reports the first problem on reload.

## Connect a native driver

A local manifest can specify an executable and arguments in a `[driver]` table. The driver implements `ExternalDriver` and calls `serve_stdio` from the [Rust SDK](https://github.com/koshdb/drivers/tree/main/crates/driver-plugin-sdk). The app sends the selected connection profile and requests over a private pipe using newline-delimited JSON. The [sample driver](https://github.com/koshdb/drivers/blob/main/crates/driver-plugin-sdk/examples/community_driver.rs) shows the protocol.

A driver runs with the operating system privileges of the user and can receive credentials. Script limits and registry permission descriptions do not restrict that process. For official native packages, the desktop also verifies the installed file against the size and SHA-256 embedded for the current version and platform.
