use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use database_domain::ConnectionProfile;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

const KEY_FILE_NAME: &str = "vault.key";
const VAULT_FILE_NAME: &str = "credentials.vault";
const VAULT_FORMAT_VERSION: u8 = 1;
const VAULT_DOMAIN_ENC: &[u8] = b"kosh-vault-enc-v1";
const VAULT_DOMAIN_MAC: &[u8] = b"kosh-vault-mac-v1";
const BLOCK_LEN: usize = 32;

/// Encrypted secret payload per saved connection profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionSecret {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_options: BTreeMap<String, String>,
}

impl ConnectionSecret {
    pub fn is_empty(&self) -> bool {
        self.password.is_empty() && self.uri.is_none() && self.secret_options.is_empty()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultEnvelope {
    version: u8,
    salt_hex: String,
    nonce_hex: String,
    ciphertext_hex: String,
    mac_hex: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct VaultPayload {
    entries: BTreeMap<Uuid, ConnectionSecret>,
}

/// Manages encrypted storage for connection passwords and secret URIs.
///
/// Connections metadata stays in `connections.json` with passwords cleared and
/// URI passwords stripped/redacted, while actual credentials live in
/// `credentials.vault` encrypted with SHA-256-CTR + HMAC-SHA256 (Encrypt-then-MAC)
/// backed by an owner-restricted 256-bit key in `vault.key`.
pub struct CredentialVault;

impl CredentialVault {
    /// Load connection profiles from `connections.json`, transparently hydrating
    /// secrets from `credentials.vault` and auto-migrating legacy plaintext files.
    pub fn load_profiles(config_dir: &Path) -> Vec<ConnectionProfile> {
        let profiles_path = config_dir.join("connections.json");
        let Ok(raw) = fs::read_to_string(&profiles_path) else {
            return Vec::new();
        };
        let Ok(mut profiles) = serde_json::from_str::<Vec<ConnectionProfile>>(&raw) else {
            return Vec::new();
        };

        let mut secrets = match Self::load_secrets_map(config_dir) {
            Ok(map) => map,
            Err(err) => {
                tracing::error!("Failed loading encrypted credential vault: {err:#}");
                BTreeMap::new()
            }
        };

        let mut needs_migration = false;
        for prof in &mut profiles {
            let legacy_secret = extract_legacy_plaintext_secret(prof);
            if !legacy_secret.is_empty() {
                // Upgrade plaintext JSON secrets into the encrypted vault automatically.
                let entry = secrets.entry(prof.id).or_default();
                if !legacy_secret.password.is_empty() {
                    entry.password = legacy_secret.password;
                }
                if legacy_secret.uri.is_some() {
                    entry.uri = legacy_secret.uri;
                }
                for (k, v) in legacy_secret.secret_options {
                    entry.secret_options.insert(k, v);
                }
                needs_migration = true;
            }

            if let Some(secret) = secrets.get(&prof.id) {
                if !secret.password.is_empty() {
                    prof.password = secret.password.clone();
                }
                if let Some(full_uri) = &secret.uri {
                    prof.uri = Some(full_uri.clone());
                }
                for (k, v) in &secret.secret_options {
                    prof.options.insert(k.clone(), v.clone());
                }
            }
        }

        if needs_migration && let Err(err) = Self::save_profiles(config_dir, &profiles) {
            tracing::warn!("Failed migrating legacy plaintext connection secrets: {err:#}");
        }

        profiles
    }

    /// Persist sanitized metadata to `connections.json` and encrypted secrets to
    /// `credentials.vault`. Removed connections are purged from the vault.
    pub fn save_profiles(config_dir: &Path, profiles: &[ConnectionProfile]) -> Result<()> {
        ensure_private_dir(config_dir)?;

        let mut secrets: BTreeMap<Uuid, ConnectionSecret> = BTreeMap::new();
        let mut sanitized: Vec<ConnectionProfile> = Vec::with_capacity(profiles.len());

        for prof in profiles {
            let (clean, secret) = split_profile_for_storage(prof);
            if !secret.is_empty() {
                secrets.insert(prof.id, secret);
            }
            sanitized.push(clean);
        }

        Self::save_secrets_map(config_dir, &secrets)?;

        let json = serde_json::to_string_pretty(&sanitized).unwrap_or_else(|_| "[]".to_string());
        write_private_file(&config_dir.join("connections.json"), json.as_bytes())?;
        Ok(())
    }

    fn load_secrets_map(config_dir: &Path) -> Result<BTreeMap<Uuid, ConnectionSecret>> {
        let vault_path = config_dir.join(VAULT_FILE_NAME);
        if !vault_path.exists() {
            return Ok(BTreeMap::new());
        }
        let raw = fs::read_to_string(&vault_path)
            .with_context(|| format!("reading {}", vault_path.display()))?;
        let key = load_existing_key(config_dir)?
            .ok_or_else(|| anyhow!("vault key missing while credentials.vault exists"))?;
        decrypt_vault(&key, &raw)
    }

    fn save_secrets_map(
        config_dir: &Path,
        secrets: &BTreeMap<Uuid, ConnectionSecret>,
    ) -> Result<()> {
        let vault_path = config_dir.join(VAULT_FILE_NAME);
        if secrets.is_empty() {
            // Keep an authenticated empty vault if one exists so deletion is persisted cleanly.
            if !vault_path.exists() {
                return Ok(());
            }
        }
        let key = load_or_create_key(config_dir)?;
        let encoded = encrypt_vault(&key, secrets)?;
        write_private_file(&vault_path, encoded.as_bytes())
    }
}

/// Remove any embedded password or sensitive query params from a connection URI
/// so it is safe to display in UI inputs or store in `connections.json`.
pub fn scrub_uri_credentials(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(mut parsed) = Url::parse(trimmed) {
        let has_pass = parsed.password().is_some();
        if has_pass {
            let _ = parsed.set_password(None);
        }
        let had_secret_query = parsed.query_pairs().any(|(k, _)| is_sensitive_key(&k));
        if had_secret_query {
            let clean_pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| {
                    if is_sensitive_key(&k) {
                        (k.into_owned(), String::new())
                    } else {
                        (k.into_owned(), v.into_owned())
                    }
                })
                .collect();
            parsed.query_pairs_mut().clear().extend_pairs(clean_pairs);
        }
        if has_pass || had_secret_query {
            return parsed.to_string();
        }
        return trimmed.to_string();
    }

    // Fallback for custom/unparsed URIs containing `scheme://user:pass@host`
    if let Some(scheme_pos) = trimmed.find("://") {
        let after_scheme = scheme_pos + 3;
        let tail = &trimmed[after_scheme..];
        let authority_end = tail.find(['/', '?']).unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            if let Some(colon_pos) = userinfo.find(':') {
                let mut out = String::with_capacity(trimmed.len());
                out.push_str(&trimmed[..after_scheme]);
                out.push_str(&userinfo[..colon_pos]);
                out.push_str(&authority[at_pos..]);
                out.push_str(&tail[authority_end..]);
                return out;
            }
        }
    }

    trimmed.to_string()
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.contains("passphrase")
}

fn split_profile_for_storage(prof: &ConnectionProfile) -> (ConnectionProfile, ConnectionSecret) {
    let mut clean = prof.clone();
    let mut secret = ConnectionSecret::default();

    if !clean.password.is_empty() {
        secret.password = std::mem::take(&mut clean.password);
    }

    if let Some(raw_uri) = clean.uri.clone() {
        let scrubbed = scrub_uri_credentials(&raw_uri);
        if scrubbed != raw_uri.trim() {
            secret.uri = Some(raw_uri);
        }
        clean.uri = Some(scrubbed);
    }

    let secret_keys: Vec<String> = clean
        .options
        .keys()
        .filter(|k| is_sensitive_key(k))
        .cloned()
        .collect();
    for key in secret_keys {
        if let Some(val) = clean.options.remove(&key)
            && !val.is_empty()
        {
            secret.secret_options.insert(key, val);
        }
    }

    (clean, secret)
}

fn extract_legacy_plaintext_secret(prof: &ConnectionProfile) -> ConnectionSecret {
    let (_, secret) = split_profile_for_storage(prof);
    secret
}

fn random_bytes_32() -> [u8; 32] {
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(a.as_bytes());
    out[16..].copy_from_slice(b.as_bytes());
    out
}

fn random_bytes_16() -> [u8; 16] {
    *Uuid::new_v4().as_bytes()
}

fn load_existing_key(config_dir: &Path) -> Result<Option<[u8; 32]>> {
    let key_path = config_dir.join(KEY_FILE_NAME);
    if !key_path.exists() {
        return Ok(None);
    }
    let hex_key =
        fs::read_to_string(&key_path).with_context(|| format!("reading {}", key_path.display()))?;
    let bytes = hex::decode(hex_key.trim()).context("decoding vault key hex")?;
    if bytes.len() != 32 {
        bail!("invalid vault key length: expected 32 bytes, got {}", bytes.len());
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(Some(out))
}

fn load_or_create_key(config_dir: &Path) -> Result<[u8; 32]> {
    if let Some(existing) = load_existing_key(config_dir)? {
        return Ok(existing);
    }
    ensure_private_dir(config_dir)?;
    let key = random_bytes_32();
    let encoded = hex::encode(key);
    write_private_file(&config_dir.join(KEY_FILE_NAME), encoded.as_bytes())?;
    Ok(key)
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("target path has no parent: {}", path.display()))?;
    ensure_private_dir(parent)?;

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("vault");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }

