#[path = "src/package_integrity.rs"]
mod package_integrity;

use anyhow::{Context, ensure};
use std::path::Path;

// Never publish an installer whose embedded download list is incomplete,
// points at a different release, or disagrees with the upload directory.
fn verified_index(dir: &Path, target: &str) -> anyhow::Result<Vec<u8>> {
    const REQUIRED: &[&str] = &[
        "mysql",
        "postgresql",
        "libsql",
        "duckdb",
        "mongodb",
        "redis",
        "clickhouse",
        "sqlserver",
        "s3",
        "rabbitmq",
        "jenkins",
        "kubernetes",
    ];
    let version = env!("CARGO_PKG_VERSION");
    let index = dir.join(format!("kosh-drivers-{version}-{target}.json"));
    println!("cargo:rerun-if-changed={}", index.display());
    let data = std::fs::read(&index).with_context(|| format!("Build {} first", index.display()))?;
    let entries: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&data)?;
    ensure!(entries.len() == REQUIRED.len(), "Unexpected driver count");
    let suffix = if target.contains("-windows-") {
        ".exe"
    } else {
        ""
    };
    for family in REQUIRED {
        let entry = entries
            .get(*family)
            .with_context(|| format!("Missing {family} driver"))?;
        let asset = format!("kosh-driver-{family}-{version}-{target}{suffix}");
        ensure!(entry["asset"] == asset, "Expected driver asset {asset}");
        let path = dir.join(&asset);
        println!("cargo:rerun-if-changed={}", path.display());
        package_integrity::verify_file(
            &path,
            entry["bytes"].as_u64().context("Missing driver size")?,
            entry["sha256"]
                .as_str()
                .context("Missing driver checksum")?,
        )
        .with_context(|| format!("Invalid driver {asset}"))?;
    }
    Ok(data)
}

fn main() {
    use std::{env, fs, path::PathBuf};
    println!("cargo:rerun-if-env-changed=KOSH_DRIVER_DIR");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("drivers.json");
    let target = env::var("TARGET").unwrap();
    // GPUI draws the first frame synchronously while creating another
    // native window. Reserve room for the nested layout on the UI thread.
    // MSVC commits these pages on demand, including in debug builds.
    if target.ends_with("-windows-msvc") {
        println!("cargo:rustc-link-arg-bin=kosh=/STACK:8388608");
        println!("cargo:rustc-link-arg-examples=/STACK:8388608");
    }
    println!("cargo:rustc-env=KOSH_TARGET={target}");
    if let Some(dir) = env::var_os("KOSH_DRIVER_DIR") {
        println!("cargo:rerun-if-changed=src/package_integrity.rs");
        let data = verified_index(Path::new(&dir), &target).expect("Invalid Kosh driver bundle");
        fs::write(output, data).unwrap();
    } else {
        fs::write(output, "{}").unwrap();
    }
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=../../packaging/windows/kosh.rc");
        println!("cargo:rerun-if-changed=../../packaging/assets/kosh.ico");
        let _ = embed_resource::compile("../../packaging/windows/kosh.rc", embed_resource::NONE);
    }
}
