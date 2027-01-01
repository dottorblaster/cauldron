use crate::config::APP_ID;
use anyhow::{anyhow, bail, Context, Result};
use relm4::gtk::glib;
use serde::de::{self, Deserialize};
use serde::{Deserialize as DeriveDeserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const CREDENTIALS_FILE: &str = "tokens.json";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, PartialEq, Eq, Serialize, DeriveDeserialize)]
pub struct TokenPair {
    pub oauth_token: String,
    pub oauth_token_secret: String,
}

impl std::fmt::Debug for TokenPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenPair")
            .field("oauth_token", &"[REDACTED]")
            .field("oauth_token_secret", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Credentials {
    pub access_token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth_token_secret: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("access_token", &"[REDACTED]")
            .field("account_id", &self.account_id)
            .field("username", &self.username)
            .field(
                "oauth_token_secret",
                &self.oauth_token_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl Credentials {
    pub fn new(access_token: impl Into<String>) -> Self {
        Self {
            access_token: access_token.into(),
            account_id: None,
            username: None,
            oauth_token_secret: None,
        }
    }

    pub fn from_token_pair(pair: TokenPair) -> Self {
        let secret = (!pair.oauth_token_secret.is_empty()).then_some(pair.oauth_token_secret);
        Self {
            access_token: pair.oauth_token,
            account_id: None,
            username: None,
            oauth_token_secret: secret,
        }
    }

    pub fn with_account_identity(mut self, account_id: i64, username: impl Into<String>) -> Self {
        self.account_id = Some(account_id);
        self.username = Some(username.into());
        self
    }

    pub fn with_username(mut self, username: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self
    }

    pub fn with_legacy_secret(mut self, secret: impl Into<String>) -> Self {
        let secret = secret.into();
        self.oauth_token_secret = (!secret.is_empty()).then_some(secret);
        self
    }

    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn account_id(&self) -> Option<i64> {
        self.account_id
    }

    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    pub fn oauth_token_secret(&self) -> Option<&str> {
        self.oauth_token_secret.as_deref()
    }
}

impl From<TokenPair> for Credentials {
    fn from(pair: TokenPair) -> Self {
        Self::from_token_pair(pair)
    }
}

impl<'de> Deserialize<'de> for Credentials {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        parse_credentials_value(&value).map_err(de::Error::custom)
    }
}

pub trait IntoCredentials {
    fn as_credentials(&self) -> Credentials;
}

impl IntoCredentials for Credentials {
    fn as_credentials(&self) -> Credentials {
        self.clone()
    }
}

impl IntoCredentials for TokenPair {
    fn as_credentials(&self) -> Credentials {
        Credentials::from_token_pair(self.clone())
    }
}

pub fn credentials_path() -> PathBuf {
    let mut path = glib::user_data_dir();
    path.push(APP_ID);
    path.push(CREDENTIALS_FILE);
    path
}

fn string_field(
    object: &serde_json::Map<String, serde_json::Value>,
    names: &[&str],
) -> Result<Option<String>> {
    for name in names {
        if let Some(value) = object.get(*name) {
            return match value {
                serde_json::Value::String(value) => Ok(Some(value.clone())),
                serde_json::Value::Null => Ok(None),
                _ => bail!("Credential field `{name}` must be a string"),
            };
        }
    }
    Ok(None)
}

fn optional_i64_field(
    object: &serde_json::Map<String, serde_json::Value>,
    names: &[&str],
) -> Result<Option<i64>> {
    for name in names {
        if let Some(value) = object.get(*name) {
            return match value {
                serde_json::Value::Null => Ok(None),
                serde_json::Value::Number(number) => number
                    .as_i64()
                    .map(Some)
                    .ok_or_else(|| anyhow!("Credential field `{name}` must be an integer")),
                serde_json::Value::String(value) => {
                    let value = value.trim();
                    if value.is_empty() {
                        Ok(None)
                    } else {
                        value
                            .parse::<i64>()
                            .map(Some)
                            .map_err(|_| anyhow!("Credential field `{name}` must be an integer"))
                    }
                }
                _ => bail!("Credential field `{name}` must be an integer"),
            };
        }
    }
    Ok(None)
}

fn parse_credentials_value(value: &serde_json::Value) -> Result<Credentials> {
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("Credential file must contain a JSON object"))?;
    let account = object
        .get("account")
        .or_else(|| object.get("user"))
        .and_then(|value| value.as_object());

    let token = match string_field(object, &["access_token"])? {
        Some(token) => token,
        None => match string_field(object, &["oauth_token", "token"])? {
            Some(token) => token,
            None => bail!("Credential file does not contain an access token"),
        },
    };
    if token.trim().is_empty() {
        bail!("Credential file contains an empty access token");
    }

    let account_id = match optional_i64_field(object, &["account_id", "user_id"])? {
        Some(account_id) => Some(account_id),
        None => match account {
            Some(account) => optional_i64_field(account, &["id", "user_id"])?,
            None => None,
        },
    };

    let username = match string_field(object, &["username"])? {
        Some(username) => Some(username),
        None => match account {
            Some(account) => string_field(account, &["username"])?,
            None => None,
        },
    }
    .filter(|username| !username.is_empty());

    let oauth_token_secret =
        string_field(object, &["oauth_token_secret"])?.filter(|secret| !secret.is_empty());

    Ok(Credentials {
        access_token: token,
        account_id,
        username,
        oauth_token_secret,
    })
}

pub fn parse_credentials(contents: &str) -> Result<Credentials> {
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        bail!("Credential file is empty");
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).context("Credential file is not valid JSON")?;
    parse_credentials_value(&value)
}

