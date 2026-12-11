use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use futures::StreamExt as _;
use parking_lot::Mutex;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tar::Archive;

const DEFAULT_RELEASES_API_URL: &str = "https://api.github.com/repos/koshdb/kosh/releases?per_page=10";
const FALLBACK_MANIFEST_URL: &str = "https://kosh.cc.cd/release-manifest.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub title: String,
    pub release_notes: String,
    pub published_at: String,
    pub html_url: String,
    pub prerelease: bool,
    pub asset_name: String,
    pub download_url: String,
    pub expected_sha256: Option<String>,
    pub asset_size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate {
        checked_at: String,
        latest_version: String,
    },
    UpdateAvailable(ReleaseInfo),
    Downloading {
        version: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        fraction: Option<f32>,
    },
    Verifying {
        version: String,
    },
    Installing {
        version: String,
    },
    ReadyToRestart {
        version: String,
        tag_name: String,
        release_notes: String,
        html_url: String,
        staged_path: String,
        auto_relaunched: bool,
    },
    Errored {
        message: String,
    },
}

impl UpdateStatus {
    pub fn short_label(&self) -> String {
        match self {
            Self::Idle => "Updates: Idle".to_string(),
            Self::Checking => "Checking updates...".to_string(),
            Self::UpToDate { latest_version, .. } => format!("Up to date (v{latest_version})"),
            Self::UpdateAvailable(r) => format!("Update v{} available", r.version),
            Self::Downloading {
                version,
                downloaded_bytes,
                total_bytes,
                fraction,
            } => {
                if let Some(f) = fraction {
                    format!("Updating v{version}: {:.0}%", (f * 100.0).clamp(0.0, 100.0))
                } else {
                    format!(
                        "Updating v{version}: {:.1} MB",
                        *downloaded_bytes as f64 / (1024.0 * 1024.0)
                    )
                }
                .tap_total(*downloaded_bytes, *total_bytes)
            }
            Self::Verifying { version } => format!("Verifying v{version} SHA-256..."),
            Self::Installing { version } => format!("Installing v{version}..."),
            Self::ReadyToRestart { version, .. } => format!("Restart to run v{version}"),
            Self::Errored { .. } => "Update check failed".to_string(),
        }
    }
}

trait StrProgressExt {
    fn tap_total(self, downloaded: u64, total: Option<u64>) -> String;
}

