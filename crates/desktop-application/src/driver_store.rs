//! Native drivers run with the user's privileges. Only the build-time index
//! authorizes executables. A remote catalog cannot change an asset or digest.
use anyhow::{Context, Result, ensure};
use database_domain::EngineKind;
use driver_plugin_sdk::DriverManifest;
use futures::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_DRIVER_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Deserialize)]
pub struct Package {
    asset: String,
    bytes: u64,
    sha256: String,
}

pub fn package(engine: &EngineKind) -> Option<&'static Package> {
    static INDEX: OnceLock<HashMap<String, Package>> = OnceLock::new();
    if matches!(engine, EngineKind::External(_))
        || database_drivers::session_manager::is_builtin(engine)
    {
        return None;
    }
    let family = if *engine == EngineKind::Valkey {
        "redis"
    } else {
        engine.id()
    };
    INDEX
        .get_or_init(|| {
            serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/drivers.json")))
                .expect("packaged driver index")
        })
        .get(family)
}

impl Package {
    pub fn size_label(&self) -> String {
        format!("{:.1} MiB", self.bytes as f64 / 1048576.0)
    }

    pub fn path(&self, root: &Path) -> PathBuf {
        root.join("drivers").join(VERSION).join(&self.asset)
    }

    fn verify(&self, path: &Path) -> Result<()> {
        let info = path.symlink_metadata()?;
        ensure!(
            info.is_file() && info.len() == self.bytes && self.bytes <= MAX_DRIVER_BYTES,
            "Invalid driver file size or type"
        );
        let mut digest = Sha256::new();
        std::io::copy(&mut fs::File::open(path)?, &mut digest)?;
        ensure!(
            hex::encode(digest.finalize()) == self.sha256,
            "Driver checksum mismatch. Remove the damaged driver and reinstall."
        );
        Ok(())
    }

    async fn download(&self, path: &Path) -> Result<()> {
        ensure!(
            self.bytes > 0 && self.bytes <= MAX_DRIVER_BYTES,
            "Unsupported driver size"
        );
        let url = format!(
            "https://github.com/koshdb/kosh/releases/download/v{VERSION}/{}",
            self.asset
        );
        let response = reqwest::Client::builder()
            .user_agent(concat!("Kosh/", env!("CARGO_PKG_VERSION")))
            .https_only(true)
            .timeout(Duration::from_secs(120))
            .build()?
            .get(url)
            .send()
            .await?
            .error_for_status()?;
        let dir = path.parent().context("Missing driver directory")?;
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(".{}.part", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&tmp)?;
        let result: Result<()> = async {
            let mut stream = response.bytes_stream();
            let mut remaining = self.bytes;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                remaining = remaining
                    .checked_sub(chunk.len() as u64)
                    .context("Driver download exceeds its declared size")?;
                file.write_all(&chunk)?;
            }
            file.sync_all()?;
            drop(file);
            self.verify(&tmp)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700))?;
            }
            fs::rename(&tmp, path)?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    pub async fn prepare(
        &self,
        root: &Path,
        engine: &EngineKind,
        consent: bool,
    ) -> Result<DriverManifest> {
        let path = self.path(root);
        if !path.try_exists()? {
            ensure!(consent, "Driver installation needs approval");
            self.download(&path).await?;
        }
        self.verify(&path)?;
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
            supports_sql: !matches!(
                engine,
                EngineKind::Redis | EngineKind::Valkey | EngineKind::MongoDb
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_modified_partial_or_replaced_drivers() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let path = root.join("binary");
        let package = Package {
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
}
