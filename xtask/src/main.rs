mod smoke;

use anyhow::{Context, Result, bail, ensure};
use digest_io::IoWrapper;
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

// This order is also the canonical order in the release index.
const FAMILIES: &[(&str, &str)] = &[
    ("mysql", "driver-mysql"),
    ("postgresql", "driver-postgres"),
    ("libsql", "driver-libsql,driver-sqlite"),
    ("duckdb", "driver-duckdb"),
    ("mongodb", "driver-mongodb"),
    ("redis", "driver-redis"),
    ("clickhouse", "driver-clickhouse"),
    ("sqlserver", "driver-mssql"),
    ("s3", "driver-s3"),
    ("rabbitmq", "driver-rabbitmq"),
    ("jenkins", "driver-jenkins"),
    ("kubernetes", "driver-kubernetes"),
];
const VERSION: &str = env!("CARGO_PKG_VERSION");
const USAGE: &str =
    "cargo xtask <build|verify> [--target TRIPLE] [--only FAMILY ...] or cargo xtask smoke";

#[derive(PartialEq)]
enum Action {
    Build,
    Verify,
    Smoke,
}

struct Options {
    action: Action,
    target: Option<String>,
    families: Vec<&'static str>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let action = match args.next().as_deref() {
            Some("build") => Action::Build,
            Some("verify") => Action::Verify,
            Some("smoke") if args.next().is_none() => Action::Smoke,
            _ => bail!(USAGE),
        };
        let mut target = None;
        let mut families = Vec::new();
        let mut args = args.peekable();
        while let Some(option) = args.next() {
            match option.as_str() {
                "--target" if target.is_none() => {
                    let value = args.next().context("Missing target triple")?;
                    ensure!(
                        value.split('-').count() >= 3
                            && value.split('-').all(|part| !part.is_empty()
                                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')),
                        "Invalid target triple"
                    );
                    target = Some(value);
                }
                "--only" if families.is_empty() => {
                    while args.peek().is_some_and(|arg| !arg.starts_with("--")) {
                        let name = args.next().unwrap();
                        let &(family, _) = FAMILIES
                            .iter()
                            .find(|(id, _)| *id == name)
                            .with_context(|| format!("Unknown driver family {name}"))?;
                        ensure!(
                            !families.contains(&family),
                            "Duplicate driver family {family}"
                        );
                        families.push(family);
                    }
                    ensure!(
                        !families.is_empty(),
                        "Specify at least one family after --only"
                    );
                }
                _ => bail!(USAGE),
            }
        }
        if families.is_empty() {
            families.extend(FAMILIES.iter().map(|&(name, _)| name));
        }
        Ok(Self {
            action,
            target,
            families,
        })
    }
}

fn host() -> Result<String> {
    let out = Command::new("rustc").arg("-vV").output()?;
    ensure!(out.status.success(), "Cannot read rustc host");
    String::from_utf8(out.stdout)?
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
        .context("Missing rustc host")
}

fn asset_name(name: &str, target: &str) -> String {
    let suffix = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    format!("kosh-driver-{name}-{VERSION}-{target}{suffix}")
}

fn build(name: &str, target: &str, output: &Path) -> Result<()> {
    let &(_, features) = FAMILIES
        .iter()
        .find(|(id, _)| *id == name)
        .context("Unknown family")?;
    // Ask Cargo for the executable path, including custom CARGO_TARGET_DIR layouts.
    let out = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "--release",
            "--target",
            target,
            "--message-format=json-render-diagnostics",
            "-p",
            "database-drivers",
            "--bin",
            "kosh-driver",
            "--no-default-features",
            "--features",
            features,
        ])
        .stderr(Stdio::inherit())
        .output()?;
    ensure!(out.status.success(), "Build failed for {name}");
    let mut source = None;
    for line in out.stdout.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
        let msg: serde_json::Value = serde_json::from_slice(line)?;
        if msg["reason"] == "compiler-artifact" && msg["target"]["name"] == "kosh-driver" {
            source = msg["executable"].as_str().map(PathBuf::from);
        }
    }
    let source = source.context("Cargo did not emit the driver binary")?;
    let path = output.join(asset_name(name, target));
    let tmp = output.join(format!(".{name}-{}.part", std::process::id()));
    fs::copy(source, &tmp)?;
    fs::rename(tmp, path)?;
    Ok(())
}

#[derive(Serialize)]
struct Entry {
    sha256: String,
    bytes: u64,
    asset: String,
}