fn storage_is_legacy(contents: &str) -> Result<bool> {
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        bail!("Credential file is empty");
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).context("Credential file is not valid JSON")?;
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("Credential file must contain a JSON object"))?;
    Ok(!object.contains_key("access_token")
        && (object.contains_key("oauth_token") || object.contains_key("oauth_token_secret")))
}

fn read_contents(path: &Path) -> Result<Option<String>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Could not open credentials at {}", path.display()));
        }
    };
    let mut contents = String::new();
    file.read_to_string(&mut contents)
        .with_context(|| format!("Could not read credentials at {}", path.display()))?;
    Ok(Some(contents))
}

pub fn load_credentials_at(path: &Path) -> Result<Option<Credentials>> {
    let Some(contents) = read_contents(path)? else {
        return Ok(None);
    };
    parse_credentials(&contents)
        .with_context(|| format!("Could not parse credentials at {}", path.display()))
        .map(Some)
}

pub fn load_credentials() -> Result<Option<Credentials>> {
    load_credentials_at(&credentials_path())
}

pub fn read_credentials() -> Result<Option<Credentials>> {
    load_credentials()
}

pub fn read_credentials_at(path: &Path) -> Result<Option<Credentials>> {
    load_credentials_at(path)
}

pub type StoredCredentials = Credentials;
pub type AuthToken = Credentials;

fn temp_path_for(path: &Path) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| CREDENTIALS_FILE.to_string());
    let temp_name = format!(".{}.tmp.{}.{}", file_name, std::process::id(), counter);
    match path.parent() {
        Some(parent) => parent.join(temp_name),
        None => PathBuf::from(temp_name),
    }
}

#[cfg(unix)]
fn owner_only_mode(options: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn owner_only_mode(_options: &mut OpenOptions) {}

#[cfg(unix)]
fn set_owner_only_permissions(file: &File) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .context("Could not set owner-only credentials permissions")
}

#[cfg(not(unix))]
fn set_owner_only_permissions(_file: &File) -> Result<()> {
    Ok(())
}

fn sync_directory(path: &Path) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let directory = File::open(parent)
        .with_context(|| format!("Could not open credentials directory {}", parent.display()))?;
    directory
        .sync_all()
        .with_context(|| format!("Could not sync credentials directory {}", parent.display()))
}

fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "Could not create credentials directory {}",
            parent.display()
        )
    })?;

    let temp_path = temp_path_for(path);
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).truncate(true);
        owner_only_mode(&mut options);
        let mut file = options.open(&temp_path).with_context(|| {
            format!(
                "Could not create temporary credentials file {}",
                temp_path.display()
            )
        })?;
        set_owner_only_permissions(&file)?;
        file.write_all(contents).with_context(|| {
            format!(
                "Could not write temporary credentials file {}",
                temp_path.display()
            )
        })?;
        file.sync_all().with_context(|| {
            format!(
                "Could not sync temporary credentials file {}",
                temp_path.display()
            )
        })?;
        drop(file);
        fs::rename(&temp_path, path).with_context(|| {
            format!(
                "Could not replace credentials file {} with {}",
                path.display(),
                temp_path.display()
            )
        })?;
        sync_directory(path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

pub fn save_credentials_at(path: &Path, credentials: &Credentials) -> Result<()> {
    if credentials.access_token.trim().is_empty() {
        bail!("Cannot save empty access token");
    }
    let mut normalized = credentials.clone();
    normalized.oauth_token_secret = normalized
        .oauth_token_secret
        .filter(|secret| !secret.is_empty());
    normalized.username = normalized.username.filter(|username| !username.is_empty());
    let json = serde_json::to_vec(&normalized).context("Could not serialize credentials")?;
    write_atomic(path, &json)
}

pub fn save_credentials(credentials: &Credentials) -> Result<()> {
    save_credentials_at(&credentials_path(), credentials)
}

pub fn save_tokens<T: IntoCredentials + ?Sized>(tokens: &T) -> Result<()> {
    save_credentials(&tokens.as_credentials())
}

pub fn read_tokens() -> Result<Credentials> {
    load_credentials()?.ok_or_else(|| anyhow!("No stored credentials"))
}

pub fn migrate_legacy_credentials_at(path: &Path) -> Result<Option<Credentials>> {
    let Some(contents) = read_contents(path)? else {
        return Ok(None);
    };
    let legacy = storage_is_legacy(&contents)
        .with_context(|| format!("Could not parse credentials at {}", path.display()))?;
    let credentials = parse_credentials(&contents)
        .with_context(|| format!("Could not parse credentials at {}", path.display()))?;
    if legacy {
        save_credentials_at(path, &credentials)?;
    }
    Ok(Some(credentials))
}

pub fn migrate_legacy_credentials() -> Result<Option<Credentials>> {
    migrate_legacy_credentials_at(&credentials_path())
}

fn remove_file_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("Could not remove credentials file {}", path.display())),
    }
}

fn remove_temp_files(path: &Path) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| CREDENTIALS_FILE.to_string());
    let prefix = format!(".{}.tmp.", file_name);
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("Could not read credentials directory {}", parent.display())
            });
        }
    };
    for entry in entries {
        let entry = entry.with_context(|| {
            format!("Could not read credentials directory {}", parent.display())
        })?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(&prefix) {
            remove_file_if_exists(&entry.path())?;
        }
    }
    Ok(())
}

pub fn clear_credentials_at(path: &Path) -> Result<()> {
    remove_file_if_exists(path)?;
    remove_temp_files(path)
}

pub fn clear_credentials() -> Result<()> {
    clear_credentials_at(&credentials_path())
}

