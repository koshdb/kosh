//! Native drivers run with the user's privileges. Only the build-time index
//! authorizes executables. A remote catalog cannot change an asset or digest.
use crate::package_integrity::{MAX_PACKAGE_BYTES, verify_file};
use anyhow::{Context, Result, ensure};
use database_domain::{EngineKind, QueryLanguage};
use driver_plugin_sdk::DriverManifest;
use futures::StreamExt;
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// Redirects can include signed URLs. Keep them out of status notices and logs.
fn download_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        anyhow::anyhow!("Driver download timed out. Check your connection and try again.")
    } else if let Some(status) = error.status() {
        anyhow::anyhow!("Driver download failed (HTTP {status}). Try again later.")
    } else if error.is_connect() {
        anyhow::anyhow!("Could not connect to the driver host. Check your network settings.")
    } else {
        anyhow::anyhow!("Driver download interrupted. Try again from Marketplace.")
    }
}

#[derive(Deserialize)]
pub struct Package {
    asset: String,
    bytes: u64,
    sha256: String,
    // Aliases share the family lock. Unrelated drivers can install in parallel.
    #[serde(skip)]
    installing: tokio::sync::Mutex<()>,
}

pub fn package(engine: &EngineKind) -> Option<&'static Package> {
    static INDEX: OnceLock<HashMap<String, Package>> = OnceLock::new();
    if matches!(engine, EngineKind::External(_))
        || database_drivers::session_manager::is_builtin(engine)
    {
        return None;
    }
    let family = database_drivers::external_driver_process::package_family(engine);
    INDEX
        .get_or_init(|| {
            serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/drivers.json")))
                .expect("packaged driver index")
        })
        .get(family.id())
}

pub async fn import_driver(
    root: &Path,
    source: &Path,
    repair: Option<&EngineKind>,
) -> Result<&'static str> {
    let filename = source.file_name().and_then(|s| s.to_str());
    let (engine, pkg) = EngineKind::all_builtin()
        .iter()
        .find_map(|engine| {
            let pkg = package(engine)?;
            (Some(pkg.asset.as_str()) == filename).then_some((engine, pkg))
        })
        .with_context(|| {
            format!("Choose an unrenamed driver for Kosh {VERSION} and this platform")
        })?;
    if let Some(expected) = repair {
        ensure!(
            package(expected).is_some_and(|p| std::ptr::eq(p, pkg)),
            "Choose the matching driver for {}",
            expected.display_name()
        );
    }
    pkg.install_file(root, source, repair.is_some()).await?;
    pkg.prepare(root, engine, false).await?;
    Ok(engine.display_name())
}

impl Package {
    pub fn size_label(&self) -> String {
        format!("{:.1} MiB", self.bytes as f64 / 1048576.0)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        root.join("drivers").join(VERSION).join(&self.asset)
    }

    fn verify(&self, path: &Path) -> Result<()> {
        verify_file(path, self.bytes, &self.sha256)
    }

    async fn download(&self, path: &Path, repair: bool) -> Result<()> {
        ensure!(
            self.bytes > 0 && self.bytes <= MAX_PACKAGE_BYTES,
            "Unsupported driver size"
        );
        let origin = "https://github.com";
        let client = reqwest::Client::builder();
        #[cfg(test)]
        let (client, origin) = tests::fixture_server(client, origin)?;
        let url = format!(
            "{origin}/koshdb/kosh/releases/download/v{VERSION}/{}",
            self.asset
        );
        let response = client
            .user_agent(concat!("Kosh/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(120))
            .build()?
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(download_error)?;
        self.install_stream(
            path,
            repair,
            response
                .bytes_stream()
                .map(|item| item.map_err(download_error)),
        )
        .await
    }

    async fn install_stream<B: AsRef<[u8]>>(
        &self,
        path: &Path,
        repair: bool,
        stream: impl futures::Stream<Item = Result<B>>,
    ) -> Result<()> {
        let dir = path.parent().context("Missing driver directory")?;
        fs::create_dir_all(dir)?;
        // Dropping the connection task also removes an unfinished download.
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        futures::pin_mut!(stream);
        let mut remaining = self.bytes;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            let bytes = chunk.as_ref();
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .context("Driver download exceeds its declared size")?;
            tmp.write_all(bytes)?;
        }
        ensure!(remaining == 0, "Incomplete driver download");
        tmp.as_file().sync_all()?;
        self.verify(tmp.path())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        if repair {
            ensure!(
                path.symlink_metadata()?.is_file(),
                "Only regular driver files can be repaired"
            );
            tmp.persist(path).map_err(|err| err.error)?;
            return Ok(());
        }
        match tmp.persist_noclobber(path) {
            Ok(_) => Ok(()),
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another connection may have installed this family in parallel.
                self.verify(path)
            }
            Err(err) => Err(err.error.into()),
        }
    }

