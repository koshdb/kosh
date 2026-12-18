# Component maintenance and registration

Kosh keeps development in independent repositories. The desktop builds from a snapshot so a source archive or an offline Flatpak build can use the same files without cloning additional repositories. [components.lock](../../components.lock) records full Git revisions. Cargo.lock pins the dependency graph for this workspace.

| Project | Desktop snapshot |
| --- | --- |
| [Drivers](https://github.com/koshdb/drivers) | The database domain, drivers and driver SDK under `crates/`, plus `xtask/` and `.cargo/config.toml`. |
| [Plugins](https://github.com/koshdb/plugins) | `plugins/sql-essentials/extension.toml` becomes `packaging/extensions/sql-essentials/extension.toml`. The desktop reads the snippets as data. The standalone Rust completion provider has its own tests. |
| [Packages](https://github.com/koshdb/packages) | `packages/themes/src/lib.rs` supplies `crates/extension-runtime/src/theme_catalog.rs`. The root library supplies `crates/desktop-application/src/package_integrity.rs`. |
| [Registry](https://github.com/koshdb/registry) | The generated `index.json` becomes `packaging/registry/index.json` and the website's `src/utils/registry.json`. |

## Register community source

Keep your code in a public repository you control. [Follow the registration guide](https://github.com/koshdb/registry/blob/main/CONTRIBUTING.md) to submit one listing and its generated index. Use your GitHub namespace, numeric account ID, an immutable source revision and a complete list of permissions. Provide the license, build instructions, tests and a description of data access. Reviewers check ownership, source and requested access.

A registration is a link to code. It cannot start a process, install an executable or select an asset for the driver installer. The installed app reads a local snapshot and opens the selected commit on GitHub only when requested. Declared permissions do not sandbox native code. See the [workbench guide](Workbench.md) for driver verification and credentials.

## Update an official snapshot

1. Submit the implementation and tests to its owning repository. Review dependency changes and verify supported platforms there. Record the merged commit. Coordinate the version and any protocol changes with the desktop before adoption.
2. Update affected official listings in the registry. Keep listings for the same official component on the same revision. Build and check the index with `cargo run --locked -- build` and `cargo run --locked -- check`. Review the generated diff and record the merged registry commit.
3. In a clean desktop branch, copy the mapped files from those exact commits. Inspect removals as well as additions. The mappings in [check_components.rs](../../scripts/check_components.rs) are authoritative. Update the corresponding lines in `components.lock` and stage the snapshots and pins together. Review any required changes to Cargo.lock separately.
4. Run the checks below from the desktop root. The verifier compares the **staged Git objects**, including entire mapped directory trees, against the pinned commits. It fetches objects in a temporary repository and never runs upstream code. For offline verification use `--local` with sibling clones named `kosh-drivers`, `kosh-plugins`, `kosh-packages` and `kosh-registry` containing the pinned commits.
5. Update the [website](https://github.com/koshdb/kosh.cc.cd) snapshot and `registry.lock` in the same release cycle. Run `node scripts/check-registry.mjs`, the site tests and the production build. Compare the built `dist/registry.json` byte for byte with the reviewed index. Check that the exact source links and install options remain distinct.

```sh
rustc --edition=2024 -D warnings scripts/check_components.rs -o /tmp/kosh-check-components
/tmp/kosh-check-components
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask build
cargo xtask smoke
KOSH_DRIVER_DIR="$PWD/dist/drivers" cargo test --release --locked -p desktop-application packaged_marketplace -- --ignored
KOSH_DRIVER_DIR="$PWD/dist/drivers" python3 scripts/test_driver_delivery.py
```

The desktop build checks all eight filenames, sizes and SHA-256 digests before embedding the index. The native Marketplace test stages all eight packages, checks that installation requires approval, connects to an in-memory SQLite fixture and runs the three SQL Essentials examples against known rows. Run it separately from workspace tests because workspace feature unification also builds the bundled drivers. A passing test covers this host build and the local installation path. Repeat it on each architecture and verify the hosted downloads before general availability.

A component release never silently changes an installed desktop. Build the target-specific packages first, embed their size and digest index in the matching desktop, and exercise installation, disconnection and reconnection on that target before publishing.


The HTTPS check uses OpenSSL to generate a temporary certificate and binds a fixture server to loopback. Only the test client trusts the certificate. The server sends an error, a short response and altered bytes before a successful SQLite download. Two concurrent requests for the same driver must share that download. The test checks every other package is fetched exactly once. The production installer always uses its pinned release location and checks the size and digest before use.
