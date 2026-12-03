//! M3: profiles, stored sessions and encrypted secrets (PBKDF2 + AES-256-CBC).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use aes::Aes256;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use cbc::{Decryptor, Encryptor};
use pbkdf2::pbkdf2_hmac;
use pbkdf2::sha2::Sha256;
use serde::{Deserialize, Serialize};

type BoxError = Box<dyn std::error::Error>;

/// Master password CPU cost; raise it (e.g. 600k) if it feels too cheap.
const ITERATIONS: u32 = 100_000;

const AES_KEY_LEN: usize = 32;
const IV_LEN: usize = 16;

/// One stored session; every field is `default` so older JSON still loads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct StoredSession {
    pub uuid: String,
    pub label: String,
    pub group: String,
    pub icon: String,
    pub protocol: String,
    pub system: String,
    pub target: String,
    pub port: u16,
    pub user: String,
    pub term: String,
    pub key: String,
    /// SSH only: open an SFTP pane (remote file browser) next to the shell.
    pub sftp: bool,
    /// Plaintext password is a legacy fallback; new sessions seal a blob (see `seal_secrets`).
    pub password: String,
    /// Passphrase of an encrypted key (`session.keyPassphrase`); sealed like `password`.
    #[serde(default)]
    pub key_passphrase: String,
    /// `session.proxyCommand`: a program whose stdio carries the TCP stream.
    #[serde(default)]
    pub proxy_command: String,
    /// `ssh.agentForwarding`: offer `$SSH_AUTH_SOCK` to the server.
    #[serde(default)]
    pub agent_forward: bool,
    /// Name of the saved password this session logs in with (`terminal/onekeys.config`).
    #[serde(rename = "oneKey")]
    pub one_key: String,
}

/// One entry of the per-profile password manager (`terminal/onekeys.config`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StoredPassword {
    pub name: String,
    pub user: String,
    /// `{cipher}terminal/onekey.<name>.password` once sealed, plaintext only in memory.
    pub password: String,
}

impl StoredPassword {
    /// Path of this entry's encrypted password blob.
    fn secret_path(&self) -> String {
        format!("terminal/onekey.{}.password", self.name)
    }
}

impl StoredSession {
    /// Path of this session's encrypted password blob (also used by the GUI when sealing).
    pub fn secret_path(&self) -> String {
        format!("terminal/session.{}.password", self.uuid)
    }
}

impl StoredSession {
    /// Session from the CLI (`--ssh`): the UUID is made now, the rest comes from the endpoint.
    pub fn from_endpoint(endpoint: &crate::ssh::Endpoint) -> Self {
        Self {
            uuid: uuid(),
            label: format!("{}@{}", endpoint.user, endpoint.host),
            protocol: "ssh".to_owned(),
            system: "linux".to_owned(),
            target: endpoint.host.clone(),
            port: endpoint.port,
            user: endpoint.user.clone(),
            term: "xterm-256color".to_owned(),
            ..Self::default()
        }
    }
}

/// One user profile under `profiles/<name>/`.
#[derive(Clone)]
pub struct Profile {
    pub name: String,
    pub root: PathBuf,
}

impl Profile {
    /// Replace each session `password` with an encrypted blob; needs a master password set.
    pub fn seal_secrets(
        &self,
        sessions: &mut [StoredSession],
        password: &str,
    ) -> Result<(), BoxError> {
        let key = self.key_for(password);
        for session in sessions.iter_mut() {
            if !session.password.is_empty() {
                let path = session.secret_path();
                self.save_secret_keyed(&path, &key, &session.password)?;
                // ponytail: only the path lands in JSON, so readers know a password exists without plaintext.
                session.password = format!("{{cipher}}{path}");
            }
            if !session.key_passphrase.is_empty() {
                let path = format!("terminal/session.{}.keypassphrase", session.uuid);
                self.save_secret_keyed(&path, &key, &session.key_passphrase)?;
                session.key_passphrase = format!("{{cipher}}{path}");
            }
        }
        Ok(())
    }

    /// Write decrypted passwords back into `sessions`; a missing blob or wrong key is skipped.
    pub fn unseal_secrets(&self, sessions: &mut [StoredSession], password: &str) {
        let key = self.key_for(password);
        for session in sessions.iter_mut() {
            for field in [&mut session.password, &mut session.key_passphrase] {
                let Some(path) = field.strip_prefix("{cipher}") else {
                    continue;
                };
                let path = path.to_owned();
                if let Ok(plaintext) = self.load_secret_keyed(&path, &key) {
                    *field = plaintext;
                }
            }
        }
    }

