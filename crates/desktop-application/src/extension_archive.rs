//! Import a declarative package from a single GitHub source repository.
use anyhow::{Context, Result, ensure};
use extension_runtime::{ExtensionHost, ExtensionManifest};
use futures::StreamExt;
use std::{
    fs,
    io::{Read, Write},
    path::Component,
    time::Duration,
};

const LIMIT: u64 = 16 * 1024 * 1024;

fn repository(source: &str) -> Result<(&str, &str)> {
    let raw = source.trim().trim_end_matches('/');
    let path = ["https://github.com/", "http://github.com/", "github.com/"]
        .iter()
        .find_map(|p| raw.strip_prefix(p))
        .unwrap_or(raw);
    let (owner, repo) = path
        .split_once('/')
        .context("Enter a GitHub owner/repository or local folder")?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    for name in [owner, repo] {
        ensure!(
            !matches!(name, "" | "." | "..")
                && name.len() <= 100
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
            "Expected a GitHub repository URL without a branch, path or query"
        );
    }
    Ok((owner, repo))
}

fn unpack(reader: impl Read, host: &ExtensionHost) -> Result<ExtensionManifest> {
    let tmp = tempfile::tempdir()?;
    let mut manifest = None;
    let gz = flate2::read::GzDecoder::new(reader);
    let mut archive = tar::Archive::new(gz.take(LIMIT + 1));
    let mut remaining = LIMIT;
    for (i, entry) in archive.entries()?.enumerate() {
        ensure!(i < 1024, "Repository has more than 1024 entries");
        let mut entry = entry?;
        let path = entry.path()?;
        ensure!(
            path.components().count() <= 16
                && path.components().all(|c| matches!(c, Component::Normal(_))),
            "Expected a relative repository path"
        );
        let target = tmp.path().join(path.as_ref());
        if entry.header().entry_type().is_dir() {
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file(),
            "Linked or special files are unsupported"
        );
        remaining = remaining
            .checked_sub(entry.size())
            .context("Expanded repository exceeds 16 MiB")?;
        let parent = target.parent().context("Missing parent directory")?;
        // Check every depth. In a multi-package repository an example may
        // sit closer to the root than the real plugin.
        if path.ends_with("extension.toml") {
            ensure!(
                manifest.replace(parent.to_owned()).is_none(),
                "Multiple packages found. Select a local folder."
            );
        }
        fs::create_dir_all(parent)?;
        let mut file = fs::File::create_new(&target)?;
        let copied = std::io::copy(&mut entry, &mut file)?;
        ensure!(copied == entry.size(), "Incomplete file in GitHub archive");
    }
    // Read the end marker and gzip checksum before publishing any files.
    let mut gz = archive.into_inner();
    std::io::copy(&mut gz, &mut std::io::sink())?;
    ensure!(gz.limit() != 0, "Expanded repository exceeds 16 MiB");
    host.install_remote_data(&manifest.context("No extension.toml found in repository")?)
}

pub async fn install(source: &str, host: &ExtensionHost) -> Result<ExtensionManifest> {
    let (owner, repo) = repository(source)?;
    let client = reqwest::Client::builder()
        .user_agent("Kosh-Extension-Installer")
        .https_only(true)
        .timeout(Duration::from_secs(30))
        .build()?;
    for branch in ["main", "master"] {
        let url = format!("https://codeload.github.com/{owner}/{repo}/tar.gz/refs/heads/{branch}");
        let response = client.get(url).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            continue;
        }
        let mut stream = response.error_for_status()?.bytes_stream();
        let mut tmp = tempfile::tempfile()?;
        let mut remaining = LIMIT;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .context("Repository download exceeds 16 MiB")?;
            tmp.write_all(&chunk)?;
        }
        std::io::Seek::rewind(&mut tmp)?;
        return unpack(tmp, host);
    }
    anyhow::bail!("No main or master branch found for {owner}/{repo}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    fn archive(files: &[(&str, &str)]) -> Result<Vec<u8>> {
        let mut out = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            out.append_data(&mut header, path, data.as_bytes())?;
        }
        Ok(out.into_inner()?.finish()?)
    }

    #[test]
    fn accepts_only_whole_repository_names() -> Result<()> {
        assert_eq!(
            repository("https://github.com/owner/pack.git/")?,
            ("owner", "pack")
        );
        for bad in [
            "owner",
            "../pack",
            "owner/repo#branch",
            "owner/pack/tree/main",
            "file:///dir",
            "owner/..",
        ] {
            assert!(repository(bad).is_err());
        }
        Ok(())
    }

    #[test]
    fn validates_whole_archive_before_enabling_a_package() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let host = ExtensionHost::with_dirs(dir.path().into(), dir.path().join("extensions"))?;
        let manifest = "repo-main/extension.toml";
        let shipped = include_str!("../../../packaging/extensions/sql-essentials/extension.toml");
        let script = archive(&[
            (manifest, extension_runtime::STARTER_EXTENSION_TOML),
            ("repo-main/init.rhai", "kosh::log(\"started\");"),
        ])?;
        let ambiguous = archive(&[
            ("repo-main/examples/extension.toml", shipped),
            ("repo-main/plugins/sql-essentials/extension.toml", shipped),
        ])?;
        let valid = archive(&[("repo-main/plugins/sql-essentials/extension.toml", shipped)])?;
        for bad in [script.as_slice(), &ambiguous, &valid[..valid.len() - 4]] {
            assert!(unpack(bad, &host).is_err());
            assert!(host.loaded_extensions().iter().all(|ext| ext.is_builtin));
            assert!(host.logs().is_empty());
        }
        unpack(valid.as_slice(), &host)?;
        assert_eq!(host.snippets_for_autocomplete().len(), 3);
        Ok(())
    }
}