impl StrProgressExt for String {
    fn tap_total(self, downloaded: u64, total: Option<u64>) -> String {
        if let Some(t) = total
            && t > 0
        {
            let dl_mb = downloaded as f64 / (1024.0 * 1024.0);
            let tot_mb = t as f64 / (1024.0 * 1024.0);
            return format!("{self} ({dl_mb:.1}/{tot_mb:.1} MB)");
        }
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UpdaterPersistedState {
    pub last_seen_version: Option<String>,
    pub pending_release_notes: Option<(String, String, String)>, // (version, html_url, markdown)
    pub last_checked_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PostUpdateNotes {
    pub version: String,
    pub previous_version: Option<String>,
    pub html_url: String,
    pub release_notes: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    published_at: String,
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FallbackManifest {
    version: String,
    tag: String,
    release_url: String,
    checksums_url: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    sha256: HashMap<String, String>,
    #[serde(default)]
    artifacts: HashMap<String, Vec<String>>,
}

pub struct AutoUpdater {
    state_path: PathBuf,
    staging_dir: PathBuf,
    current_version: String,
    status: Mutex<UpdateStatus>,
    persisted: Mutex<UpdaterPersistedState>,
}

impl AutoUpdater {
    pub fn new(config_dir: &Path, current_version: impl Into<String>) -> Arc<Self> {
        let state_path = config_dir.join("updater_state.json");
        let staging_dir = config_dir.join("updates");
        let _ = fs::create_dir_all(&staging_dir);

        let persisted: UpdaterPersistedState = fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        Arc::new(Self {
            state_path,
            staging_dir,
            current_version: current_version.into(),
            status: Mutex::new(UpdateStatus::Idle),
            persisted: Mutex::new(persisted),
        })
    }

    pub fn current_version(&self) -> &str {
        &self.current_version
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.lock().clone()
    }

    pub fn set_status(&self, status: UpdateStatus) {
        *self.status.lock() = status;
    }

    /// Detects whether the app was just upgraded or launched on a new version and
    /// prepares automatic release notes to display to the user.
    pub fn check_post_update_notes(&self) -> Option<PostUpdateNotes> {
        let mut p = self.persisted.lock();
        if let Some((ver, html_url, notes)) = p.pending_release_notes.take() {
            let prev = p.last_seen_version.clone();
            p.last_seen_version = Some(self.current_version.clone());
            Self::save_state(&self.state_path, &p);
            if ver == self.current_version
                || parse_semver_relaxed(&self.current_version).ok()
                    == parse_semver_relaxed(&ver).ok()
            {
                return Some(PostUpdateNotes {
                    version: self.current_version.clone(),
                    previous_version: prev,
                    html_url,
                    release_notes: notes,
                });
            }
        }

        if let Some(prev) = p.last_seen_version.clone() {
            if prev != self.current_version {
                p.last_seen_version = Some(self.current_version.clone());
                Self::save_state(&self.state_path, &p);
                return Some(PostUpdateNotes {
                    version: self.current_version.clone(),
                    previous_version: Some(prev),
                    html_url: format!(
                        "https://github.com/koshdb/kosh/releases/tag/v{}",
                        self.current_version
                    ),
                    release_notes: default_release_notes(&self.current_version),
                });
            }
        } else {
            p.last_seen_version = Some(self.current_version.clone());
            Self::save_state(&self.state_path, &p);
        }
        None
    }

    pub fn record_pending_notes(&self, info: &ReleaseInfo) {
        let mut p = self.persisted.lock();
        p.pending_release_notes = Some((
            info.version.clone(),
            info.html_url.clone(),
            info.release_notes.clone(),
        ));
        Self::save_state(&self.state_path, &p);
    }

    fn save_state(path: &Path, state: &UpdaterPersistedState) {
        if let Ok(json) = serde_json::to_string_pretty(state) {
            let _ = fs::write(path, json);
        }
    }

    fn build_http_client(&self) -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .user_agent(format!("Kosh/{}", self.current_version))
            .timeout(std::time::Duration::from_secs(180))
            .connect_timeout(std::time::Duration::from_secs(12))
            .build()
            .context("Failed building updater HTTP client")
    }

    pub async fn check_for_updates(&self, include_beta: bool) -> Result<Option<ReleaseInfo>> {
        self.set_status(UpdateStatus::Checking);
        let client = self.build_http_client()?;
        let api_url = std::env::var("KOSH_RELEASE_API_URL")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_RELEASES_API_URL.to_string());

        let current_ver = parse_semver_relaxed(&self.current_version)?;

        let releases_res = client
            .get(&api_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await;

        let candidate: Option<ReleaseInfo> = match releases_res {
            Ok(resp) if resp.status().is_success() => {
                let releases: Vec<GhRelease> = resp
                    .json()
                    .await
                    .context("Failed parsing GitHub releases response")?;
                let mut best: Option<(Version, ReleaseInfo, Option<String>)> = None;
                for rel in releases {
                    if rel.draft || (rel.prerelease && !include_beta) {
                        continue;
                    }
                    let Ok(ver) = parse_semver_relaxed(&rel.tag_name) else {
                        continue;
                    };
                    let Some(asset) = select_platform_asset(&rel.assets) else {
                        continue;
                    };
                    let sums_url = rel
                        .assets
                        .iter()
                        .find(|a| a.name == "SHA256SUMS.txt")
                        .map(|a| a.browser_download_url.clone());

                    let replace = best
                        .as_ref()
                        .is_none_or(|(best_ver, _, _)| ver > *best_ver);
                    if replace {
                        let notes = if rel.body.trim().is_empty() {
                            default_release_notes(&ver.to_string())
                        } else {
                            rel.body.clone()
                        };
                        let info = ReleaseInfo {
                            version: ver.to_string(),
                            tag_name: rel.tag_name,
                            title: if rel.name.is_empty() {
                                format!("Kosh v{ver}")
                            } else {
                                rel.name
                            },
                            release_notes: notes,
                            published_at: rel.published_at,
                            html_url: rel.html_url,
                            prerelease: rel.prerelease,
                            asset_name: asset.name.clone(),
                            download_url: asset.browser_download_url.clone(),
                            expected_sha256: None,
                            asset_size_bytes: if asset.size > 0 { Some(asset.size) } else { None },
                        };
                        best = Some((ver, info, sums_url));
                    }
                }

                if let Some((ver, mut info, sums_url)) = best {
                    if ver > current_ver {
                        if let Some(surl) = sums_url
                            && let Ok(sum_text) = fetch_text_with_timeout(&client, &surl).await
                        {
                            info.expected_sha256 =
                                lookup_sha256_in_sums(&sum_text, &info.asset_name);
                        }
                        Some(info)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => {
                // Fallback to static release manifest hosted on kosh.cc.cd
                let resp = client
                    .get(FALLBACK_MANIFEST_URL)
                    .send()
                    .await
                    .context("Failed reaching update feed")?;
                if !resp.status().is_success() {
                    bail!("Update server returned HTTP {}", resp.status());
                }
                let mf: FallbackManifest = resp
                    .json()
                    .await
                    .context("Failed parsing fallback release manifest")?;
                if mf.prerelease && !include_beta {
                    None
                } else if parse_semver_relaxed(&mf.version)? > current_ver {
                    let dl_url = select_manifest_url(&mf.artifacts)
                        .context("No matching platform installer in release manifest")?;
                    let asset_name = dl_url.rsplit('/').next().unwrap_or("kosh-update").to_string();
                    let expected_sha256 = mf
                        .sha256
                        .get(&asset_name)
                        .filter(|h| h.len() == 64)
                        .cloned()
                        .or(if let Some(surl) = mf.checksums_url {
                            fetch_text_with_timeout(&client, &surl)
                                .await
                                .ok()
                                .and_then(|s| lookup_sha256_in_sums(&s, &asset_name))
                        } else {
                            None
                        });
                    let release_notes = mf
                        .notes
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| default_release_notes(&mf.version));
                    Some(ReleaseInfo {
                        version: mf.version.clone(),
                        tag_name: mf.tag,
                        title: format!("Kosh v{}", mf.version),
                        release_notes,
                        published_at: String::new(),
                        html_url: mf.release_url,
                        prerelease: mf.prerelease,
                        asset_name,
                        download_url: dl_url,
                        expected_sha256,
                        asset_size_bytes: None,
                    })
                } else {
                    None
                }
            }
        };

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        {
            let mut p = self.persisted.lock();
            p.last_checked_at = Some(now.clone());
            Self::save_state(&self.state_path, &p);
        }

        if let Some(info) = candidate {
            self.set_status(UpdateStatus::UpdateAvailable(info.clone()));
            Ok(Some(info))
        } else {
            self.set_status(UpdateStatus::UpToDate {
                checked_at: now,
                latest_version: self.current_version.clone(),
            });
            Ok(None)
        }
    }

    pub async fn download_and_install(
        &self,
        info: &ReleaseInfo,
        on_progress: impl Fn(UpdateStatus) + Send + Sync,
    ) -> Result<UpdateStatus> {
        let initial = UpdateStatus::Downloading {
            version: info.version.clone(),
            downloaded_bytes: 0,
            total_bytes: info.asset_size_bytes,
            fraction: Some(0.0),
        };
        self.set_status(initial.clone());
        on_progress(initial);

        let client = self.build_http_client()?;
        let resp = client
            .get(&info.download_url)
            .send()
            .await
            .with_context(|| format!("Failed downloading {}", info.download_url))?;
        if !resp.status().is_success() {
            bail!("Download failed with HTTP {}", resp.status());
        }

        let total_bytes = resp.content_length().or(info.asset_size_bytes);
        let ver_dir = self.staging_dir.join(&info.tag_name);
        let _ = fs::remove_dir_all(&ver_dir);
        fs::create_dir_all(&ver_dir)?;
        let archive_path = ver_dir.join(&info.asset_name);

        let mut file = File::create(&archive_path)?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut last_reported_pct = 0u64;

        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.context("Stream error during update download")?;
            file.write_all(&chunk)?;
            hasher.update(&chunk);
            downloaded += chunk.len() as u64;

            let frac = total_bytes
                .filter(|&t| t > 0)
                .map(|t| (downloaded as f32 / t as f32).clamp(0.0, 1.0));
            let pct = frac.map(|f| (f * 100.0) as u64).unwrap_or(0);
            if pct >= last_reported_pct + 2 || Some(downloaded) == total_bytes {
                last_reported_pct = pct;
                let st = UpdateStatus::Downloading {
                    version: info.version.clone(),
                    downloaded_bytes: downloaded,
                    total_bytes,
                    fraction: frac,
                };
                self.set_status(st.clone());
                on_progress(st);
            }
        }
        file.flush()?;
        drop(file);

        // Verify cryptographic SHA-256 digest before touching executable files
        let verifying = UpdateStatus::Verifying {
            version: info.version.clone(),
        };
        self.set_status(verifying.clone());
        on_progress(verifying);

        let digest_hex = hex::encode(hasher.finalize());
        if let Some(expected) = &info.expected_sha256
            && !expected.eq_ignore_ascii_case(&digest_hex)
        {
            let _ = fs::remove_file(&archive_path);
            bail!(
                "SHA-256 mismatch for {}! Expected {}, got {}",
                info.asset_name,
                expected,
                digest_hex
            );
        }

        let installing = UpdateStatus::Installing {
            version: info.version.clone(),
        };
        self.set_status(installing.clone());
        on_progress(installing);

        let (staged_path, auto_relaunched) =
            stage_or_apply_update(&archive_path, &ver_dir, info)?;

        self.record_pending_notes(info);
        let ready = UpdateStatus::ReadyToRestart {
            version: info.version.clone(),
            tag_name: info.tag_name.clone(),
            release_notes: info.release_notes.clone(),
            html_url: info.html_url.clone(),
            staged_path: staged_path.display().to_string(),
            auto_relaunched,
        };
        self.set_status(ready.clone());
        on_progress(ready.clone());
        Ok(ready)
    }
}

async fn fetch_text_with_timeout(client: &reqwest::Client, url: &str) -> Result<String> {
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status());
    }
    Ok(resp.text().await?)
}

pub fn parse_semver_relaxed(raw: &str) -> Result<Version> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    Version::parse(clean).with_context(|| format!("Invalid semver version string: '{raw}'"))
}

pub fn lookup_sha256_in_sums(sums_text: &str, asset_name: &str) -> Option<String> {
    for line in sums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(file) = parts.next() else { continue };
        let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
        if base == asset_name && hash.len() == 64 {
            return Some(hash.to_string());
        }
    }
    None
}