    /// Password manager entries; seal them with `seal_passwords` before `save_passwords`.
    pub fn load_passwords(&self) -> Result<Vec<StoredPassword>, BoxError> {
        read_json(&self.passwords_path())
    }

    pub fn save_passwords(&self, passwords: &[StoredPassword]) -> Result<(), BoxError> {
        write_json(&self.passwords_path(), passwords)
    }

    /// Same sealing as sessions: each entry's `password` becomes a `{cipher}` blob reference.
    pub fn seal_passwords(
        &self,
        passwords: &mut [StoredPassword],
        password: &str,
    ) -> Result<(), BoxError> {
        let key = self.key_for(password);
        for entry in passwords.iter_mut() {
            if entry.password.is_empty() {
                continue;
            }
            let path = entry.secret_path();
            self.save_secret_keyed(&path, &key, &entry.password)?;
            entry.password = format!("{{cipher}}{path}");
        }
        Ok(())
    }

    /// Fill in plaintext passwords; entries whose blob is missing/undecryptable keep the marker.
    pub fn unseal_passwords(&self, passwords: &mut [StoredPassword], password: &str) {
        let key = self.key_for(password);
        for entry in passwords.iter_mut() {
            let Some(path) = entry.password.strip_prefix("{cipher}") else {
                continue;
            };
            let path = path.to_owned();
            if let Ok(plaintext) = self.load_secret_keyed(&path, &key) {
                entry.password = plaintext;
            }
        }
    }

    /// Password a session logs in with: its `oneKey` entry first, then its own blob/plaintext.
    pub fn password_for(
        &self,
        session: &StoredSession,
        passwords: &[StoredPassword],
        master: &str,
    ) -> Option<String> {
        if !session.one_key.is_empty()
            && let Some(entry) = passwords.iter().find(|entry| entry.name == session.one_key)
            && !entry.password.is_empty()
        {
            return Some(self.reveal(&entry.password, master));
        }
        (!session.password.is_empty()).then(|| self.reveal(&session.password, master))
    }

    /// Plaintext behind a `{cipher}` marker; a blob that cannot be read comes back empty.
    fn reveal(&self, stored: &str, master: &str) -> String {
        match stored.strip_prefix("{cipher}") {
            Some(path) => self.load_secret(path, master).unwrap_or_default(),
            None => stored.to_owned(),
        }
    }
}

impl Profile {
    pub fn open(name: impl Into<String>) -> Self {
        let name = name.into();
        let root = profiles_root().join(&name);
        Self { name, root }
    }

    fn sessions_path(&self) -> PathBuf {
        self.root.join("terminal/user.sessions")
    }

    /// Password manager store; the WindTerm name for one-key login entries.
    fn passwords_path(&self) -> PathBuf {
        self.root.join("terminal/onekeys.config")
    }

    /// Every profile name under the data root (sorted), for the Tools -> Profiles dialog.
    pub fn names() -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(profiles_root()) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Create the profile directory so a new profile opens with empty sessions/config.
    pub fn create(&self) -> Result<(), BoxError> {
        std::fs::create_dir_all(self.root.join("terminal"))?;
        Ok(())
    }

    fn config_path(&self) -> PathBuf {
        self.root.join("user.config")
    }

    pub fn save_sessions(&self, sessions: &[StoredSession]) -> Result<(), BoxError> {
        write_json(&self.sessions_path(), sessions)
    }

    pub fn load_sessions(&self) -> Result<Vec<StoredSession>, BoxError> {
        read_json(&self.sessions_path())
    }

    /// Read one `user.config` value (e.g. `text.zoomFactor`).
    pub fn config_value(&self, key: &str) -> Option<serde_json::Value> {
        read_json::<BTreeMap<String, serde_json::Value>>(&self.config_path())
            .unwrap_or_default()
            .remove(key)
    }

    /// The whole `user.config` (GUI Settings dialog reads/writes several keys at once).
    pub fn config_map(&self) -> BTreeMap<String, serde_json::Value> {
        read_json(&self.config_path()).unwrap_or_default()
    }

    /// Replace `user.config`; pass the map from `config_map` so the master-password keys survive.
    pub fn set_config_map(
        &self,
        config: &BTreeMap<String, serde_json::Value>,
    ) -> Result<(), BoxError> {
        write_json(&self.config_path(), config)
    }

