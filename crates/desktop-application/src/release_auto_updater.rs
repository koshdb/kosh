use anyhow::{Context, Result, bail, ensure};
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

#[derive(Clone, Copy)]
pub enum UpdateCheck {
    Manual,
    OnLaunch { interval_hours: u32 },
}
const MAX_FEED_BYTES: usize = 2 * 1024 * 1024;
const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
const RELEASES: &str = "https://github.com/koshdb/kosh/releases";
const DEFAULT_RELEASES_API_URL: &str =
    "https://api.github.com/repos/koshdb/kosh/releases?per_page=10";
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
            } => if let Some(f) = fraction {
                format!("Updating v{version}: {:.0}%", (f * 100.0).clamp(0.0, 100.0))
            } else {
                format!(
                    "Updating v{version}: {:.1} MB",
                    *downloaded_bytes as f64 / (1024.0 * 1024.0)
                )
            }
            .tap_total(*downloaded_bytes, *total_bytes),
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
    last_attempt_at: Option<i64>,
    retry_after: Option<i64>,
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
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    sha256: HashMap<String, String>,
    #[serde(default)]
    artifacts: HashMap<String, Vec<String>>,
}

fn retry_deadline(
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    now: i64,
) -> Option<i64> {
    if status.is_success() {
        return None;
    }
    let value = |key: &str| {
        headers
            .get(key)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
    };
    let retry = value("retry-after").and_then(|raw| {
        raw.parse::<u32>()
            .ok()
            .map(|seconds| now + i64::from(seconds))
            .or_else(|| {
                chrono::DateTime::parse_from_rfc2822(raw)
                    .ok()
                    .map(|time| time.timestamp())
            })
    });
    let exhausted = value("x-ratelimit-remaining") == Some("0");
    let reset = if exhausted {
        value("x-ratelimit-reset").and_then(|s| s.parse::<i64>().ok())
    } else {
        None
    };
    let limited = status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::FORBIDDEN
        || exhausted;
    retry
        .max(reset)
        .filter(|&deadline| deadline > now)
        .or_else(|| limited.then_some(now + 60))
}

