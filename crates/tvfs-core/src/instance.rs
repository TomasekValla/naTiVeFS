//! Which TVFS server the app and the CLI use. The original TVFS is the default; a self-hosted TVFS is added by its
//! address. One instance is active at a time; the logins of the others stay saved, so switching back needs no new
//! login. The active instance is fixed for the life of a process (a switch restarts the app), so a session is never
//! split between two servers.
//!
//! Stored in `instances.json` next to `config.toml`:
//! `{"active": "https://files.example.com", "list": [{"url": "https://files.example.com", "name": "Pepa"}]}`.
//! `active` is empty (or missing) for the original TVFS.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{Error, Result};

/// A self-hosted TVFS the user added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    /// Its page/API address, normalised by [`normalize`] (`https://host[:port]`, no path).
    pub url: String,
    /// Its name, as the server reported it (`GET /api/instance`), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What `GET /api/instance` says about a server.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerInfo {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub original: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Instances {
    #[serde(default)]
    pub active: String,
    #[serde(default)]
    pub list: Vec<Instance>,
}

/// The name the original TVFS goes by in lists.
pub const ORIGINAL_NAME: &str = "TVFS (tvfs.tomasekvalla.cz)";

fn file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    crate::config::Config::data_dir().ok().map(|d| d.join("instances.json"))
}

impl Instances {
    pub fn load() -> Self {
        file()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Instances>(&t).ok())
            .map(|mut i| {
                // a hand-edited file must not smuggle in an address the app would not accept
                i.list.retain(|x| normalize(&x.url).is_ok_and(|n| n == x.url));
                if !i.active.is_empty() && !i.list.iter().any(|x| x.url == i.active) {
                    i.active.clear();
                }
                i
            })
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let Some(p) = file() else { return Ok(()) };
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        std::fs::write(p, text)?;
        Ok(())
    }

    /// Adds (or renames) an instance; returns its normalised address.
    pub fn add(&mut self, raw: &str, name: Option<String>) -> Result<String> {
        let url = normalize(raw)?;
        if is_original(&url) {
            return Ok(url);
        }
        match self.list.iter_mut().find(|x| x.url == url) {
            Some(x) => {
                if name.is_some() {
                    x.name = name;
                }
            }
            None => self.list.push(Instance { url: url.clone(), name }),
        }
        Ok(url)
    }

    /// Makes `url` the active instance (empty or the original's address = the original TVFS).
    pub fn set_active(&mut self, url: &str) -> Result<()> {
        if url.is_empty() || is_original(url) {
            self.active.clear();
            return Ok(());
        }
        let url = normalize(url)?;
        if !self.list.iter().any(|x| x.url == url) {
            self.list.push(Instance { url: url.clone(), name: None });
        }
        self.active = url;
        Ok(())
    }

    /// Forgets an instance (its login is removed by the caller). Removing the active one makes the original active.
    pub fn remove(&mut self, url: &str) {
        let url = normalize(url).unwrap_or_else(|_| url.to_owned());
        self.list.retain(|x| x.url != url);
        if self.active == url {
            self.active.clear();
        }
    }

    /// Finds a saved instance by address, host or name (case-insensitive); "default"/"tvfs" = the original.
    pub fn find(&self, query: &str) -> Option<String> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() || q == "default" || q == "tvfs" || q == "original" || is_original(&q) {
            return Some(String::new());
        }
        if let Ok(n) = normalize(&q) {
            if let Some(x) = self.list.iter().find(|x| x.url == n) {
                return Some(x.url.clone());
            }
        }
        // "host" or "host:port" without the scheme (http://127.0.0.1:8080 is found as 127.0.0.1:8080)
        let host_port = |u: &Url| {
            let h = u.host_str().unwrap_or("").to_owned();
            (h.clone(), u.port().map(|p| format!("{h}:{p}")))
        };
        self.list
            .iter()
            .find(|x| {
                Url::parse(&x.url).ok().map(|u| host_port(&u)).is_some_and(|(h, hp)| h == q || hp.as_deref() == Some(q.as_str()))
                    || x.name.as_deref().is_some_and(|n| n.to_ascii_lowercase() == q)
            })
            .map(|x| x.url.clone())
    }
}

/// True for an address of the original TVFS (any of its hosts).
pub fn is_original(url: &str) -> bool {
    let host = Url::parse(url.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_else(|| url.trim().to_ascii_lowercase());
    crate::hosts::KNOWN_HOSTS.contains(&host.as_str())
}

/// Checks and normalises a server address the user typed: `files.example.com` → `https://files.example.com`.
/// https anywhere; plain http only for an address on this computer or the local network (a test at home), because
/// the password and the session would otherwise travel unencrypted over the internet.
pub fn normalize(raw: &str) -> Result<String> {
    let raw = raw.trim();
    // no scheme: https, except for an address on this computer or the local network (a test at home runs plain http)
    let with_scheme = if raw.contains("://") {
        raw.to_owned()
    } else {
        let guess = format!("https://{raw}");
        match Url::parse(&guess) {
            Ok(u) if crate::hosts::is_local_network(&u) => format!("http://{raw}"),
            _ => guess,
        }
    };
    let bad = |why: &str| Error::Config(format!("{raw}: {why}"));
    let u = Url::parse(&with_scheme).map_err(|_| bad("not a server address"))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad("an address with a user name or password is not allowed"));
    }
    if u.query().is_some() || u.fragment().is_some() || !matches!(u.path(), "" | "/" | "/upload" | "/upload.html") {
        return Err(bad("give only the server address, e.g. https://files.example.com"));
    }
    let host = u.host_str().ok_or_else(|| bad("no host name"))?.to_ascii_lowercase();
    match u.scheme() {
        "https" => {}
        "http" if crate::hosts::is_local_network(&u) => {}
        "http" => return Err(bad("use https (plain http is only accepted for addresses on your own network)")),
        _ => return Err(bad("use https")),
    }
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host };
    Ok(match u.port() {
        Some(p) => format!("{}://{host}:{p}", u.scheme()),
        None => format!("{}://{host}", u.scheme()),
    })
}