    /// Persist one `user.config` value; the master-password keys in there are preserved.
    pub fn set_config_value(&self, key: &str, value: serde_json::Value) -> Result<(), BoxError> {
        let mut config: BTreeMap<String, serde_json::Value> =
            read_json(&self.config_path()).unwrap_or_default();
        config.insert(key.to_owned(), value);
        write_json(&self.config_path(), &config)
    }

    /// Whether this profile has a master password set.
    pub fn has_master_password(&self) -> bool {
        let config: BTreeMap<String, serde_json::Value> =
            read_json(&self.config_path()).unwrap_or_default();
        config
            .get("application.masterPassword")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    }

    /// Set the master password: `application.masterPassword` + `fingerprint` + `uuidSalt`.
    pub fn set_master_password(&self, password: &str) -> Result<(), BoxError> {
        let salt = random_bytes(IV_LEN);
        let fingerprint = derive_key(password, &salt);
        let mut config: BTreeMap<String, serde_json::Value> =
            read_json(&self.config_path()).unwrap_or_default();
        config.insert("application.masterPassword".to_owned(), true.into());
        config.insert("application.uuidSalt".to_owned(), B64.encode(salt).into());
        config.insert(
            "application.fingerprint".to_owned(),
            B64.encode(fingerprint).into(),
        );
        write_json(&self.config_path(), &config)
    }

    /// Verify the master password through the PBKDF2 fingerprint; without one it is always `false`.
    pub fn verify_master_password(&self, password: &str) -> bool {
        let Ok(config) = read_json::<BTreeMap<String, serde_json::Value>>(&self.config_path())
        else {
            return false;
        };
        let (Some(salt), Some(fingerprint)) = (
            config
                .get("application.uuidSalt")
                .and_then(serde_json::Value::as_str),
            config
                .get("application.fingerprint")
                .and_then(serde_json::Value::as_str),
        ) else {
            return false;
        };
        let (Ok(salt), Ok(fingerprint)) = (B64.decode(salt), B64.decode(fingerprint)) else {
            return false;
        };
        // Not a constant-time comparison: it only blocks offline guessing.
        fingerprint == derive_key(password, &salt)
    }

    /// Write `path` (profile-relative) as `base64(IV || ciphertext)` keyed by the master password.
    pub fn save_secret(&self, path: &str, password: &str, plaintext: &str) -> Result<(), BoxError> {
        self.save_secret_keyed(path, &self.key_for(password), plaintext)
    }

    /// `save_secret` with the AES key already derived (one PBKDF2 for a whole batch).
    fn save_secret_keyed(
        &self,
        path: &str,
        key: &[u8; AES_KEY_LEN],
        plaintext: &str,
    ) -> Result<(), BoxError> {
        let mut iv = [0u8; IV_LEN];
        rand::fill(iv.as_mut_slice());
        let ciphertext = Encryptor::<Aes256>::new(&(*key).into(), &iv.into())
            .encrypt_padded_vec::<Pkcs7>(plaintext.as_bytes());
        let mut blob = iv.to_vec();
        blob.extend_from_slice(&ciphertext);
        let path = self.root.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, B64.encode(blob))?;
        Ok(())
    }

    /// Read + decrypt `path`; a wrong password is an `Err`, never a panic.
    pub fn load_secret(&self, path: &str, password: &str) -> Result<String, BoxError> {
        self.load_secret_keyed(path, &self.key_for(password))
    }

    /// `load_secret` with the AES key already derived (one PBKDF2 for a whole batch).
    fn load_secret_keyed(&self, path: &str, key: &[u8; AES_KEY_LEN]) -> Result<String, BoxError> {
        let raw = B64.decode(std::fs::read_to_string(self.root.join(path))?.trim())?;
        if raw.len() <= IV_LEN {
            return Err("blob rahasia terlalu pendek".into());
        }
        let (iv, ciphertext) = raw.split_at(IV_LEN);
        let iv: [u8; IV_LEN] = iv.try_into()?;
        let plaintext = Decryptor::<Aes256>::new(&(*key).into(), &iv.into())
            .decrypt_padded_vec::<Pkcs7>(ciphertext)
            .map_err(|_| "master password salah atau data rusak")?;
        String::from_utf8(plaintext).map_err(Into::into)
    }

    /// This session's AES key: PBKDF2(password, salt = profile name).
    fn key_for(&self, password: &str) -> [u8; AES_KEY_LEN] {
        derive_key(password, self.name.as_bytes())
    }
    /// Remove the whole profile directory (sessions, passwords, config).
    pub fn delete(&self) -> Result<(), BoxError> {
        std::fs::remove_dir_all(&self.root)?;
        Ok(())
    }
}