impl UpdaterPersistedState {
    fn check_allowed(&self, check: UpdateCheck, now: i64) -> Result<bool> {
        if let Some(deadline) = self.retry_after.filter(|&deadline| deadline > now) {
            if matches!(check, UpdateCheck::OnLaunch { .. }) {
                return Ok(false);
            }
            bail!(
                "Update service paused requests. Try again in {} seconds.",
                deadline - now
            );
        }
        let UpdateCheck::OnLaunch { interval_hours } = check else {
            return Ok(true);
        };
        let interval = i64::from(interval_hours.max(1)) * 3600;
        let last = self.last_attempt_at.or_else(|| {
            chrono::DateTime::parse_from_rfc3339(self.last_checked_at.as_deref()?)
                .ok()
                .map(|time| time.timestamp())
        });
        Ok(!last.is_some_and(|time| (0..interval).contains(&now.saturating_sub(time))))
    }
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
            .https_only(true)
            .user_agent(format!("Kosh/{}", self.current_version))
            .timeout(std::time::Duration::from_secs(180))
            .connect_timeout(std::time::Duration::from_secs(12))
            .build()
            .context("Failed building updater HTTP client")
    }

    // Reserve the check synchronously so a keyboard repeat, another window,
    // or the delayed startup task cannot race a manual request.
    pub fn begin_check(&self, check: UpdateCheck) -> Result<bool> {
        let mut status = self.status.lock();
        if !matches!(
            *status,
            UpdateStatus::Idle
                | UpdateStatus::UpToDate { .. }
                | UpdateStatus::UpdateAvailable(_)
                | UpdateStatus::Errored { .. }
        ) {
            return Ok(false);
        }
        let now = chrono::Utc::now().timestamp();
        let mut state = self.persisted.lock();
        if !state.check_allowed(check, now)? {
            return Ok(false);
        }
        state.last_attempt_at = Some(now);
        state.retry_after = None;
        Self::save_state(&self.state_path, &state);
        *status = UpdateStatus::Checking;
        Ok(true)
    }

    fn respect_retry_after(&self, response: &reqwest::Response) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        if let Some(deadline) = retry_deadline(response.status(), response.headers(), now) {
            let mut state = self.persisted.lock();
            state.retry_after = state.retry_after.max(Some(deadline));
            Self::save_state(&self.state_path, &state);
            bail!(
                "Update service returned HTTP {}. Try again in {} seconds.",
                response.status(),
                deadline - now
            );
        }
        Ok(())
    }

    pub async fn check_for_updates(&self, include_beta: bool) -> Result<Option<ReleaseInfo>> {
        let result = self.fetch_release(include_beta).await;
        if let Err(error) = &result {
            self.set_status(UpdateStatus::Errored {
                message: error.to_string(),
            });
        }
        result
    }

    async fn fetch_release(&self, include_beta: bool) -> Result<Option<ReleaseInfo>> {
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

        if let Ok(response) = &releases_res {
            self.respect_retry_after(response)?;
        }
        let candidate: Option<ReleaseInfo> = match releases_res {
            Ok(resp) if resp.status().is_success() => {
                let releases: Vec<GhRelease> = serde_json::from_slice(&read_metadata(resp).await?)
                    .context("Failed parsing GitHub releases response")?;
                let mut best: Option<(Version, ReleaseInfo)> = None;
                for rel in releases {
                    if rel.draft || (rel.prerelease && !include_beta) {
                        continue;
                    }
                    let Ok(ver) = parse_semver_relaxed(&rel.tag_name) else {
                        continue;
                    };
                    let Some(asset) = select_platform_asset(&rel.assets, &ver) else {
                        continue;
                    };
                    let replace = best.as_ref().is_none_or(|(best_ver, _)| ver > *best_ver);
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
                            asset_size_bytes: if asset.size > 0 {
                                Some(asset.size)
                            } else {
                                None
                            },
                        };
                        best = Some((ver, info));
                    }
                }

                best.filter(|(ver, _)| ver > &current_ver)
                    .map(|(_, info)| info)
            }
            _ => {
                // Fallback to static release manifest hosted on kosh.cc.cd
                let resp = client
                    .get(FALLBACK_MANIFEST_URL)
                    .send()
                    .await
                    .context("Failed reaching update feed")?;
                self.respect_retry_after(&resp)?;
                if !resp.status().is_success() {
                    bail!("Update server returned HTTP {}", resp.status());
                }
                let mf: FallbackManifest = serde_json::from_slice(&read_metadata(resp).await?)
                    .context("Failed parsing fallback release manifest")?;
                if mf.prerelease && !include_beta {
                    None
                } else if parse_semver_relaxed(&mf.version)? > current_ver {
                    let dl_url = select_manifest_url(&mf.artifacts)
                        .context("No matching platform installer in release manifest")?;
                    let asset_name = dl_url
                        .rsplit('/')
                        .next()
                        .unwrap_or("kosh-update")
                        .to_string();
                    let expected_sha256 = mf.sha256.get(&asset_name).cloned();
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

        if let Some(mut info) = candidate {
            validate_target(&info, &current_ver)?;
            if info.expected_sha256.is_none() {
                let url = format!("{RELEASES}/download/{}/SHA256SUMS.txt", info.tag_name);
                let resp = client.get(url).send().await?;
                self.respect_retry_after(&resp)?;
                let sums = read_metadata(resp.error_for_status()?).await?;
                info.expected_sha256 =
                    lookup_sha256_in_sums(std::str::from_utf8(&sums)?, &info.asset_name);
            }
            required_digest(&info)?;
            self.record_successful_check();
            self.set_status(UpdateStatus::UpdateAvailable(info.clone()));
            Ok(Some(info))
        } else {
            self.set_status(UpdateStatus::UpToDate {
                checked_at: self.record_successful_check(),
                latest_version: self.current_version.clone(),
            });
            Ok(None)
        }
    }

    fn record_successful_check(&self) -> String {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mut state = self.persisted.lock();
        state.last_checked_at = Some(now.clone());
        Self::save_state(&self.state_path, &state);
        now
    }

    pub async fn download_and_install(
        &self,
        info: &ReleaseInfo,
        mut on_progress: impl FnMut(UpdateStatus) + Send,
    ) -> Result<UpdateStatus> {
        validate_target(info, &parse_semver_relaxed(&self.current_version)?)?;
        let expected = required_digest(info)?;
        self.persisted
            .lock()
            .check_allowed(UpdateCheck::Manual, chrono::Utc::now().timestamp())?;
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
        self.respect_retry_after(&resp)?;
        if !resp.status().is_success() {
            bail!("Download failed with HTTP {}", resp.status());
        }

        let total_bytes = installer_size(info.asset_size_bytes, resp.content_length())?;
        // Use a private local directory. A release tag must never determine a deletion path.
        let stage = tempfile::Builder::new()
            .prefix("install-")
            .tempdir_in(&self.staging_dir)?;
        let archive_path = stage.path().join(&info.asset_name);
        let mut file = File::create_new(&archive_path)?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut last_reported_pct = 0u64;

        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.context("Stream error during update download")?;
            downloaded = check_chunk(
                downloaded,
                chunk.len(),
                total_bytes.unwrap_or(MAX_INSTALLER_BYTES),
            )?;
            file.write_all(&chunk)?;
            hasher.update(&chunk);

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
        ensure!(
            downloaded > 0 && total_bytes.is_none_or(|total| downloaded == total),
            "The update download was incomplete"
        );
        file.flush()?;
        drop(file);

        // Verify cryptographic SHA-256 digest before touching executable files
        let verifying = UpdateStatus::Verifying {
            version: info.version.clone(),
        };
        self.set_status(verifying.clone());
        on_progress(verifying);

        let digest_hex = hex::encode(hasher.finalize());
        if !expected.eq_ignore_ascii_case(&digest_hex) {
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
            stage_or_apply_update(&archive_path, stage.path(), info)?;
        // A launched helper can still need the extracted files after this process exits.
        let _ = stage.keep();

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

fn check_chunk(used: u64, length: usize, maximum: u64) -> Result<u64> {
    let next = used
        .checked_add(length as u64)
        .context("Invalid download length")?;
    ensure!(next <= maximum, "Update exceeds the allowed download size");
    Ok(next)
}

async fn read_metadata(resp: reqwest::Response) -> Result<Vec<u8>> {
    ensure!(
        resp.content_length().unwrap_or_default() <= MAX_FEED_BYTES as u64,
        "Update metadata exceeds 2 MiB"
    );
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        check_chunk(body.len() as u64, chunk.len(), MAX_FEED_BYTES as u64)?;
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn installer_size(advertised: Option<u64>, received: Option<u64>) -> Result<Option<u64>> {
    if let (Some(expected), Some(actual)) = (advertised, received) {
        ensure!(
            actual == expected,
            "Installer length differs from release metadata"
        );
    }
    let size = advertised.or(received);
    ensure!(
        size.is_none_or(|n| (1..=MAX_INSTALLER_BYTES).contains(&n)),
        "Invalid installer length"
    );
    Ok(size)
}

fn validate_target(info: &ReleaseInfo, current: &Version) -> Result<()> {
    let version = Version::parse(&info.version)?;
    ensure!(
        version > *current && info.tag_name == format!("v{version}"),
        "Invalid update version"
    );
    ensure!(
        preferred_asset_suffixes()
            .iter()
            .any(|suffix| info.asset_name == format!("Kosh-{version}{suffix}")),
        "Unexpected installer for this platform"
    );
    ensure!(
        info.download_url == format!("{RELEASES}/download/v{version}/{}", info.asset_name)
            && info.html_url == format!("{RELEASES}/tag/v{version}"),
        "Unexpected update source"
    );
    installer_size(info.asset_size_bytes, None)?;
    Ok(())
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit())
}

fn required_digest(info: &ReleaseInfo) -> Result<&str> {
    info.expected_sha256.as_deref().filter(|value| valid_digest(value))
        .context("This installer has no valid SHA-256 checksum. Try again after the release is complete.")
}

pub fn parse_semver_relaxed(raw: &str) -> Result<Version> {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    Version::parse(clean).with_context(|| format!("Invalid semver version string: '{raw}'"))
}

pub fn lookup_sha256_in_sums(sums_text: &str, asset_name: &str) -> Option<String> {
    let mut found = None;
    for line in sums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(file) = parts.next() else { continue };
        let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
        if base.trim_start_matches('*') == asset_name {
            if !valid_digest(hash) || found.is_some() {
                return None;
            }
            found = Some(hash.to_string());
        }
    }
    found
}

fn select_platform_asset<'a>(assets: &'a [GhAsset], version: &Version) -> Option<&'a GhAsset> {
    let preferred = preferred_asset_suffixes();
    for pat in preferred {
        let expected = format!("Kosh-{version}{pat}");
        if let Some(a) = assets.iter().find(|a| a.name == expected) {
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
    if direct.is_file() && !direct.is_symlink() {
        return Some(direct);
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_dir()
                && !p.is_symlink()
                && let Some(found) = find_extracted_binary(&p, bin_name)
            {
                return Some(found);
            }
        }
    }
    None
}

// Keep paths out of shell source. Build the replacement beside the current
// executable so a failed copy can never overwrite the running installation.
#[cfg(unix)]
const SWAP_BINARY: &str = r#"
set -eu
while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
if work=$(mktemp -d "$3.update.XXXXXXXX"); then
    if ! (cp "$2" "$work/kosh" && chmod 755 "$work/kosh" && mv -f "$work/kosh" "$3"); then
        echo "Update failed. Restarting the installed version." >&2
        rm -f "$work/kosh" || true
    fi
    rmdir "$work" 2>/dev/null || true
fi
exec "$3"
"#;

#[cfg(target_os = "macos")]
const SWAP_BUNDLE: &str = r#"
set -eu
while kill -0 "$1" 2>/dev/null; do sleep 0.2; done
if ! work=$(mktemp -d "$3.update.XXXXXXXX"); then
    open -n "$3"
    exit 0
fi
if ! ditto "$2" "$work/new.app" || ! mv "$3" "$work/previous.app"; then
    rm -rf "$work/new.app" || true
    rmdir "$work" 2>/dev/null || true
    open -n "$3"
    exit 0
fi
if mv "$work/new.app" "$3"; then
    if open -n "$3"; then
        rm -rf "$work/previous.app"
        rmdir "$work"
        exit 0
    fi
    mv "$3" "$work/failed.app"
fi
mv "$work/previous.app" "$3"
open -n "$3"
"#;

#[cfg(unix)]
fn swap_command(script: &str, pid: u32, src: &Path, dest: &Path) -> Result<std::process::Command> {
    ensure!(
        src.is_absolute() && dest.is_absolute() && dest.is_file() == src.is_file(),
        "Invalid update path"
    );
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .args(["-c", script, "kosh-update"])
        .arg(pid.to_string())
        .arg(src)
        .arg(dest);
    Ok(cmd)
}

#[cfg(unix)]
fn schedule_swap(script: &str, src: &Path, dest: &Path, stage: &Path) -> Result<()> {
    let log = File::create_new(stage.join("apply_update.log"))?;
    swap_command(script, std::process::id(), src, dest)?
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("Failed launching update helper")?;
    Ok(())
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
        fs::create_dir(&extract_dir)?;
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
                    schedule_swap(SWAP_BUNDLE, &new_app, &cur_app, staging_dir)?;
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
                    schedule_swap(SWAP_BINARY, &new_bin, &cur_exe, staging_dir)?;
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
                    schedule_swap(SWAP_BINARY, &new_bin, &cur_exe, staging_dir)?;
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
        fs::create_dir(&extract_dir)?;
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
            use std::os::windows::process::CommandExt;
            const REPLACE: &str = r#"
$ErrorActionPreference = 'Stop'
Wait-Process -Id $env:KOSH_PARENT_PID -ErrorAction SilentlyContinue
$dest = $env:KOSH_INSTALL_PATH
$next = $dest + '.' + [guid]::NewGuid().ToString()
$backup = $next + '.prev'
try {
  [IO.File]::Copy($env:KOSH_STAGED_EXE, $next)
  [IO.File]::Replace($next, $dest, $backup)
  Start-Process -FilePath $dest
} catch {
  if ([IO.File]::Exists($backup)) {
    if ([IO.File]::Exists($dest)) { [IO.File]::Replace($backup, $dest, $null) }
    else { [IO.File]::Move($backup, $dest) }
  }
  Start-Process -FilePath $dest
  return
} finally { [IO.File]::Delete($next) }
[IO.File]::Delete($backup)
"#;
            std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", REPLACE])
                .env("KOSH_PARENT_PID", std::process::id().to_string())
                .env("KOSH_INSTALL_PATH", &cur_exe)
                .env("KOSH_STAGED_EXE", &candidate_exe)
                .creation_flags(0x0800_0000)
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
                schedule_swap(SWAP_BINARY, archive_path, &cur_path, staging_dir)?;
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
        if p.file_name().is_some_and(|name| name == "Kosh.app")
            && p.is_dir()
            && !p.is_symlink()
            && p.join("Contents/MacOS/kosh").is_file()
        {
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
        "## Kosh v{version}\n\nOpen the release page for the full change log and package checksums."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON_LAUNCH: UpdateCheck = UpdateCheck::OnLaunch { interval_hours: 6 };

    #[test]
    fn automatic_checks_respect_previous_launches_manual_requests_and_active_installs() {
        let dir = tempfile::tempdir().unwrap();
        let updater = AutoUpdater::new(dir.path(), "0.6.1");
        assert!(updater.begin_check(ON_LAUNCH).unwrap());
        assert!(!updater.begin_check(UpdateCheck::Manual).unwrap());
        assert!(!updater.begin_check(ON_LAUNCH).unwrap());
        let restarted = AutoUpdater::new(dir.path(), "0.6.1");
        assert!(!restarted.begin_check(ON_LAUNCH).unwrap());
        assert_eq!(restarted.status(), UpdateStatus::Idle);
        assert!(restarted.begin_check(UpdateCheck::Manual).unwrap());
        restarted.set_status(UpdateStatus::Installing {
            version: "0.7.0".into(),
        });
        assert!(!restarted.begin_check(UpdateCheck::Manual).unwrap());
        assert!(matches!(
            restarted.status(),
            UpdateStatus::Installing { .. }
        ));
    }

    #[test]
    fn previous_state_format_and_clock_changes_do_not_block_updates_forever() {
        let state: UpdaterPersistedState =
            serde_json::from_str(r#"{"last_checked_at":"2026-01-01T00:00:00Z"}"#).unwrap();
        let start = 1_767_225_600;
        assert!(!state.check_allowed(ON_LAUNCH, start + 21600 - 1).unwrap());
        assert!(state.check_allowed(ON_LAUNCH, start + 21600).unwrap());
        assert!(state.check_allowed(UpdateCheck::Manual, start + 1).unwrap());
        assert!(state.check_allowed(ON_LAUNCH, start - 1).unwrap());
        let hourly = UpdateCheck::OnLaunch { interval_hours: 0 };
        assert!(!state.check_allowed(hourly, start + 3599).unwrap());
        assert!(state.check_allowed(hourly, start + 3600).unwrap());
        let daily = UpdateCheck::OnLaunch { interval_hours: 24 };
        assert!(!state.check_allowed(daily, start + 21600).unwrap());
        assert!(state.check_allowed(daily, start + 86400).unwrap());
    }

    #[test]
    fn service_wait_times_use_the_latest_applicable_deadline() {
        use reqwest::{StatusCode, header::HeaderMap};
        let now = 1_767_225_600;
        let mut headers = HeaderMap::new();
        assert_eq!(
            retry_deadline(StatusCode::FORBIDDEN, &headers, now),
            Some(now + 60)
        );
        assert_eq!(retry_deadline(StatusCode::BAD_GATEWAY, &headers, now), None);
        headers.insert(
            "retry-after",
            "Thu, 01 Jan 2026 00:02:00 GMT".parse().unwrap(),
        );
        assert_eq!(
            retry_deadline(StatusCode::SERVICE_UNAVAILABLE, &headers, now),
            Some(now + 120)
        );
        headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
        headers.insert("x-ratelimit-reset", "1767225800".parse().unwrap());
        assert_eq!(
            retry_deadline(StatusCode::FORBIDDEN, &headers, now),
            Some(now + 200)
        );
        headers.insert("retry-after", "600".parse().unwrap());
        assert_eq!(
            retry_deadline(StatusCode::TOO_MANY_REQUESTS, &headers, now),
            Some(now + 600)
        );
        assert_eq!(retry_deadline(StatusCode::OK, &headers, now), None);
        headers.insert("retry-after", "invalid".parse().unwrap());
        headers.remove("x-ratelimit-remaining");
        assert_eq!(
            retry_deadline(StatusCode::TOO_MANY_REQUESTS, &headers, now),
            Some(now + 60)
        );
    }

    #[tokio::test]
    async fn rate_limited_response_blocks_checks_even_after_restart() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let dir = tempfile::tempdir().unwrap();
        let updater = AutoUpdater::new(dir.path(), "0.6.1");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 512];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 120\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        };
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let get = client.get(format!("http://{address}/releases")).send();
        let ((), response) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(server, get)
        })
        .await
        .unwrap();
        assert!(updater.respect_retry_after(&response.unwrap()).is_err());
        let restored = AutoUpdater::new(dir.path(), "0.6.1");
        assert!(!restored.begin_check(ON_LAUNCH).unwrap());
        assert!(
            restored
                .begin_check(UpdateCheck::Manual)
                .unwrap_err()
                .to_string()
                .contains("paused")
        );
        let state = restored.persisted.lock();
        assert!(state.last_checked_at.is_none());
        assert!(
            state
                .check_allowed(UpdateCheck::Manual, state.retry_after.unwrap())
                .unwrap()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundle_copy_failure_and_failed_launch_reopen_the_previous_version() {
        for fail in ["copy", "launch", "none"] {
            let dir = tempfile::tempdir().unwrap();
            let old = dir.path().join("Current app.app");
            let new = dir.path().join("Staged app.app");
            for (path, version) in [(&old, "old"), (&new, "new")] {
                fs::create_dir(path).unwrap();
                fs::write(path.join("version"), version).unwrap();
            }
            // Substitute only the desktop launcher. All renames and copies
            // run against real bundles in this test's temporary directory.
            let test = format!(r#"
open() {{
    version=$(cat "$2/version")
    if [ "$version" = new ] && [ "$FAIL" = launch ]; then return 1; fi
    echo "$version"
}}
{SWAP_BUNDLE}"#);
            let mut cmd = swap_command(&test, i32::MAX as u32, &new, &old).unwrap();
            if fail == "copy" {
                fs::rename(&new, dir.path().join("missing")).unwrap();
            }
            let output = cmd.env("FAIL", fail).output().unwrap();
            let expected = if fail == "none" { "new" } else { "old" };
            assert!(output.status.success(), "{:?}", output.stderr);
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
            assert_eq!(fs::read_to_string(old.join("version")).unwrap(), expected);
        }
    }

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

        let key = manifest_candidate_keys()[0].to_owned();
        let mut map = HashMap::from([(key.clone(), vec!["unsupported.bin".to_string()])]);
        assert!(select_manifest_url(&map).is_none());
        map.get_mut(&key).unwrap().push(example().download_url);
        assert_eq!(select_manifest_url(&map), Some(example().download_url));
    }

    fn example() -> ReleaseInfo {
        let asset_name = format!("Kosh-0.6.0{}", preferred_asset_suffixes()[0]);
        ReleaseInfo {
            version: "0.6.0".into(),
            tag_name: "v0.6.0".into(),
            title: "Kosh".into(),
            release_notes: String::new(),
            published_at: String::new(),
            html_url: format!("{RELEASES}/tag/v0.6.0"),
            prerelease: false,
            download_url: format!("{RELEASES}/download/v0.6.0/{asset_name}"),
            asset_name,
            expected_sha256: Some("a1".repeat(32)),
            asset_size_bytes: Some(42),
        }
    }

    #[test]
    fn only_accept_newer_matching_platform_releases() {
        let current = Version::new(0, 5, 7);
        let info = example();
        validate_target(&info, &current).unwrap();
        assert!(validate_target(&info, &Version::new(0, 6, 0)).is_err());
        for altered in [
            ReleaseInfo {
                tag_name: "../updates".into(),
                ..example()
            },
            ReleaseInfo {
                asset_name: format!("../{}", info.asset_name),
                ..example()
            },
            ReleaseInfo {
                download_url: format!("{}?other=1", info.download_url),
                ..example()
            },
            ReleaseInfo {
                html_url: "http://example.org".into(),
                ..example()
            },
            ReleaseInfo {
                version: "0.7.0".into(),
                ..example()
            },
        ] {
            assert!(validate_target(&altered, &current).is_err());
        }
        let assets = ["other", "Kosh-0.6.0"].map(|stem| GhAsset {
            name: format!("{stem}{}", preferred_asset_suffixes()[0]),
            browser_download_url: String::new(),
            size: 42,
        });
        let asset = select_platform_asset(&assets, &Version::new(0, 6, 0)).unwrap();
        assert_eq!(asset.name, info.asset_name);
        assert!(select_platform_asset(&assets, &Version::new(0, 7, 0)).is_none());
    }

    #[test]
    fn require_one_unambiguous_sha256() {
        let mut info = example();
        assert!(required_digest(&info).is_ok());
        for bad in [None, Some("z".repeat(64)), Some("1".repeat(63))] {
            info.expected_sha256 = bad;
            assert!(required_digest(&info).is_err());
        }
        let line = format!("{} *{}", "a".repeat(64), info.asset_name);
        assert_eq!(
            lookup_sha256_in_sums(&line, &info.asset_name),
            Some("a".repeat(64))
        );
        assert!(lookup_sha256_in_sums(&format!("{line}\n{line}"), &info.asset_name).is_none());
        assert!(lookup_sha256_in_sums(&line.replace('a', "z"), &info.asset_name).is_none());
    }

    #[test]
    fn reject_invalid_size_before_writing() {
        assert_eq!(installer_size(None, Some(42)).unwrap(), Some(42));
        assert!(installer_size(Some(4), Some(5)).is_err());
        assert!(installer_size(None, Some(0)).is_err());
        assert!(installer_size(Some(MAX_INSTALLER_BYTES + 1), None).is_err());
        assert!(check_chunk(u64::MAX, 1, u64::MAX).is_err());
        assert_eq!(check_chunk(40, 2, 42).unwrap(), 42);
        assert!(check_chunk(40, 3, 42).is_err());
    }

    #[tokio::test]
    async fn missing_digest_cannot_start_a_download() {
        let root = tempfile::tempdir().unwrap();
        let updater = AutoUpdater::new(root.path(), "0.5.7");
        let info = ReleaseInfo {
            expected_sha256: None,
            ..example()
        };
        let err = updater
            .download_and_install(&info, |_| panic!("unexpected progress"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("SHA-256"));
        assert_eq!(fs::read_dir(&updater.staging_dir).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn replace_binary_handles_literal_paths_and_preserves_original_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let current = dir.path().join("Kosh $HOME 'test'");
        let new = dir.path().join("staged $USER");
        use std::os::unix::fs::PermissionsExt;
        let original = "#!/bin/sh\nprintf previous\n";
        fs::write(&current, original).unwrap();
        fs::set_permissions(&current, fs::Permissions::from_mode(0o700)).unwrap();
        let mut missing = swap_command(SWAP_BINARY, i32::MAX as u32, &new, &current);
        assert!(missing.is_err());
        fs::write(&new, "#!/bin/sh\nexit 0\n").unwrap();
        missing = swap_command(SWAP_BINARY, i32::MAX as u32, &new, &current);
        fs::remove_file(&new).unwrap();
        let restarted = missing.unwrap().output().unwrap();
        assert!(restarted.status.success());
        assert_eq!(restarted.stdout, b"previous");
        assert_eq!(fs::read_to_string(&current).unwrap(), original);
        fs::write(&new, "#!/bin/sh\nexit 0\n").unwrap();
        assert!(
            swap_command(SWAP_BINARY, i32::MAX as u32, &new, &current)
                .unwrap()
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read(&current).unwrap(), fs::read(&new).unwrap());
    }
}
