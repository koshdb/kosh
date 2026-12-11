# Extensions & Pure-Rust Rhai Scripting

Kosh can be extended safely without Node.js or arbitrary native shared-library loading in the IDE process:

1. **Extension Directory**: Open **Tools & Rhai -> Extensions & Drivers -> Open Folder** (`~/.config/kosh/extensions` on Linux/macOS or `%APPDATA%\kosh\extensions` on Windows).
2. **Rhai Scripts (`main.rhai`)**:
   - Register custom autocomplete snippets (`kosh::register_snippet("sql", #{ trigger: "...", label: "...", body: "..." })`)
   - Sandboxed execution (`100,000` ops cap) prevents runaway scripts from blocking the UI thread.
3. **External Database Drivers (`driver-plugin-sdk`)**:
   - Declare an external binary in `extension.toml` implementing `driver_plugin_sdk::ExternalDriver` + `serve_stdio(...)`.
   - Kosh spawns the process cleanly (without flashing console windows on Windows) and communicates over newline-delimited JSON-RPC 2.0.