/// Root of the user data tree: `$NEOTERM_HOME` when set, else `~/.neoterm`.
pub fn data_root() -> PathBuf {
    match std::env::var_os("NEOTERM_HOME") {
        Some(root) if !root.is_empty() => PathBuf::from(root),
        _ => match std::env::var_os("HOME") {
            Some(home) => Path::new(&home).join(".neoterm"),
            None => PathBuf::from(".neoterm"),
        },
    }
}

/// `<data root>/profiles`; tests set `Profile.root` so the environment is never touched.
pub fn profiles_root() -> PathBuf {
    data_root().join("profiles")
}

/// Marker file holding the profile the GUI last switched to.
fn active_path() -> PathBuf {
    data_root().join("active")
}

/// Profile for this start: `$NEOTERM_PROFILE` wins, then the GUI's last choice, else `default`.
pub fn active_name() -> String {
    if let Ok(name) = std::env::var("NEOTERM_PROFILE")
        && !name.is_empty()
    {
        return name;
    }
    std::fs::read_to_string(active_path())
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

/// Remember a profile switch for the next start (the running app switches in place).
pub fn set_active_name(name: &str) -> Result<(), BoxError> {
    let path = active_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, name)?;
    Ok(())
}

/// PBKDF2-HMAC-SHA256 -> 32 bytes.
fn derive_key(password: &str, salt: &[u8]) -> [u8; AES_KEY_LEN] {
    let mut key = [0u8; AES_KEY_LEN];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, ITERATIONS, &mut key);
    key
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    rand::fill(bytes.as_mut_slice());
    bytes
}

/// Dependency-free UUID v4: 128 random bits with version/variant bits set.
pub fn uuid() -> String {
    let mut bytes = [0u8; 16];
    rand::fill(bytes.as_mut_slice());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Profile and password-manager names; both become file names, so no separators or dots.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, BoxError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(&text)?),
        // No file yet = default values, not an error.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