fn select_platform_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    let preferred = preferred_asset_suffixes();
    for pat in preferred {
        if let Some(a) = assets.iter().find(|a| a.name.ends_with(pat)) {
            return Some(a);
        }
    }
    None
}

fn manifest_candidate_keys() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            &["macos_arm64", "macos"]
        } else {
            &["macos_x64", "macos"]
        }
    } else if cfg!(target_os = "windows") {
        if cfg!(target_arch = "aarch64") {
            &["windows_arm64", "windows"]
        } else {
            &["windows_x64", "windows"]
        }
    } else if cfg!(target_arch = "aarch64") {
        &["linux_arm64", "linux"]
    } else {
        &["linux_x64", "linux"]
    }
}

fn select_manifest_url(map: &HashMap<String, Vec<String>>) -> Option<String> {
    for key in manifest_candidate_keys() {
        if let Some(urls) = map.get(*key) {
            for suffix in preferred_asset_suffixes() {
                if let Some(u) = urls.iter().find(|u| u.ends_with(suffix)) {
                    return Some(u.clone());
                }
            }
            if let Some(first) = urls.first() {
                return Some(first.clone());
            }
        }
    }
    None
}

fn preferred_asset_suffixes() -> Vec<&'static str> {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            vec![
                "-macos-universal.tar.gz",
                "-aarch64-apple-darwin.tar.gz",
                "-universal.dmg",
            ]
        } else {
            vec![
                "-macos-universal.tar.gz",
                "-x86_64-apple-darwin.tar.gz",
                "-universal.dmg",
            ]
        }
    } else if cfg!(target_os = "windows") {
        if cfg!(target_arch = "aarch64") {
            vec!["-aarch64-windows.zip", "-aarch64.msi"]
        } else {
            vec!["-x86_64-windows.zip", "-x86_64-setup.exe", "-x86_64.msi"]
        }
    } else if cfg!(target_arch = "aarch64") {
        vec!["-aarch64.AppImage", "-aarch64-unknown-linux-gnu.tar.gz"]
    } else {
        vec!["-x86_64.AppImage", "-x86_64-unknown-linux-gnu.tar.gz"]
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".kosh_write_probe_{}", std::process::id()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "macos")]
fn can_replace_macos_bundle(app_bundle: &Path) -> bool {
    let raw = app_bundle.to_string_lossy();
    if raw.starts_with("/Volumes/") || raw.contains("/AppTranslocation/") {
        return false;
    }
    let Some(parent) = app_bundle.parent() else {
        return false;
    };
    is_dir_writable(parent) && is_dir_writable(app_bundle)
}