// Generate the expected index from canonical names and local files. Verification
// never executes an artifact or follows a filename supplied by the manifest.
fn index(dir: &Path, target: &str, families: &[&str]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut serializer = serde_json::Serializer::pretty(&mut bytes);
    let mut map = serializer.serialize_map(Some(families.len()))?;
    for &name in families {
        let asset = asset_name(name, target);
        let path = dir.join(&asset);
        let info = path
            .symlink_metadata()
            .with_context(|| format!("Missing {asset}"))?;
        ensure!(
            info.is_file() && (1..=64 * 1024 * 1024).contains(&info.len()),
            "Invalid type or size for {asset}"
        );
        let mut digest = IoWrapper(Sha256::new());
        let mut file = fs::File::open(&path)?.take(info.len() + 1);
        let size = io::copy(&mut file, &mut digest)?;
        ensure!(size == info.len(), "File changed during verification");
        map.serialize_entry(
            name,
            &Entry {
                sha256: hex::encode(digest.0.finalize()),
                bytes: size,
                asset,
            },
        )?;
    }
    map.end()?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn main() -> Result<()> {
    let options = Options::parse(env::args().skip(1))?;
    let target = match options.target {
        Some(target) => target,
        None => host()?,
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    env::set_current_dir(root)?;
    let dir = root.join("dist/drivers");
    let manifest = dir.join(format!("kosh-drivers-{VERSION}-{target}.json"));
    if options.action == Action::Build {
        fs::create_dir_all(&dir)?;
        for name in &options.families {
            build(name, &target, &dir)?;
        }
        let tmp = manifest.with_extension(format!("{}.part", std::process::id()));
        fs::write(&tmp, index(&dir, &target, &options.families)?)?;
        fs::rename(tmp, &manifest)?;
    } else {
        let expected = index(&dir, &target, &options.families)?;
        let metadata = manifest.symlink_metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.len() == expected.len() as u64
                && fs::read(&manifest)? == expected,
            "Driver index mismatch"
        );
    }
    if options.action == Action::Smoke {
        smoke::run(&dir, &target)?;
    }
    println!(
        "Packages {} · {}",
        options.families.len(),
        manifest.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &str) -> Result<Options> {
        Options::parse(args.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn families_and_platforms() {
        assert_eq!(options("build").unwrap().families.len(), 12);
        let subset = options("verify --only mysql redis --target x86_64-pc-windows-msvc").unwrap();
        assert!(subset.action == Action::Verify);
        assert!(options("smoke").unwrap().action == Action::Smoke);
        assert!(options("smoke --only mysql").is_err());
        assert_eq!(subset.families, ["mysql", "redis"]);
        assert_eq!(
            asset_name("redis", &subset.target.unwrap()),
            format!("kosh-driver-redis-{VERSION}-x86_64-pc-windows-msvc.exe")
        );
        for invalid in [
            "build --only",
            "verify --only sqlite",
            "build --only mysql mysql",
            "build --target ../other",
            "build --target x-y-../z",
            "deploy",
        ] {
            assert!(options(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn hashes_exact_bytes_and_rejects_missing_or_empty_files() -> Result<()> {
        let dir = env::temp_dir().join(format!("kosh-drivers-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let target = "aarch64-apple-darwin";
        let families = ["mysql"];
        let name = asset_name("mysql", target);
        let file = dir.join(&name);
        assert!(index(&dir, target, &families).is_err());
        fs::write(&file, b"")?;
        assert!(index(&dir, target, &families).is_err());
        fs::write(&file, b"abc")?;
        let expected = index(&dir, target, &families)?;
        let entry: serde_json::Value = serde_json::from_slice(&expected)?;
        assert_eq!(entry["mysql"]["bytes"], 3);
        assert_eq!(entry["mysql"]["asset"], name);
        assert_eq!(
            entry["mysql"]["sha256"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        fs::write(&file, b"abd")?;
        assert_ne!(index(&dir, target, &families)?, expected);
        let data = vec![0x5a; 128 * 1024 + 1];
        fs::write(&file, &data)?;
        let entry: serde_json::Value = serde_json::from_slice(&index(&dir, target, &families)?)?;
        assert_eq!(entry["mysql"]["bytes"], data.len());
        assert_eq!(entry["mysql"]["sha256"], hex::encode(Sha256::digest(&data)));
        fs::remove_file(file)?;
        fs::remove_dir(dir)?;
        Ok(())
    }
}
