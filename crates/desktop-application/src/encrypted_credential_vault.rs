use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use database_domain::ConnectionProfile;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const KEY_FILE_NAME: &str = "vault.key";
const VAULT_FILE_NAME: &str = "credentials.vault";
const VAULT_FORMAT_VERSION: u8 = 1;
const VAULT_DOMAIN_ENC: &[u8] = b"kosh-vault-enc-v1";
const VAULT_DOMAIN_MAC: &[u8] = b"kosh-vault-mac-v1";
const BLOCK_LEN: usize = 32;

/// Encrypted secret payload per saved connection profile.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionSecret {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_path: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_options: BTreeMap<String, String>,
}

impl ConnectionSecret {
    pub fn is_empty(&self) -> bool {
        self.password.is_empty() && self.uri.is_none() && self.remote_path.is_none() && self.secret_options.is_empty()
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

#[derive(Serialize, Deserialize)]
struct StoredProfile {
    #[serde(flatten)]
    profile: ConnectionProfile,
    #[serde(default)]
    vault_required: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct VaultPayload {
    entries: BTreeMap<Uuid, ConnectionSecret>,
}

/// Only connection metadata goes in connections.json. Full URLs, remote
/// libSQL paths and passwords belong in the authenticated credential vault.
pub struct CredentialVault;

impl CredentialVault {
    fn read_metadata(config_dir: &Path) -> Result<Vec<StoredProfile>> {
        let path = config_dir.join("connections.json");
        if !path.try_exists()? {
            return Ok(Vec::new());
        }
        serde_json::from_slice(&fs::read(path)?).context("reading saved connection metadata")
    }

    fn load_secrets(config_dir: &Path, records: &[StoredProfile]) -> Result<BTreeMap<Uuid, ConnectionSecret>> {
        let path = config_dir.join(VAULT_FILE_NAME);
        let secrets = if path.try_exists()? {
            let key = load_existing_key(config_dir)?
                .context("vault key missing while credentials.vault exists")?;
            decrypt_vault(&key, &fs::read_to_string(path)?)?
        } else {
            BTreeMap::new()
        };
        for record in records {
            if record.vault_required && !secrets.contains_key(&record.profile.id) {
                bail!("saved credentials are missing from the vault");
            }
        }
        if secrets.keys().any(|id| !records.iter().any(|r| r.profile.id == *id)) {
            bail!("vault contains credentials without matching connection metadata");
        }
        Ok(secrets)
    }

    pub fn load_profiles(config_dir: &Path) -> Result<Vec<ConnectionProfile>> {
        let records = Self::read_metadata(config_dir)?;
        let mut secrets = Self::load_secrets(config_dir, &records)?;
        let mut profiles = Vec::with_capacity(records.len());
        let mut migrate = false;
        for record in records {
            let mut profile = record.profile;
            // Older metadata may hold a sanitized URI. Never replace a complete
            // URI from the vault with that partially masked value.
            migrate |= !split_profile_for_storage(&profile).1.is_empty();
            if let Some(secret) = secrets.remove(&profile.id) {
                migrate |= !record.vault_required;
                if !secret.password.is_empty() {
                    profile.password = secret.password;
                }
                if secret.uri.is_some() {
                    profile.uri = secret.uri;
                }
                if secret.remote_path.is_some() {
                    profile.file_path = secret.remote_path;
                }
                profile.options.extend(secret.secret_options);
            }
            profiles.push(profile);
        }
        if migrate {
            Self::save_profiles(config_dir, &profiles).context("migrating connection secrets")?;
        }
        Ok(profiles)
    }

    pub fn save_profiles(config_dir: &Path, profiles: &[ConnectionProfile]) -> Result<()> {
        ensure_private_dir(config_dir)?;
        let lock = fs::OpenOptions::new().create(true).truncate(false).write(true)
            .open(config_dir.join("connections.lock"))?;
        lock.try_lock().context("another process is saving connections")?;
        // Never replace an unreadable file, even if it changed after startup.
        let previous = Self::read_metadata(config_dir)?;
        let previous_secrets = Self::load_secrets(config_dir, &previous)?;
        let mut secrets = BTreeMap::new();
        let mut records = Vec::with_capacity(profiles.len());
        for prof in profiles {
            let (profile, secret) = split_profile_for_storage(prof);
            let vault_required = !secret.is_empty();
            if vault_required {
                secrets.insert(profile.id, secret);
            }
            records.push(StoredProfile { profile, vault_required });
        }
        let json = serde_json::to_vec_pretty(&records)?;
        let metadata = config_dir.join("connections.json");
        if previous_secrets == secrets {
            return write_private_file(&metadata, &json);
        }
        let vault = config_dir.join(VAULT_FILE_NAME);
        let backup = if vault.try_exists()? { Some(fs::read(&vault)?) } else { None };
        let key = load_or_create_key(config_dir)?;
        let encoded = encrypt_vault(&key, &secrets)?;
        write_private_file(&vault, encoded.as_bytes())?;
        if let Err(err) = write_private_file(&metadata, &json) {
            match backup {
                Some(bytes) => write_private_file(&vault, &bytes).context("restoring credential vault")?,
                None => fs::remove_file(vault)?,
            }
            return Err(err);
        }
        Ok(())
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase().replace(['-', '_'], "");
    lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("secret")
        || lower.contains("token")
        || matches!(lower.as_str(), "pwd" | "pass" | "auth" | "authorization" | "accesskey" | "privatekey")
        || lower.contains("apikey")
        || lower.contains("passphrase")
}

fn split_profile_for_storage(prof: &ConnectionProfile) -> (ConnectionProfile, ConnectionSecret) {
    let mut clean = prof.clone();
    let mut secret = ConnectionSecret::default();

    if !clean.password.is_empty() {
        secret.password = std::mem::take(&mut clean.password);
    }

    secret.uri = clean.uri.take();
    if clean.file_path.as_deref().is_some_and(|path| path.contains("://")) {
        secret.remote_path = clean.file_path.take();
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
    if !key_path.try_exists()? {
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
        assert!(!disk_json.contains("mongodb+srv://"));

        let disk_vault = fs::read_to_string(dir.join(VAULT_FILE_NAME)).unwrap();
        assert!(!disk_vault.contains("s3cr3t!Passw0rd"));
        assert!(!disk_vault.contains("tok_live_987654"));

        let reloaded = CredentialVault::load_profiles(&dir).unwrap();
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

        let loaded = CredentialVault::load_profiles(&dir).unwrap();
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
    fn moves_opaque_and_remote_addresses_into_the_vault_without_losing_legacy_values() {
        let dir = temp_config_dir("addresses");
        let mut pg = ConnectionProfile::new("PG", EngineKind::PostgreSql);
        pg.uri = Some("host=db.internal user=me password=opaque_secret".into());
        let mut remote = ConnectionProfile::new("Remote", EngineKind::LibSql);
        remote.file_path = Some("libsql://example.test/path_secret?key=url_secret#fragment_secret".into());
        remote.options.insert("api-key".into(), "option_secret".into());
        let mut legacy = ConnectionProfile::new("Legacy", EngineKind::MongoDb);
        legacy.uri = Some("mongodb://user:real_secret@host/db?authSource=admin".into());
        let mut old_metadata = legacy.clone();
        old_metadata.uri = Some("mongodb://user@host/db?authSource=admin".into());
        let key = load_or_create_key(&dir).unwrap();
        let mut old_vault = BTreeMap::new();
        old_vault.insert(legacy.id, split_profile_for_storage(&legacy).1);
        fs::write(dir.join(VAULT_FILE_NAME), encrypt_vault(&key, &old_vault).unwrap()).unwrap();
        let metadata = dir.join("connections.json");
        fs::write(&metadata, serde_json::to_vec(&[pg.clone(), remote.clone(), old_metadata]).unwrap()).unwrap();
        for _ in 0..2 {
            let loaded = CredentialVault::load_profiles(&dir).unwrap();
            assert_eq!(loaded[0].uri, pg.uri);
            assert_eq!(loaded[1].file_path, remote.file_path);
            assert_eq!(loaded[1].options, remote.options);
            assert_eq!(loaded[2].uri, legacy.uri);
            assert!(!fs::read_to_string(&metadata).unwrap().contains("_secret"));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damaged_or_missing_files_cannot_be_overwritten_by_a_later_save() {
        for filename in ["connections.json", KEY_FILE_NAME, VAULT_FILE_NAME] {
            for missing in [true, false] {
                let dir = temp_config_dir("damaged");
                let mut profile = ConnectionProfile::new("PG", EngineKind::PostgreSql);
                profile.password = "test_password".into();
                CredentialVault::save_profiles(&dir, &[profile]).unwrap();
                if missing {
                    fs::remove_file(dir.join(filename)).unwrap();
                } else {
                    fs::write(dir.join(filename), b"invalid").unwrap();
                }
                let snapshot = || ["connections.json", KEY_FILE_NAME, VAULT_FILE_NAME]
                    .map(|file| fs::read(dir.join(file)).ok());
                let before = snapshot();
                assert!(CredentialVault::load_profiles(&dir).is_err());
                assert!(CredentialVault::save_profiles(&dir, &[]).is_err());
                assert!(before == snapshot());
                fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn visibility_changes_reuse_ciphertext_and_deletion_removes_credentials() {
        let dir = temp_config_dir("visibility");
        let mut profile = ConnectionProfile::new("PG", EngineKind::PostgreSql);
        profile.password = "test_password".into();
        let vault = dir.join(VAULT_FILE_NAME);
        CredentialVault::save_profiles(&dir, std::slice::from_ref(&profile)).unwrap();
        let before = fs::read(&vault).unwrap();
        profile.hidden = true;
        CredentialVault::save_profiles(&dir, &[profile]).unwrap();
        assert_eq!(before, fs::read(&vault).unwrap());
        assert!(CredentialVault::load_profiles(&dir).unwrap()[0].hidden);
        CredentialVault::save_profiles(&dir, &[]).unwrap();
        assert!(CredentialVault::load_profiles(&dir).unwrap().is_empty());
        assert!(CredentialVault::load_secrets(&dir, &[]).unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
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
                remote_path: None,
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
