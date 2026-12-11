# Security Policy

Thank you for helping keep **Kosh** and its users' infrastructure secure.

## Supported Versions

Security fixes are backported to the active prerelease / stable channel listed below:

| Release Channel | Status |
| --- | --- |
| `0.2.x` (`main` / latest beta & stable) | Supported |
| `< 0.2.0` | End of life — please upgrade |

## Security Architecture Highlights

- **Encrypted Credential Storage**: Connection passwords and secrets are never persisted inside plain-text JSON profiles (`connections.json` scrubs secret fields on save). Secrets are stored in the host OS credential vault (macOS Keychain, Windows Credential Manager, Linux Secret Service) with an AES-256-GCM authenticated encrypted local vault fallback (`vault.enc`).
- **Transport Security (`rustls`)**: PostgreSQL, MySQL/MariaDB, MongoDB, SQL Server, ClickHouse, Redis/Valkey, and libSQL/Turso connections use memory-safe `rustls` with Mozilla `webpki-roots` — zero OpenSSL C dependencies.
- **Process-Isolated Community Drivers**: Third-party drivers run out-of-process over stdio JSON-RPC 2.0 via `driver-plugin-sdk` so third-party native libraries cannot corrupt main application memory.
- **Sandboxed Rhai Scripting**: User automation scripts run inside a pure-Rust Rhai VM capped at `100,000` operations per invocation with explicit API exposure.
- **Sanitized Diagnostics & Crash Reports**: Local logs and bug/crash report exports scrub usernames, passwords, access tokens, and connection URIs automatically before copying or pre-filling GitHub issues.

## Reporting a Vulnerability

**Please do not open a public GitHub issue or public Discussion for security vulnerabilities.**

Instead, please report confidentially via one of the following channels:

1. **GitHub Private Security Advisory (Recommended)**:
   [https://github.com/koshdb/kosh/security/advisories/new](https://github.com/koshdb/kosh/security/advisories/new)
2. **Direct Email**: Send details to **dropmail.amit@gmail.com** with `[SECURITY] Kosh` in the subject line.

### What to Include

- Affected component or crate (`database-drivers`, `encrypted_credential_vault`, `extension-runtime`, `release_auto_updater`, etc.)
- Kosh version, OS, and architecture
- Clear reproduction steps or proof-of-concept
- Proposed patch or mitigation, if available

We acknowledge reports promptly, validate severity, develop a fix privately, and publish coordinated advisory notes alongside the release checksums (`SHA256SUMS.txt`).