/// Atomic write (tmp + rename) so sessions survive a dying process.
fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), BoxError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(serde_json::to_string_pretty(value)?.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Profile in a unique dir; `root` is set explicitly so tests never touch the real `$HOME`.
    fn profile(name: &str) -> Profile {
        let root = std::env::temp_dir().join(format!("neoterm-{}", uuid()));
        Profile {
            name: name.to_owned(),
            root: root.join(name),
        }
    }

    #[test]
    fn sessions_roundtrip_through_disk() {
        let profile = profile("default");
        assert!(profile.load_sessions().unwrap().is_empty());
        let session = StoredSession {
            uuid: uuid(),
            label: "prod".to_owned(),
            target: "example.com".to_owned(),
            port: 22,
            user: "root".to_owned(),
            ..StoredSession::default()
        };
        profile
            .save_sessions(std::slice::from_ref(&session))
            .unwrap();
        assert_eq!(profile.load_sessions().unwrap(), vec![session]);
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn secret_roundtrip_and_wrong_password_fails() {
        let profile = profile("default");
        profile
            .save_secret("global/greeting", "hunter2", "halo dunia")
            .unwrap();
        assert_eq!(
            profile.load_secret("global/greeting", "hunter2").unwrap(),
            "halo dunia"
        );
        assert!(profile.load_secret("global/greeting", "salah").is_err());
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn secret_blob_is_iv_plus_ciphertext_blocks() {
        let profile = profile("default");
        profile
            .save_secret("global/greeting", "p", "hello")
            .unwrap();
        let blob = B64
            .decode(std::fs::read_to_string(profile.root.join("global/greeting")).unwrap())
            .unwrap();
        // 16-byte IV + ciphertext in 16-byte blocks.
        assert!(blob.len() > IV_LEN);
        assert_eq!((blob.len() - IV_LEN) % 16, 0);
        // A random IV means the same message yields a different blob.
        profile
            .save_secret("global/greeting", "p", "hello")
            .unwrap();
        let again = B64
            .decode(std::fs::read_to_string(profile.root.join("global/greeting")).unwrap())
            .unwrap();
        assert_ne!(blob, again);
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn delete_removes_the_whole_profile_tree() {
        let profile = profile("default");
        profile.create().unwrap();
        profile.save_sessions(&[]).unwrap();
        assert!(profile.root.is_dir());
        profile.delete().unwrap();
        assert!(!profile.root.exists(), "direktori profil masih ada");
    }

    #[test]
    fn master_password_is_hashed_not_stored() {
        let profile = profile("default");
        assert!(!profile.has_master_password());
        profile.set_master_password("hunter2").unwrap();
        assert!(profile.has_master_password());
        let raw = std::fs::read_to_string(profile.root.join("user.config")).unwrap();
        assert!(
            !raw.contains("hunter2"),
            "password polos tidak boleh tertulis: {raw}"
        );
        assert!(profile.verify_master_password("hunter2"));
        assert!(!profile.verify_master_password("salah"));
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn config_values_roundtrip_without_clobbering_the_master_password() {
        let profile = profile("default");
        profile.set_master_password("hunter2").unwrap();
        profile
            .set_config_value("text.zoomFactor", serde_json::json!(1.5))
            .unwrap();
        assert_eq!(
            profile.config_value("text.zoomFactor"),
            Some(serde_json::json!(1.5))
        );
        assert_eq!(profile.config_value("text.tidakAda"), None);
        // The master password keys survive a config write.
        assert!(profile.has_master_password());
        assert!(profile.verify_master_password("hunter2"));
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn session_password_is_sealed_and_unsealed() {
        let profile = profile("default");
        let session = StoredSession {
            uuid: uuid(),
            label: "prod".to_owned(),
            password: "rahasia".to_owned(),
            ..StoredSession::default()
        };
        let mut sessions = vec![session];
        profile.seal_secrets(&mut sessions, "master").unwrap();
        // Stored as a blob reference, not plaintext.
        let marker = sessions[0].password.clone();
        assert!(marker.starts_with("{cipher}"), "{marker}");
        profile.save_sessions(&sessions).unwrap();
        let raw = std::fs::read_to_string(profile.sessions_path()).unwrap();
        assert!(!raw.contains("rahasia"), "plaintext bocor: {raw}");

        let mut loaded = profile.load_sessions().unwrap();
        profile.unseal_secrets(&mut loaded, "master");
        assert_eq!(loaded[0].password, "rahasia");
        // Wrong master password leaves the password as written (a blob reference).
        let mut wrong = profile.load_sessions().unwrap();
        profile.unseal_secrets(&mut wrong, "salah");
        assert!(wrong[0].password.starts_with("{cipher}"));
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn password_manager_roundtrip_and_session_one_key_resolves() {
        let profile = profile("default");
        let mut entries = vec![
            StoredPassword {
                name: "prod".to_owned(),
                user: "root".to_owned(),
                password: "rahasia".to_owned(),
            },
            StoredPassword {
                name: "lab".to_owned(),
                user: String::new(),
                password: "lab123".to_owned(),
            },
        ];
        profile.seal_passwords(&mut entries, "master").unwrap();
        assert!(
            entries[0]
                .password
                .starts_with("{cipher}terminal/onekey.prod.password")
        );
        profile.save_passwords(&entries).unwrap();
        let raw = std::fs::read_to_string(profile.root.join("terminal/onekeys.config")).unwrap();
        assert!(!raw.contains("rahasia"), "plaintext bocor: {raw}");

        let mut loaded = profile.load_passwords().unwrap();
        profile.unseal_passwords(&mut loaded, "master");
        assert_eq!(loaded[0].password, "rahasia");
        assert_eq!(loaded[1].password, "lab123");
        // A wrong master password keeps the markers instead of failing.
        let mut wrong = profile.load_passwords().unwrap();
        profile.unseal_passwords(&mut wrong, "salah");
        assert!(wrong[0].password.starts_with("{cipher}"));

        let session = StoredSession {
            one_key: "prod".to_owned(),
            ..StoredSession::default()
        };
        assert_eq!(
            profile.password_for(&session, &loaded, "master").as_deref(),
            Some("rahasia")
        );
        // An unknown entry name falls back to the session's own (empty) password.
        let missing = StoredSession {
            one_key: "hilang".to_owned(),
            ..StoredSession::default()
        };
        assert_eq!(profile.password_for(&missing, &loaded, "master"), None);
        std::fs::remove_dir_all(&profile.root).unwrap();
    }

    #[test]
    fn profile_names_are_safe_file_names() {
        assert!(valid_name("default"));
        assert!(valid_name("work-2026"));
        assert!(!valid_name(""));
        assert!(!valid_name("../keluar"));
        assert!(!valid_name(".hidden"));
        assert!(!valid_name("a/b"));
    }

    #[test]
    fn uuid_looks_like_v4() {
        let id = uuid();
        assert_eq!(id.len(), 36);
        let parts: Vec<&str> = id.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
    }
}