    // A local file must pass the same staged size and digest checks as HTTPS.
    // Resolve its destination only from the bundled index, never a user path.
    async fn install_file(&self, root: &Path, source: &Path, repair: bool) -> Result<()> {
        use std::io::Read;
        let _guard = self.installing.lock().await;
        let metadata = source.symlink_metadata()?;
        ensure!(metadata.is_file(), "Select a regular driver file");
        ensure!(
            (1..=MAX_PACKAGE_BYTES).contains(&self.bytes) && metadata.len() == self.bytes,
            "Unexpected driver size. Check your Kosh version and platform."
        );
        let mut input = fs::File::open(source)?;
        let mut buffer = [0; 32768];
        let chunks = std::iter::from_fn(|| match input.read(&mut buffer) {
            Ok(0) => None,
            Ok(n) => Some(Ok(buffer[..n].to_vec())),
            Err(e) => Some(Err(e.into())),
        });
        self.install_stream(&self.path(root), repair, futures::stream::iter(chunks))
            .await
    }

    // Called only after explicit confirmation. Keep the previous file in
    // place until a complete, verified replacement is ready on the same volume.
    pub async fn repair(&self, root: &Path) -> Result<()> {
        let _guard = self.installing.lock().await;
        let path = self.path(root);
        ensure!(
            path.symlink_metadata()?.is_file(),
            "Only regular driver files can be repaired"
        );
        self.download(&path, true).await
    }