#[cfg(unix)]
fn find_extracted_binary(dir: &Path, bin_name: &str) -> Option<PathBuf> {
    let direct = dir.join(bin_name);
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir()
                && let Some(found) = find_extracted_binary(&p, bin_name)
            {
                return Some(found);
            }
        }
    }
    None
}

fn stage_or_apply_update(
    archive_path: &Path,
    staging_dir: &Path,
    _info: &ReleaseInfo,
) -> Result<(PathBuf, bool)> {
    let name = archive_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();

    if name.ends_with(".tar.gz") {
        let extract_dir = staging_dir.join("extracted");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir)?;
        let f = File::open(archive_path)?;
        let gz = GzDecoder::new(f);
        let mut ar = Archive::new(gz);
        ar.unpack(&extract_dir)
            .context("Failed extracting update .tar.gz archive")?;

        #[cfg(target_os = "macos")]
        {
            if let Some(new_app) = find_first_app_bundle(&extract_dir) {
                if let Ok(exe) = std::env::current_exe()
                    && let Some(cur_app) = find_enclosing_app_bundle(&exe)
                    && can_replace_macos_bundle(&cur_app)
                {
                    let script_path = staging_dir.join("apply_update.sh");
                    let log_path = staging_dir.join("apply_update.log");
                    let pid = std::process::id();
                    let script = format!(
                        "#!/bin/sh\n\
                         exec >\"{log}\" 2>&1\n\
                         while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
                         rm -rf \"{cur}.prev\" 2>/dev/null || true\n\
                         if mv \"{cur}\" \"{cur}.prev\" && ditto \"{new}\" \"{cur}\"; then\n\
                           xattr -cr \"{cur}\" 2>/dev/null || true\n\
                           rm -rf \"{cur}.prev\" 2>/dev/null || true\n\
                           open -n \"{cur}\"\n\
                         else\n\
                           rm -rf \"{cur}\" 2>/dev/null || true\n\
                           mv \"{cur}.prev\" \"{cur}\" 2>/dev/null || true\n\
                           open -n \"{new}\"\n\
                         fi\n",
                        log = log_path.display(),
                        cur = cur_app.display(),
                        new = new_app.display(),
                    );
                    fs::write(&script_path, script)?;
                    std::process::Command::new("sh")
                        .arg(&script_path)
                        .spawn()
                        .context("Failed launching macOS update swap script")?;
                    return Ok((cur_app, true));
                }
                return Ok((new_app, false));
            }
            if let Some(new_bin) = find_extracted_binary(&extract_dir, "kosh") {
                if let Ok(cur_exe) = std::env::current_exe()
                    && find_enclosing_app_bundle(&cur_exe).is_none()
                    && let Some(parent) = cur_exe.parent()
                    && is_dir_writable(parent)
                {
                    let script_path = staging_dir.join("apply_update.sh");
                    let pid = std::process::id();
                    let script = format!(
                        "#!/bin/sh\n\
                         while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
                         chmod +x \"{new}\" && cp -f \"{new}\" \"{cur}.new\" && mv -f \"{cur}.new\" \"{cur}\"\n\
                         exec \"{cur}\" &\n",
                        new = new_bin.display(),
                        cur = cur_exe.display(),
                    );
                    fs::write(&script_path, script)?;
                    std::process::Command::new("sh").arg(&script_path).spawn()?;
                    return Ok((cur_exe, true));
                }
                return Ok((new_bin, false));
            }
        }

        #[cfg(target_os = "linux")]
        {
            if let Some(new_bin) = find_extracted_binary(&extract_dir, "kosh") {
                if let Ok(cur_exe) = std::env::current_exe()
                    && let Some(parent) = cur_exe.parent()
                    && is_dir_writable(parent)
                {
                    let script_path = staging_dir.join("apply_update.sh");
                    let pid = std::process::id();
                    let script = format!(
                        "#!/bin/sh\n\
                         while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
                         chmod +x \"{new}\" && cp -f \"{new}\" \"{cur}.new\" && mv -f \"{cur}.new\" \"{cur}\"\n\
                         exec \"{cur}\" &\n",
                        new = new_bin.display(),
                        cur = cur_exe.display(),
                    );
                    fs::write(&script_path, script)?;
                    std::process::Command::new("sh").arg(&script_path).spawn()?;
                    return Ok((cur_exe, true));
                }
                return Ok((new_bin, false));
            }
        }

        return Ok((extract_dir, false));
    }

    #[cfg(target_os = "windows")]
    if name.ends_with(".zip") {
        let extract_dir = staging_dir.join("extracted");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir)?;
        let ps_cmd = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            archive_path.display().to_string().replace('\'', "''"),
            extract_dir.display().to_string().replace('\'', "''"),
        );
        let mut ps_cmd_proc = std::process::Command::new("powershell.exe");
        ps_cmd_proc.args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd]);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            ps_cmd_proc.creation_flags(0x0800_0000);
        }
        let status = ps_cmd_proc
            .status()
            .context("Failed invoking PowerShell Expand-Archive")?;
        if !status.success() {
            bail!("Failed extracting Windows update .zip (exit {status})");
        }

        let candidate_exe = fs::read_dir(&extract_dir)
            .ok()
            .and_then(|mut it| {
                it.find_map(|e| {
                    let p = e.ok()?.path();
                    if p.file_name().and_then(|n| n.to_str()) == Some("kosh.exe") {
                        Some(p)
                    } else {
                        let nested = p.join("kosh.exe");
                        if nested.is_file() { Some(nested) } else { None }
                    }
                })
            })
            .unwrap_or_else(|| extract_dir.join("kosh.exe"));

        if candidate_exe.is_file()
            && let Ok(cur_exe) = std::env::current_exe()
            && let Some(parent) = cur_exe.parent()
            && is_dir_writable(parent)
        {
            let script_path = staging_dir.join("apply_update.cmd");
            let pid = std::process::id();
            let script = format!(
                "@echo off\r\n\
                 :waitloop\r\n\
                 tasklist /FI \"PID eq {pid}\" 2>NUL | find /I \"{pid}\" >NUL\r\n\
                 if not errorlevel 1 (\r\n\
                   timeout /T 1 /NOBREAK >NUL\r\n\
                   goto waitloop\r\n\
                 )\r\n\
                 move /Y \"{cur}\" \"{cur}.prev\" >NUL 2>&1\r\n\
                 copy /Y \"{new}\" \"{cur}\" >NUL\r\n\
                 if errorlevel 1 (\r\n\
                   move /Y \"{cur}.prev\" \"{cur}\" >NUL 2>&1\r\n\
                   start \"\" \"{new}\"\r\n\
                 ) else (\r\n\
                   del /F /Q \"{cur}.prev\" >NUL 2>&1\r\n\
                   start \"\" \"{cur}\"\r\n\
                 )\r\n",
                cur = cur_exe.display(),
                new = candidate_exe.display(),
            );
            fs::write(&script_path, script)?;
            let mut upd_cmd = std::process::Command::new("cmd.exe");
            upd_cmd.args(["/C", &script_path.to_string_lossy()]);
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                upd_cmd.creation_flags(0x0800_0000);
            }
            upd_cmd
                .spawn()
                .context("Failed launching Windows update helper")?;
            return Ok((cur_exe, true));
        }

        if candidate_exe.is_file() {
            return Ok((candidate_exe, false));
        }
        return Ok((extract_dir, false));
    }

    #[cfg(target_os = "linux")]
    if name.ends_with(".AppImage") {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(archive_path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(archive_path, perms)?;

        if let Ok(cur_appimage) = std::env::var("APPIMAGE")
            && !cur_appimage.is_empty()
        {
            let cur_path = PathBuf::from(&cur_appimage);
            if cur_path.parent().is_some_and(is_dir_writable) {
                let script_path = staging_dir.join("apply_update.sh");
                let pid = std::process::id();
                let script = format!(
                    "#!/bin/sh\n\
                     while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
                     mv -f \"{new}\" \"{cur}\" && chmod +x \"{cur}\" && exec \"{cur}\" &\n",
                    new = archive_path.display(),
                    cur = cur_appimage,
                );
                fs::write(&script_path, script)?;
                std::process::Command::new("sh")
                    .arg(&script_path)
                    .spawn()?;
                return Ok((cur_path, true));
            }
        }
    }

    Ok((archive_path.to_path_buf(), false))
}