pub fn clear_tokens() -> Result<()> {
    clear_credentials()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "cauldron-token-test-{}-{}-{}",
                label,
                std::process::id(),
                counter
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755));
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn credentials_path(dir: &TempDir) -> PathBuf {
        dir.path().join("tokens.json")
    }

    #[test]
    fn reads_legacy_token_pair_fixture() {
        let credentials = parse_credentials(
            r#"{"oauth_token":"legacy-token","oauth_token_secret":"legacy-secret"}"#,
        )
        .unwrap();

        assert_eq!(credentials.access_token, "legacy-token");
        assert_eq!(credentials.oauth_token_secret(), Some("legacy-secret"));
        assert_eq!(credentials.account_id(), None);
        assert_eq!(credentials.username(), None);
    }

    #[test]
    fn reads_new_credentials_fixture() {
        let credentials = parse_credentials(
            r#"{"access_token":"new-token","account_id":42,"username":"reader"}"#,
        )
        .unwrap();

        assert_eq!(credentials.access_token, "new-token");
        assert_eq!(credentials.oauth_token_secret(), None);
        assert_eq!(credentials.account_id(), Some(42));
        assert_eq!(credentials.username(), Some("reader"));
    }

    #[test]
    fn rejects_empty_and_corrupt_files() {
        let dir = TempDir::new("corrupt");
        let path = credentials_path(&dir);

        fs::write(&path, "").unwrap();
        assert!(load_credentials_at(&path).is_err());

        fs::write(&path, "not json").unwrap();
        assert!(load_credentials_at(&path).is_err());

        fs::write(&path, "{}").unwrap();
        assert!(load_credentials_at(&path).is_err());

        fs::write(&path, r#"{"access_token":""}"#).unwrap();
        assert!(load_credentials_at(&path).is_err());

        fs::write(&path, r#"{"access_token":123}"#).unwrap();
        assert!(load_credentials_at(&path).is_err());
    }

    #[test]
    fn missing_credentials_file_is_not_an_error() {
        let dir = TempDir::new("missing");
        assert_eq!(load_credentials_at(&credentials_path(&dir)).unwrap(), None);
    }

    #[test]
    fn saves_and_loads_credentials_with_owner_only_permissions() {
        let dir = TempDir::new("save-load");
        let path = credentials_path(&dir);
        let credentials = Credentials::new("secret-token")
            .with_account_identity(7, "reader")
            .with_legacy_secret("secret-secret");

        save_credentials_at(&path, &credentials).unwrap();

        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(load_credentials_at(&path).unwrap(), Some(credentials));
    }

    #[test]
    fn repeated_migration_and_restart_preserve_credentials() {
        let dir = TempDir::new("migration");
        let path = credentials_path(&dir);
        fs::write(
            &path,
            r#"{"oauth_token":"legacy-token","oauth_token_secret":"legacy-secret"}"#,
        )
        .unwrap();

        let first = migrate_legacy_credentials_at(&path).unwrap().unwrap();
        assert_eq!(first.access_token, "legacy-token");
        assert_eq!(first.oauth_token_secret(), Some("legacy-secret"));
        let stored_after_first = fs::read_to_string(&path).unwrap();
        assert!(stored_after_first.contains("\"access_token\":\"legacy-token\""));
        assert!(!stored_after_first.contains("\"oauth_token\":"));

        let second = migrate_legacy_credentials_at(&path).unwrap().unwrap();
        assert_eq!(second, first);
        assert_eq!(fs::read_to_string(&path).unwrap(), stored_after_first);

        let restarted = load_credentials_at(&path).unwrap().unwrap();
        assert_eq!(restarted, first);
    }

    #[test]
    fn failed_write_leaves_previous_credentials_readable() {
        let dir = TempDir::new("failed-write");
        let path = credentials_path(&dir);
        let original = Credentials::new("original-token");
        save_credentials_at(&path, &original).unwrap();

        let directory_permissions = fs::metadata(dir.path()).unwrap().permissions();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let result = save_credentials_at(&path, &Credentials::new("replacement-token"));
        fs::set_permissions(dir.path(), directory_permissions).unwrap();

        if result.is_err() {
            assert_eq!(load_credentials_at(&path).unwrap(), Some(original));
            assert!(fs::read_dir(dir.path()).unwrap().all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp.")));
        }
    }

    #[test]
    fn clears_new_and_legacy_credentials_and_temp_files() {
        let dir = TempDir::new("clear");
        let path = credentials_path(&dir);

        save_credentials_at(&path, &Credentials::new("new-token")).unwrap();
        let temp = dir.path().join(".tokens.json.tmp.stale");
        fs::write(&temp, "stale").unwrap();
        clear_credentials_at(&path).unwrap();
        assert!(!path.exists());
        assert!(!temp.exists());

        fs::write(
            &path,
            r#"{"oauth_token":"legacy-token","oauth_token_secret":"legacy-secret"}"#,
        )
        .unwrap();
        clear_credentials_at(&path).unwrap();
        assert!(!path.exists());
        clear_credentials_at(&path).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn clear_reports_removal_failures() {
        let dir = TempDir::new("clear-failure");
        let path = credentials_path(&dir);
        save_credentials_at(&path, &Credentials::new("token")).unwrap();

        let directory_permissions = fs::metadata(dir.path()).unwrap().permissions();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let result = clear_credentials_at(&path);
        fs::set_permissions(dir.path(), directory_permissions).unwrap();

        if let Err(error) = result {
            let message = format!("{error:#}");
            assert!(message.contains(&path.display().to_string()));
            assert!(path.exists());
        }
    }

    #[test]
    fn debug_redacts_tokens_and_secrets() {
        let credentials = Credentials::new("super-secret-token")
            .with_account_identity(1, "reader")
            .with_legacy_secret("super-secret-secret");
        let output = format!("{credentials:?}");
        assert!(!output.contains("super-secret-token"));
        assert!(!output.contains("super-secret-secret"));

        let pair = TokenPair {
            oauth_token: "pair-token".to_string(),
            oauth_token_secret: "pair-secret".to_string(),
        };
        let output = format!("{pair:?}");
        assert!(!output.contains("pair-token"));
        assert!(!output.contains("pair-secret"));
    }
}