    pub async fn prepare(
        &self,
        root: &Path,
        engine: &EngineKind,
        consent: bool,
    ) -> Result<DriverManifest> {
        ensure!(
            package(engine).is_some_and(|pkg| std::ptr::eq(self, pkg)),
            "Driver does not match this database"
        );
        let path = self.path(root);
        if !path.try_exists()? {
            ensure!(consent, "Driver installation needs approval");
            let _guard = self.installing.lock().await;
            // A different profile may have installed the file while we waited.
            // Recheck its digest even when this process performed the install.
            if !path.try_exists()? {
                self.download(&path, false).await?;
            } else {
                self.verify(&path)?;
            }
        } else {
            self.verify(&path)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                path.metadata()?.permissions().mode() & 0o100 != 0,
                "Driver cannot run. Restore its execute permission or reinstall it."
            );
        }
        Ok(DriverManifest {
            id: engine.id().into(),
            name: engine.display_name().into(),
            version: VERSION.into(),
            author: "Kosh".into(),
            description: "Official database driver".into(),
            executable: path
                .to_str()
                .context("Unsupported driver path")?
                .to_string(),
            default_port: engine.default_port(),
            args: vec![],
            supports_sql: engine.query_language() == QueryLanguage::Sql,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    // The test certificate is trusted by this client only. The installer build
    // has no environment override for its download origin or trust roots.
    pub(super) fn fixture_server(
        client: reqwest::ClientBuilder,
        origin: &str,
    ) -> Result<(reqwest::ClientBuilder, String)> {
        let Some(port) = std::env::var_os("KOSH_TEST_HTTPS_PORT") else {
            return Ok((client, origin.into()));
        };
        let port = port.to_str().context("Invalid port")?.parse::<u16>()?;
        let root = std::env::var_os("KOSH_TEST_CA").context("Missing test CA")?;
        let cert = reqwest::Certificate::from_pem(&fs::read(root)?)?;
        Ok((
            client.no_proxy().add_root_certificate(cert),
            format!("https://127.0.0.1:{port}"),
        ))
    }

    #[test]
    fn refuses_modified_partial_or_replaced_drivers() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let path = root.join("binary");
        let package = Package {
            installing: Default::default(),
            asset: "binary".into(),
            bytes: 4,
            sha256: hex::encode(Sha256::digest(b"good")),
        };
        fs::write(&path, "good").unwrap();
        package.verify(&path).unwrap();
        fs::write(&path, "fake").unwrap();
        assert!(package.verify(&path).is_err());
        fs::write(&path, "go").unwrap();
        assert!(package.verify(&path).is_err());
        #[cfg(unix)]
        {
            fs::write(root.join("target"), "good").unwrap();
            std::os::unix::fs::symlink(root.join("target"), root.join("link")).unwrap();
            assert!(package.verify(&root.join("link")).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn offline_install_rejects_links_wrong_bytes_and_implicit_replacement() -> Result<()> {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let source = root.join("source");
        let package = Package {
            installing: Default::default(),
            asset: "binary".into(),
            bytes: 4,
            sha256: hex::encode(Sha256::digest(b"good")),
        };
        let dest = package.path(root);
        for bytes in ["bad", "fake", "larger"] {
            fs::write(&source, bytes)?;
            assert!(package.install_file(root, &source, false).await.is_err());
            assert!(!dest.exists());
        }
        fs::write(&source, "good")?;
        assert!(import_driver(root, &source, None).await.is_err());
        #[cfg(unix)]
        {
            let link = root.join("link");
            std::os::unix::fs::symlink(&source, &link)?;
            assert!(package.install_file(root, &link, false).await.is_err());
        }
        package.install_file(root, &source, false).await?;
        package.verify(&dest)?;
        fs::write(&dest, "fake")?;
        assert!(package.install_file(root, &source, false).await.is_err());
        assert_eq!(fs::read(&dest)?, b"fake");
        fs::write(&source, "oops")?;
        assert!(package.install_file(root, &source, true).await.is_err());
        assert_eq!(fs::read(&dest)?, b"fake");
        fs::write(&source, "good")?;
        package.install_file(root, &source, true).await?;
        package.verify(&dest)
    }

    #[tokio::test]
    async fn stalled_download_hides_the_redirect_url() -> Result<()> {
        database_drivers::ensure_tls_crypto_provider();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/driver?signature=private", listener.local_addr()?);
        let error = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(150))
            .build()?
            .get(url)
            .send()
            .await
            .unwrap_err();
        let message = format!("{:#}", download_error(error));
        assert!(message.contains("timed out"));
        assert!(!message.contains("private"));
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_and_conflicting_installs_leave_no_partial_files() -> Result<()> {
        use futures::{FutureExt, stream};
        let dir = tempfile::tempdir()?;
        let pkg = Package {
            installing: Default::default(),
            asset: "test".into(),
            bytes: 4,
            sha256: hex::encode(Sha256::digest(b"good")),
        };
        let path = pkg.path(dir.path());
        let empty = || fs::read_dir(path.parent().unwrap()).unwrap().count() == 0;
        let pending = stream::iter([Ok("go")]).chain(stream::pending());
        assert!(
            pkg.install_stream(&path, false, pending)
                .now_or_never()
                .is_none()
        );
        assert!(empty());
        for case in ["go", "good!", "fake"] {
            assert!(
                pkg.install_stream(&path, false, stream::iter([Ok(case)]))
                    .await
                    .is_err()
            );
            assert!(empty());
        }
        let install = || pkg.install_stream(&path, false, stream::iter([Ok("go"), Ok("od")]));
        install().await?;
        install().await?;
        assert_eq!(fs::read(&path)?, b"good");
        fs::write(&path, b"other")?;
        assert!(install().await.is_err());
        assert_eq!(fs::read(&path)?, b"other");
        assert!(
            pkg.install_stream(&path, true, stream::iter([Ok("fake")]))
                .await
                .is_err()
        );
        assert_eq!(fs::read(&path)?, b"other");
        pkg.install_stream(&path, true, stream::iter([Ok("good")]))
            .await?;
        assert_eq!(fs::read(&path)?, b"good");
        assert_eq!(fs::read_dir(path.parent().unwrap())?.count(), 1);
        Ok(())
    }

    // A packaging job supplies the host-native driver directory. Run this
    // independently of --workspace, which enables all the built-in engines.
    #[tokio::test]
    #[ignore = "requires KOSH_DRIVER_DIR and a SQLite-only desktop build"]
    async fn packaged_marketplace() -> Result<()> {
        use database_domain::{ConnectionProfile, Value};
        use database_drivers::{DatabaseSession, external_driver_process::ExternalProcessSession};
        use extension_runtime::ExtensionHost;
        database_drivers::ensure_tls_crypto_provider();
        let source =
            PathBuf::from(std::env::var_os("KOSH_DRIVER_DIR").context("Set KOSH_DRIVER_DIR")?);
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        assert!(database_drivers::session_manager::is_builtin(&EngineKind::Sqlite));
        assert!(package(&EngineKind::Sqlite).is_none());
        let mysql = package(&EngineKind::MySql).context("Missing MySQL driver")?;
        let maria = package(&EngineKind::MariaDb).context("Missing MariaDB driver")?;
        assert!(std::ptr::eq(mysql, maria));
        // Existing profiles survive upgrades. Old downloads never confer approval
        // for the new driver or override the SQLite code embedded in this build.
        let old = root.join("drivers/0.6.3");
        fs::create_dir_all(&old)?;
        let obsolete = old.join(format!("kosh-driver-sqlite-0.6.3-{}", env!("KOSH_TARGET")));
        fs::write(&obsolete, b"obsolete")?;
        assert!(import_driver(root, &obsolete, None).await.is_err());
        fs::write(old.join(&mysql.asset), b"obsolete")?;
        assert!(mysql.prepare(root, &EngineKind::MariaDb, false).await.is_err());
        assert!(mysql.prepare(root, &EngineKind::Sqlite, true).await.is_err());
        assert!(!mysql.path(root).exists());
        assert_eq!(
            package(&EngineKind::Redis).unwrap().asset,
            package(&EngineKind::Valkey).unwrap().asset
        );
        for engine in [
            EngineKind::MySql,
            EngineKind::PostgreSql,
            EngineKind::LibSql,
            EngineKind::DuckDb,
            EngineKind::MongoDb,
            EngineKind::Redis,
            EngineKind::ClickHouse,
            EngineKind::SqlServer,
            EngineKind::S3,
            EngineKind::RabbitMq,
            EngineKind::Jenkins,
            EngineKind::Kubernetes,
        ] {
            let pkg = package(&engine).context("Driver missing from the installed client")?;
            assert!(pkg.prepare(root, &engine, false).await.is_err());
            if std::env::var_os("KOSH_TEST_HTTPS_PORT").is_some() {
                if engine == EngineKind::MySql {
                    // HTTP error, truncation, and incorrect hash, in that order.
                    for attempt in 0..3 {
                        let error = pkg
                            .prepare(root, &engine, true)
                            .await
                            .err()
                            .context("Accepted invalid driver response")?;
                        if attempt == 0 {
                            assert!(error.to_string().contains("HTTP 503"));
                            assert!(!error.to_string().contains("https://"));
                        }
                        assert!(!pkg.path(root).try_exists()?);
                    }
                    let (first, second) = tokio::join!(
                        pkg.prepare(root, &engine, true),
                        maria.prepare(root, &EngineKind::MariaDb, true),
                    );
                    let (first, second) = (first?, second?);
                    assert_eq!(first.executable, second.executable);
                    assert_eq!(second.id, EngineKind::MariaDb.id());
                } else {
                    pkg.prepare(root, &engine, true).await?;
                }
            } else {
                import_driver(root, &source.join(&pkg.asset), None).await?;
            }
            let driver = pkg.prepare(root, &engine, false).await?;
            assert_eq!(driver.id, engine.id());
            if engine == EngineKind::MySql {
                let alias = maria.prepare(root, &EngineKind::MariaDb, false).await?;
                assert_eq!(alias.executable, driver.executable);
                assert_eq!(alias.id, EngineKind::MariaDb.id());
            }
            if engine == EngineKind::LibSql {
                // Exercise an optional worker without a network service.
                let host = ExtensionHost::with_dirs(root.into(), root.join("extensions"))?;
                host.install_sql_essentials()?;
                let mut profile = ConnectionProfile::new("Sample", engine);
                profile.database = ":memory:".into();
                let session = ExternalProcessSession::connect(&profile, &driver).await?;
                session.execute("CREATE TABLE items (kind TEXT)", 1).await?;
                session
                    .execute("INSERT INTO items VALUES ('a'), ('a'), ('b')", 1)
                    .await?;
                let snippets = host.snippets_for_autocomplete();
                assert_eq!(snippets.len(), 3);
                for (key, _, template) in snippets {
                    let sql = template
                        .replace("table_name", "items")
                        .replace("column_name", "kind");
                    let grid = session.execute(&sql, 25).await?.grid;
                    match key.as_str() {
                        "sample_rows" => assert_eq!(grid.row_count, 3),
                        "duplicate_keys" => assert_eq!(grid.row_count, 1),
                        "group_counts" => {
                            assert_eq!(grid.row_count, 2);
                            assert_eq!(grid.get(0, 1), Some(&Value::I64(2)));
                        }
                        _ => unreachable!(),
                    }
                }
                session.close().await?;
            }
        }
        Ok(())
    }
}
