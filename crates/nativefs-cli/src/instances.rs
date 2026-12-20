//! `naTiVeFS-cli instance ...` and `--instance`: which TVFS server the CLI (and the app, they share the choice) uses.

use std::time::Duration;

use serde_json::json;
use tvfs_core::instance::{self, Instances};
use tvfs_core::{session, Client};

use crate::agent::{EXIT_FAILED, EXIT_OK, EXIT_USAGE};
use crate::args::InstanceCmd;

/// "Pepa Filestream System (https://files.example.com)", or the original TVFS's name.
pub fn label(url: &str, list: &Instances) -> String {
    if url.is_empty() {
        return instance::ORIGINAL_NAME.to_owned();
    }
    match list.list.iter().find(|x| x.url == url).and_then(|x| x.name.clone()) {
        Some(n) => format!("{n} ({url})"),
        None => url.to_owned(),
    }
}

/// The server this run uses, for messages.
pub fn current_label() -> String {
    label(instance::active().unwrap_or(""), &Instances::load())
}

/// A saved server by address, host or name, or a new address (normalised).
fn resolve(query: &str, list: &Instances) -> Result<String, String> {
    if let Some(u) = list.find(query) {
        return Ok(u);
    }
    instance::normalize(query).map(|u| if instance::is_original(&u) { String::new() } else { u }).map_err(|e| e.to_string())
}

/// `--instance <server>`: this run only; the saved choice stays.
pub fn use_for_this_run(query: &str) -> Result<(), String> {
    let url = resolve(query, &Instances::load())?;
    instance::use_for_this_process(&url).map_err(|e| e.to_string())
}

/// `login --instance <server>`: use it in this run; [`keep_active`] saves it once the login worked.
pub fn switch_to(query: &str) -> Result<(), String> {
    let url = resolve(query, &Instances::load())?;
    instance::use_for_this_process(&url).map_err(|e| e.to_string())
}

/// After a successful login: the server of this run is saved and used from now on (by the app too).
pub fn keep_active() -> Result<(), String> {
    let url = instance::active().unwrap_or("").to_owned();
    let mut list = Instances::load();
    if !url.is_empty() {
        list.add(&url, None).map_err(|e| e.to_string())?;
    }
    list.set_active(&url).map_err(|e| e.to_string())?;
    list.save().map_err(|e| e.to_string())
}

/// After a login: remember the server's own name (a self-hosted TVFS names itself), if it says one.
pub async fn remember_name(client: &Client) {
    let Some(url) = instance::active() else { return };
    let Ok(Ok(info)) = tokio::time::timeout(Duration::from_secs(5), client.instance_info()).await else { return };
    let name = info.name.trim();
    if name.is_empty() || name.len() > 80 {
        return;
    }
    let mut list = Instances::load();
    if list.add(url, Some(name.to_owned())).is_ok() {
        let _ = list.save();
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())
}

pub fn run(cmd: InstanceCmd) -> i32 {
    match cmd {
        InstanceCmd::List { json } => list(json),
        InstanceCmd::Use(q) => {
            let mut l = Instances::load();
            let Some(url) = l.find(&q) else {
                eprintln!("naTiVeFS-cli: \"{q}\" is not a saved server. Add it first: naTiVeFS-cli login --instance <address> (or instance add <address>)");
                return EXIT_USAGE;
            };
            if let Err(e) = l.set_active(&url).and_then(|()| l.save()) {
                eprintln!("naTiVeFS-cli: {e}");
                return EXIT_FAILED;
            }
            let who = label(&url, &l);
            if session::has_login(&url) {
                println!("Now using {who} (your saved login there is used; the naTiVeFS app switches at its next start).");
            } else {
                println!("Now using {who}. Not logged in there yet: naTiVeFS-cli login");
            }
            EXIT_OK
        }
        InstanceCmd::Add(addr) => {
            let url = match instance::normalize(&addr) {
                Ok(u) if instance::is_original(&u) => {
                    println!("That is the original TVFS; it is always available (instance use default).");
                    return EXIT_OK;
                }
                Ok(u) => u,
                Err(e) => {
                    eprintln!("naTiVeFS-cli: {e}");
                    return EXIT_USAGE;
                }
            };
            // check that a TVFS answers there before saving it
            let info = runtime().and_then(|rt| {
                rt.block_on(async {
                    let c = Client::with_base(&url).map_err(|e| e.to_string())?;
                    match tokio::time::timeout(Duration::from_secs(10), c.hosts()).await {
                        Ok(Ok(_)) => Ok(tokio::time::timeout(Duration::from_secs(5), c.instance_info()).await.ok().and_then(|r| r.ok())),
                        Ok(Err(e)) => Err(format!("no TVFS answers at {url}: {e}")),
                        Err(_) => Err(format!("{url} did not answer in 10 s")),
                    }
                })
            });
            let name = match info {
                Ok(i) => i.map(|i| i.name.trim().to_owned()).filter(|n| !n.is_empty() && n.len() <= 80),
                Err(e) => {
                    eprintln!("naTiVeFS-cli: {e}");
                    return EXIT_FAILED;
                }
            };
            let mut l = Instances::load();
            if let Err(e) = l.add(&url, name).and_then(|_| l.save()) {
                eprintln!("naTiVeFS-cli: {e}");
                return EXIT_FAILED;
            }
            println!("Saved {}. Use it with: naTiVeFS-cli instance use {url}", label(&url, &l));
            EXIT_OK
        }
        InstanceCmd::Remove(q) => {
            let mut l = Instances::load();
            match l.find(&q) {
                Some(u) if u.is_empty() => {
                    eprintln!("naTiVeFS-cli: the original TVFS cannot be removed (log out with: naTiVeFS-cli logout)");
                    EXIT_USAGE
                }
                Some(u) => {
                    let who = label(&u, &l);
                    session::clear_for(&u);
                    l.remove(&u);
                    if let Err(e) = l.save() {
                        eprintln!("naTiVeFS-cli: {e}");
                        return EXIT_FAILED;
                    }
                    println!("Removed {who} and its saved login.");
                    EXIT_OK
                }
                None => {
                    eprintln!("naTiVeFS-cli: \"{q}\" is not a saved server");
                    EXIT_USAGE
                }
            }
        }
    }
}

fn list(as_json: bool) -> i32 {
    let l = Instances::load();
    let active = instance::active().unwrap_or("").to_owned();
    let rows: Vec<(String, String, bool, bool)> = std::iter::once(String::new())
        .chain(l.list.iter().map(|x| x.url.clone()))
        .map(|u| (label(&u, &l), u.clone(), u == active, session::has_login(&u)))
        .collect();
    if as_json {
        let items: Vec<_> = rows
            .iter()
            .map(|(name, url, act, logged)| {
                json!({ "name": name, "url": if url.is_empty() { tvfs_core::DEFAULT_BASE_URL } else { url }, "active": act, "logged_in": logged })
            })
            .collect();
        println!("{}", json!({ "status": "ok", "instances": items }));
    } else {
        for (name, _, act, logged) in &rows {
            println!("{} {name}{}", if *act { "*" } else { " " }, if *logged { "   (logged in)" } else { "" });
        }
        println!("\n* = in use. Switch: naTiVeFS-cli instance use <server>   Add: naTiVeFS-cli login --instance <address>");
    }
    EXIT_OK
}
