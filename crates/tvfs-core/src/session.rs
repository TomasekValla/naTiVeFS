//! Session token storage. The password itself is never stored, only the session token the server issued.
//!
//! Where the token lives:
//! - the OS credential store (Windows Credential Manager, macOS Keychain, Secret Service on Linux) when it works;
//! - otherwise a `session.json` next to `config.toml`, readable by its owner only (Unix mode 0600), like `gh` or
//!   `ssh` keep their tokens. Headless servers have no Secret Service, so this is how the CLI works there. Builds
//!   without the `keyring` feature (the headless release builds) always use the file.
//!
//! `NATIVEFS_LOGIN_STORE=file` forces the file, `NATIVEFS_LOGIN_STORE=keyring` forbids the fallback.
//!
//! Testing (debug builds only): when `NATIVEFS_CONFIG` points at a throw-away config file, the session lives in a
//! `session.json` next to it instead, so a test run never touches the real login.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSession {
    pub username: String,
    pub token: String,
}

/// Where `save` put the login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Store {
    Keyring,
    /// The private file (no working credential store, or forced).
    File(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Auto,
    FileOnly,
    KeyringOnly,
}

fn mode() -> Mode {
    if test_file().is_some() || !cfg!(feature = "keyring") {
        return Mode::FileOnly;
    }
    match std::env::var("NATIVEFS_LOGIN_STORE").ok().as_deref().map(str::trim) {
        Some("file") => Mode::FileOnly,
        Some("keyring") => Mode::KeyringOnly,
        _ => Mode::Auto,
    }
}

/// The test-mode session file (debug builds, only when `NATIVEFS_CONFIG` is set).
fn test_file() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let cfg = PathBuf::from(std::env::var_os("NATIVEFS_CONFIG")?);
    // a relative value must not drop the token into the current directory (often a git checkout)
    let cfg = std::path::absolute(&cfg).unwrap_or(cfg);
    Some(cfg.parent().map(PathBuf::from).unwrap_or_default().join(file_name(&crate::instance::active_key())))
}

/// `session.json` for the original TVFS, `session-<instance>.json` for a self-hosted one.
fn file_name(key: &str) -> String {
    if key.is_empty() { "session.json".to_owned() } else { format!("session-{key}.json") }
}

/// The private session file: the test file in test mode, else `session.json` next to `config.toml`.
pub fn file_path() -> Result<PathBuf> {
    if let Some(p) = test_file() {
        return Ok(p);
    }
    Ok(Config::data_dir()?.join(file_name(&crate::instance::active_key())))
}

/// True when a login for the instance `url` ("" = the original TVFS) is saved, in the file or the credential store.
pub fn has_login(url: &str) -> bool {
    let key = crate::instance::key(url);
    let in_file = test_file()
        .map(|p| p.with_file_name(file_name(&key)))
        .or_else(|| Config::data_dir().ok().map(|d| d.join(file_name(&key))))
        .is_some_and(|p| read_file(&p).is_some());
    in_file || (mode() != Mode::FileOnly && os_store::get_for(&key).ok().flatten().is_some())
}

/// Removes the saved login of another instance (when the user forgets it).
pub fn clear_for(url: &str) {
    let key = crate::instance::key(url);
    if let Ok(d) = Config::data_dir() {
        let _ = std::fs::remove_file(d.join(file_name(&key)));
    }
    if mode() != Mode::FileOnly {
        let _ = os_store::delete_for(&key);
    }
}

/// Write the token file readable by the owner only where the OS has such a mode (Unix: 0600). On Windows the
/// file keeps the folder's inherited ACL, which in a user profile is already limited to the user.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // an older file keeps its old mode otherwise
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(text.as_bytes())
}

fn read_file(path: &std::path::Path) -> Option<StoredSession> {
    std::fs::read_to_string(path).ok().and_then(|j| serde_json::from_str(&j).ok())
}

#[cfg(feature = "keyring")]
mod os_store {
    use crate::error::{Error, Result};
    use keyring::Entry;

    const SERVICE: &str = "naTiVeFS";

    /// `session` for the original TVFS (as before), `session@<instance>` for a self-hosted one
    fn entry_for(key: &str) -> Result<Entry> {
        let account = if key.is_empty() { "session".to_owned() } else { format!("session@{key}") };
        Entry::new(SERVICE, &account).map_err(|e| Error::Keyring(e.to_string()))
    }

