//! Verify one artifact against an independently trusted length and SHA-256.
//! A successful comparison establishes integrity, not permission to run code.
use anyhow::{Result, ensure};
use digest_io::IoWrapper;
use sha2::{Digest, Sha256};
use std::{fs, io::Read, path::Path};

pub const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;

pub fn verify_file(path: &Path, bytes: u64, sha256: &str) -> Result<()> {
    ensure!(
        (1..=MAX_PACKAGE_BYTES).contains(&bytes),
        "Invalid package size"
    );
    ensure!(
        sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid package digest"
    );
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Expected a regular package file"
    );
    let file = fs::File::open(path)?;
    ensure!(file.metadata()?.len() == bytes, "Unexpected package length");
    let mut hash = IoWrapper(Sha256::new());
    let read = std::io::copy(&mut file.take(bytes + 1), &mut hash)?;
    ensure!(
        read == bytes && hex::encode(hash.0.finalize()).eq_ignore_ascii_case(sha256),
        "Package checksum mismatch. Remove the damaged file and reinstall."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_only_matching_artifacts() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let file = file.as_path();
        let data = fs::read(file).unwrap();
        let bytes = data.len() as u64;
        let digest = hex::encode(Sha256::digest(&data));
        verify_file(file, bytes, &digest).unwrap();
        verify_file(file, bytes, &digest.to_ascii_uppercase()).unwrap();
        for size in [0, bytes + 1, bytes - 1, MAX_PACKAGE_BYTES + 1] {
            assert!(verify_file(file, size, &digest).is_err());
        }
        for bad in ["0".repeat(64), "z".repeat(64), String::new()] {
            assert!(verify_file(file, bytes, &bad).is_err());
        }
        assert!(verify_file(Path::new("."), bytes, &digest).is_err());
    }
}
