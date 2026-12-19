# Database client workflow review

The comparison focuses on tasks a developer performs while switching between browsing, editing and querying. It covers selected products and specific implementation files. No competitor benchmark or exhaustive source audit was performed.

| Client or editor | Reference workflow | Application in Kosh |
| --- | --- | --- |
| [DBeaver](https://dbeaver.com/docs/dbeaver/Driver-Manager/) | Driver selection and missing files | Check the chosen driver when a profile is opened. Require consent before downloading. |
| [DataGrip](https://www.jetbrains.com/help/datagrip/submitting-and-reverting-changes.html?keymap=macos) | Review pending changes and generated SQL | Keep cell edits staged and require an identifiable row for updates and deletes. |
| [Beekeeper Studio](https://docs.beekeeperstudio.io/user_guide/entity-relationship-diagrams-erd/) and [pgAdmin](https://www.pgadmin.org/docs/pgadmin4/latest/erd_tool.html) | Schema relationships | Read declared foreign keys from the catalog, inspect DDL and export DOT. A freeform diagram designer remains open work. |
| [DbGate](https://docs.dbgate.io/) and [DB Browser for SQLite](https://sqlitebrowser.org/) | Multi-engine navigation and local file workflows | Keep the engine choice visible and support local database files without requiring server accounts. |
| [MongoDB Compass](https://www.mongodb.com/docs/compass/) and [Redis Insight](https://redis.io/insight/) | Document and key-oriented browsing | Keep command and JSON language modes separate from SQL and preserve bounded key previews. |
| [VS Code](https://code.visualstudio.com/docs/configure/keybindings) | Remappable commands | Apply a preset, then retain manual changes. Shortcut labels follow active bindings. |
| [Zed](https://zed.dev/docs/extensions/developing-extensions) | Manifest-based extensions | Separate descriptive metadata, data-only packs and native executables. |

Source references include DBeaver’s [driver descriptor](https://github.com/dbeaver/dbeaver/blob/devel/plugins/org.jkiss.dbeaver.registry/src/org/jkiss/dbeaver/registry/driver/DriverDescriptor.java), the [VS Code keybinding service](https://github.com/microsoft/vscode/blob/main/src/vs/workbench/services/keybinding/browser/keybindingService.ts) and Zed’s [extension interface](https://github.com/zed-industries/zed/blob/main/crates/extension/src/extension.rs). Their designs informed the workflow and API boundaries. Kosh continues to use its own driver protocol.