    #[cfg(not(unix))]
    {
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }

    fs::rename(&tmp_path, path).with_context(|| {
        let _ = fs::remove_file(&tmp_path);
        format!("renaming temp file into {}", path.display())
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    const IPAD: u8 = 0x36;
    const OPAD: u8 = 0x5c;

    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Sha256::new();
    let mut ipad_block = [IPAD; 64];
    for (b, k) in ipad_block.iter_mut().zip(key_block.iter()) {
        *b ^= *k;
    }
    inner.update(ipad_block);
    for part in parts {
        inner.update(part);
    }
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    let mut opad_block = [OPAD; 64];
    for (b, k) in opad_block.iter_mut().zip(key_block.iter()) {
        *b ^= *k;
    }
    outer.update(opad_block);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn derive_subkeys(master_key: &[u8; 32], salt: &[u8; 16]) -> ([u8; 32], [u8; 32]) {
    let enc_key = hmac_sha256(master_key, &[VAULT_DOMAIN_ENC, salt]);
    let mac_key = hmac_sha256(master_key, &[VAULT_DOMAIN_MAC, salt]);
    (enc_key, mac_key)
}

fn sha256_ctr_xor(enc_key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u64 = 0;
    for chunk in data.chunks(BLOCK_LEN) {
        let keystream = hmac_sha256(enc_key, &[nonce, &counter.to_le_bytes()]);
        for (i, byte) in chunk.iter().enumerate() {
            out.push(byte ^ keystream[i]);
        }
        counter = counter.wrapping_add(1);
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn encrypt_vault(
    master_key: &[u8; 32],
    entries: &BTreeMap<Uuid, ConnectionSecret>,
) -> Result<String> {
    let payload = VaultPayload {
        entries: entries.clone(),
    };
    let plaintext = serde_json::to_vec(&payload)?;
    let salt = random_bytes_16();
    let nonce = random_bytes_16();
    let (enc_key, mac_key) = derive_subkeys(master_key, &salt);
    let ciphertext = sha256_ctr_xor(&enc_key, &nonce, &plaintext);
    let version = [VAULT_FORMAT_VERSION];
    let mac = hmac_sha256(&mac_key, &[&version, &salt, &nonce, &ciphertext]);

    let envelope = VaultEnvelope {
        version: VAULT_FORMAT_VERSION,
        salt_hex: hex::encode(salt),
        nonce_hex: hex::encode(nonce),
        ciphertext_hex: hex::encode(ciphertext),
        mac_hex: hex::encode(mac),
    };
    Ok(serde_json::to_string_pretty(&envelope)?)
}

fn decrypt_vault(
    master_key: &[u8; 32],
    raw: &str,
) -> Result<BTreeMap<Uuid, ConnectionSecret>> {
    let envelope: VaultEnvelope = serde_json::from_str(raw).context("parsing credentials.vault")?;
    if envelope.version != VAULT_FORMAT_VERSION {
        bail!("unsupported vault format version {}", envelope.version);
    }
    let salt_vec = hex::decode(envelope.salt_hex.trim()).context("decoding vault salt")?;
    let nonce_vec = hex::decode(envelope.nonce_hex.trim()).context("decoding vault nonce")?;
    let ciphertext = hex::decode(envelope.ciphertext_hex.trim()).context("decoding vault cipher")?;
    let tag = hex::decode(envelope.mac_hex.trim()).context("decoding vault mac")?;

    let salt: [u8; 16] = salt_vec
        .try_into()
        .map_err(|_| anyhow!("invalid vault salt length"))?;
    let nonce: [u8; 16] = nonce_vec
        .try_into()
        .map_err(|_| anyhow!("invalid vault nonce length"))?;

    let (enc_key, mac_key) = derive_subkeys(master_key, &salt);
    let version = [envelope.version];
    let expected_mac = hmac_sha256(&mac_key, &[&version, &salt, &nonce, &ciphertext]);
    if !constant_time_eq(&expected_mac, &tag) {
        bail!("vault integrity verification failed (MAC mismatch)");
    }

    let plaintext = sha256_ctr_xor(&enc_key, &nonce, &ciphertext);
    let payload: VaultPayload = serde_json::from_slice(&plaintext).context("decoding vault JSON")?;
    Ok(payload.entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use database_domain::EngineKind;

    fn temp_config_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kosh_vault_test_{name}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn saves_without_plaintext_secrets_and_roundtrips_from_vault() {
        let dir = temp_config_dir("roundtrip");
        let mut prof = ConnectionProfile::new("Prod Mongo", EngineKind::MongoDb);
        prof.username = "userAdmin".to_string();
        prof.password = "s3cr3t!Passw0rd".to_string();
        prof.uri = Some("mongodb+srv://userAdmin:s3cr3t!Passw0rd@cluster.example.net/assist".to_string());
        prof.options.insert("authSource".to_string(), "admin".to_string());
        prof.options.insert("api_token".to_string(), "tok_live_987654".to_string());

        CredentialVault::save_profiles(&dir, &[prof.clone()]).unwrap();

        let disk_json = fs::read_to_string(dir.join("connections.json")).unwrap();
        assert!(!disk_json.contains("s3cr3t!Passw0rd"));
        assert!(!disk_json.contains("tok_live_987654"));
        assert!(disk_json.contains("mongodb+srv://userAdmin@cluster.example.net/assist"));

        let disk_vault = fs::read_to_string(dir.join(VAULT_FILE_NAME)).unwrap();
        assert!(!disk_vault.contains("s3cr3t!Passw0rd"));
        assert!(!disk_vault.contains("tok_live_987654"));

        let reloaded = CredentialVault::load_profiles(&dir);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].password, "s3cr3t!Passw0rd");
        assert_eq!(
            reloaded[0].uri.as_deref(),
            Some("mongodb+srv://userAdmin:s3cr3t!Passw0rd@cluster.example.net/assist")
        );
        assert_eq!(
            reloaded[0].options.get("api_token").map(String::as_str),
            Some("tok_live_987654")
        );
        assert_eq!(
            reloaded[0].options.get("authSource").map(String::as_str),
            Some("admin")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_migrates_legacy_plaintext_connections_json() {
        let dir = temp_config_dir("migrate");
        let mut legacy = ConnectionProfile::new("Legacy PG", EngineKind::PostgreSql);
        legacy.password = "legacy_pw_42".to_string();
        legacy.uri = Some("postgres://admin:legacy_pw_42@db.internal:5432/app".to_string());
        fs::write(
            dir.join("connections.json"),
            serde_json::to_string_pretty(&vec![legacy.clone()]).unwrap(),
        )
        .unwrap();

        let loaded = CredentialVault::load_profiles(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].password, "legacy_pw_42");
        assert_eq!(
            loaded[0].uri.as_deref(),
            Some("postgres://admin:legacy_pw_42@db.internal:5432/app")
        );

        // connections.json on disk must now have no plaintext password!
        let cleaned_disk = fs::read_to_string(dir.join("connections.json")).unwrap();
        assert!(!cleaned_disk.contains("legacy_pw_42"));
        assert!(dir.join(VAULT_FILE_NAME).exists());
        assert!(dir.join(KEY_FILE_NAME).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_tampered_vault_ciphertext() {
        let master = [7u8; 32];
        let mut map = BTreeMap::new();
        map.insert(
            Uuid::new_v4(),
            ConnectionSecret {
                password: "hidden-password".to_string(),
                uri: None,
                secret_options: BTreeMap::new(),
            },
        );
        let encrypted = encrypt_vault(&master, &map).unwrap();
        let mut env: VaultEnvelope = serde_json::from_str(&encrypted).unwrap();
        let mut raw_ct = hex::decode(&env.ciphertext_hex).unwrap();
        raw_ct[0] ^= 0xff;
        env.ciphertext_hex = hex::encode(raw_ct);
        let tampered = serde_json::to_string(&env).unwrap();

        assert!(decrypt_vault(&master, &tampered).is_err());
    }
}