    fn entry() -> Result<Entry> {
        entry_for(&crate::instance::active_key())
    }

    pub fn set(json: &str) -> Result<()> {
        entry()?.set_password(json).map_err(|e| Error::Keyring(e.to_string()))
    }

    pub fn get() -> Result<Option<String>> {
        get_from(entry()?)
    }

    pub fn get_for(key: &str) -> Result<Option<String>> {
        get_from(entry_for(key)?)
    }

    pub fn delete_for(key: &str) -> Result<()> {
        match entry_for(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Keyring(e.to_string())),
        }
    }

    fn get_from(e: Entry) -> Result<Option<String>> {
        match e.get_password() {
            Ok(json) => Ok(Some(json)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Keyring(e.to_string())),
        }
    }

    pub fn delete() -> Result<()> {
        match entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Keyring(e.to_string())),
        }
    }
}

#[cfg(not(feature = "keyring"))]
mod os_store {
    use crate::error::{Error, Result};

    fn none() -> Error {
        Error::Keyring("this build has no credential store support".into())
    }
    pub fn set(_json: &str) -> Result<()> {
        Err(none())
    }
    pub fn get() -> Result<Option<String>> {
        Ok(None)
    }
    pub fn get_for(_key: &str) -> Result<Option<String>> {
        Ok(None)
    }
    pub fn delete() -> Result<()> {
        Ok(())
    }
    pub fn delete_for(_key: &str) -> Result<()> {
        Ok(())
    }
}

/// Saves the login: the credential store first, the private file when the store does not work (see the module docs).
/// A login saved to the credential store removes an older file, so no stale token stays on disk.
pub fn save(session: &StoredSession) -> Result<Store> {
    let json = serde_json::to_string(session).map_err(|e| Error::Keyring(e.to_string()))?;
    let file = file_path()?;
    let store_err = match mode() {
        Mode::FileOnly => None,
        m => match os_store::set(&json) {
            Ok(()) => {
                if test_file().is_none() {
                    let _ = std::fs::remove_file(&file);
                }
                return Ok(Store::Keyring);
            }
            Err(e) if m == Mode::KeyringOnly => return Err(e),
            Err(e) => Some(e),
        },
    };
    write_private(&file, &json).map_err(|io| match store_err {
        Some(e) => Error::Keyring(format!("{e}; the fallback file could not be written either: {io}")),
        None => Error::Io(io),
    })?;
    Ok(Store::File(file))
}

/// The saved login, if any. The private file wins when it exists: it is only written when the credential store did not
/// work, and a later save to the store removes it.
pub fn load() -> Result<Option<StoredSession>> {
    let m = mode();
    if m != Mode::KeyringOnly {
        if let Some(s) = file_path().ok().and_then(|p| read_file(&p)) {
            return Ok(Some(s));
        }
        if m == Mode::FileOnly {
            return Ok(None);
        }
    }
    Ok(os_store::get()?.and_then(|json| serde_json::from_str(&json).ok()))
}

/// Removes the login from both places. A credential store that does not work is not an error when there is nothing
/// in it to remove (headless machines).
pub fn clear() -> Result<()> {
    if let Ok(p) = file_path() {
        let _ = std::fs::remove_file(p);
    }
    if mode() == Mode::FileOnly {
        return Ok(());
    }
    match os_store::delete() {
        Ok(()) => Ok(()),
        Err(_) if mode() == Mode::Auto => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn private_file_is_written_and_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("session.json");
        super::write_private(&p, "first, longer text").unwrap();
        super::write_private(&p, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "second");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn file_round_trip_and_bad_json() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("session.json");
        let s = super::StoredSession { username: "u".into(), token: "t".into() };
        super::write_private(&p, &serde_json::to_string(&s).unwrap()).unwrap();
        let back = super::read_file(&p).unwrap();
        assert_eq!((back.username.as_str(), back.token.as_str()), ("u", "t"));
        std::fs::write(&p, "not json").unwrap();
        assert!(super::read_file(&p).is_none());
        assert!(super::read_file(&d.path().join("missing.json")).is_none());
    }
}