#[cfg(target_os = "macos")]
fn find_first_app_bundle(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(p);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn find_enclosing_app_bundle(exe: &Path) -> Option<PathBuf> {
    for ancestor in exe.ancestors() {
        if ancestor.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub fn default_release_notes(version: &str) -> String {
    format!(
        "## Kosh v{version}\n\
         - **Single-Connection Pooling & Active DB Persistence**: MySQL/MariaDB, PostgreSQL, MSSQL, and MongoDB use strictly bounded single-connection pools with automatic idle reconnect, `USE <db>` / `search_path` restoration, and clean shutdown disconnect.\n\
         - **DataGrip & DBeaver Relation Power**: Logical relation inference across SQL & MongoDB (`_id`, `clientId`, `user_id`), `Cmd/Ctrl+Click` and `F4` multi-row jump (`WHERE col IN (...)` & Extended JSON `$in`/`$oid`), statement-at-cursor execution, SQL Console DB switcher, and DataGrip editor shortcuts.\n\
         - **Resizable Panels, Adaptive Sizing & Selectable Errors**: Draggable splitters inside Inspector Relations, Micro-Tools, and Rhai Console; live Compact/Standard/Comfortable control sizing; VS Code-style actionable toast notifications; and selectable text across errors, plans, diffs, and history.\n\
         - **SOLID & Generic Architecture**: Modular `data_grid/` and `workspace/` panes with clear generic domain/driver/extension/UI crate structure and crash-free panel rendering."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_beta_ordering_handles_tags_cleanly() {
        let v1 = parse_semver_relaxed("v0.1.0-beta.2").unwrap();
        let v2 = parse_semver_relaxed("v0.2.0-beta.1").unwrap();
        let v3 = parse_semver_relaxed("0.2.0").unwrap();
        assert!(v2 > v1);
        assert!(v3 > v2);
    }

    #[test]
    fn sha256sums_parser_matches_basename() {
        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  dist/Kosh-0.2.0-beta.1-macos-universal.tar.gz\n\
                    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  Kosh-0.2.0-beta.1-x86_64.AppImage\n";
        assert_eq!(
            lookup_sha256_in_sums(sums, "Kosh-0.2.0-beta.1-macos-universal.tar.gz").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            lookup_sha256_in_sums(sums, "Kosh-0.2.0-beta.1-x86_64.AppImage").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
    }

    #[test]
    fn writable_temp_dir_and_manifest_selection_work() {
        let dir = std::env::temp_dir();
        assert!(is_dir_writable(&dir));

        let mut map = HashMap::new();
        map.insert(
            "macos".to_string(),
            vec!["https://example.com/Kosh-0.2.0-macos-universal.tar.gz".to_string()],
        );
        map.insert(
            "windows".to_string(),
            vec!["https://example.com/Kosh-0.2.0-x86_64-windows.zip".to_string()],
        );
        map.insert(
            "linux".to_string(),
            vec!["https://example.com/Kosh-0.2.0-x86_64.AppImage".to_string()],
        );
        assert!(select_manifest_url(&map).is_some());
    }
}