/// A short, file-name-safe key for per-instance files and credential entries ("" for the original TVFS).
pub fn key(url: &str) -> String {
    if url.is_empty() || is_original(url) {
        return String::new();
    }
    let u = Url::parse(url).ok();
    let host = u.as_ref().and_then(|u| u.host_str()).unwrap_or("instance");
    let port = u.as_ref().and_then(|u| u.port()).map(|p| format!("_{p}")).unwrap_or_default();
    format!("{host}{port}").chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect()
}

static OVERRIDE: OnceLock<String> = OnceLock::new();
static ACTIVE: OnceLock<String> = OnceLock::new();

/// Uses `url` for this process only (the CLI's `--instance`); must be called before anything talks to a server.
pub fn use_for_this_process(url: &str) -> Result<()> {
    let n = if is_original(url) || url.trim().is_empty() { String::new() } else { normalize(url)? };
    OVERRIDE.set(n).map_err(|_| Error::Config("the server address was already chosen".into()))
}

/// The active self-hosted instance's address, or None for the original TVFS. Read once per process.
pub fn active() -> Option<&'static str> {
    let a = ACTIVE.get_or_init(|| OVERRIDE.get().cloned().unwrap_or_else(|| Instances::load().active));
    (!a.is_empty()).then_some(a.as_str())
}

/// The key of the active instance ("" for the original TVFS).
pub fn active_key() -> String {
    active().map(key).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_normalised_and_checked() {
        assert_eq!(normalize("files.example.com").unwrap(), "https://files.example.com");
        assert_eq!(normalize("https://Files.Example.com/").unwrap(), "https://files.example.com");
        assert_eq!(normalize("https://files.example.com:8443/upload").unwrap(), "https://files.example.com:8443");
        assert_eq!(normalize("http://192.168.1.20:8080").unwrap(), "http://192.168.1.20:8080");
        assert_eq!(normalize("http://localhost:8080").unwrap(), "http://localhost:8080");
        assert_eq!(normalize("192.168.1.20:8080").unwrap(), "http://192.168.1.20:8080", "local without a scheme = http");
        assert!(normalize("http://files.example.com").is_err(), "plain http over the internet");
        assert!(normalize("ftp://files.example.com").is_err());
        assert!(normalize("https://u:p@files.example.com").is_err());
        assert!(normalize("https://files.example.com/some/page").is_err());
        assert!(normalize("https://files.example.com/?x=1").is_err());
    }

    #[test]
    fn list_add_switch_remove_find() {
        let mut i = Instances::default();
        let u = i.add("files.example.com", Some("Pepa".into())).unwrap();
        i.add("https://files.example.com/", None).unwrap();
        assert_eq!(i.list.len(), 1);
        assert_eq!(i.list[0].name.as_deref(), Some("Pepa"));
        i.set_active(&u).unwrap();
        assert_eq!(i.active, u);
        assert_eq!(i.find("pepa").as_deref(), Some(u.as_str()));
        assert_eq!(i.find("files.example.com").as_deref(), Some(u.as_str()));
        assert_eq!(i.find("default").as_deref(), Some(""));
        assert_eq!(i.find("https://tvfs.tomasekvalla.cz").as_deref(), Some(""));
        assert!(i.find("other.example.com").is_none());
        let local = i.add("http://127.0.0.1:8080", None).unwrap();
        assert_eq!(i.find("127.0.0.1:8080").as_deref(), Some(local.as_str()));
        i.remove(&local);
        i.set_active("https://tvfs.tomasekvalla.cz").unwrap();
        assert!(i.active.is_empty(), "the original is the empty active value");
        i.set_active(&u).unwrap();
        i.remove(&u);
        assert!(i.list.is_empty() && i.active.is_empty());
        assert_eq!(i.add("https://files.tomasekvalla.cz", None).unwrap(), "https://files.tomasekvalla.cz");
        assert!(i.list.is_empty(), "the original is never in the list");
    }

    #[test]
    fn keys_are_file_safe() {
        assert_eq!(key(""), "");
        assert_eq!(key("https://tvfs.tomasekvalla.cz"), "");
        assert_eq!(key("https://files.example.com"), "files.example.com");
        assert_eq!(key("http://192.168.1.20:8080"), "192.168.1.20_8080");
        assert_eq!(key("http://[::1]:8080"), "___1__8080");
    }
}
