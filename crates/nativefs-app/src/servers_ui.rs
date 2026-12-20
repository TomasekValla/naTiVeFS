//! Settings > Server: the original TVFS and the self-hosted ones the user added. One is used at a time (shared with
//! naTiVeFS-cli); switching restarts the app, because the server address is fixed for the life of the process.

use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, VecModel, Weak};
use tvfs_core::instance::{self, Instances};
use tvfs_core::{session, Client};

use crate::{on_ui, MainWindow, ServerRow, Shared};

fn label(url: &str, list: &Instances) -> String {
    if url.is_empty() {
        return instance::ORIGINAL_NAME.to_owned();
    }
    match list.list.iter().find(|x| x.url == url).and_then(|x| x.name.clone()) {
        Some(n) => format!("{n} ({url})"),
        None => url.to_owned(),
    }
}

/// Re-reads the saved servers and their logins (the credential store can be slow: off the UI thread).
pub fn refresh(shared: &Arc<Shared>, weak: &Weak<MainWindow>) {
    let weak = weak.clone();
    shared.rt.spawn_blocking(move || {
        let list = Instances::load();
        let active = instance::active().unwrap_or("").to_owned();
        let rows: Vec<(String, String, bool, bool, bool)> = std::iter::once(String::new())
            .chain(list.list.iter().map(|x| x.url.clone()))
            .map(|u| (label(&u, &list), u.clone(), u == active, session::has_login(&u), u.is_empty()))
            .collect();
        let current = label(&active, &list);
        on_ui(&weak, move |ui| {
            let model: Vec<ServerRow> = rows
                .into_iter()
                .map(|(label, url, active, logged, original)| ServerRow {
                    label: label.into(),
                    url: url.into(),
                    active,
                    logged,
                    original,
                })
                .collect();
            ui.set_servers(ModelRc::new(VecModel::from(model)));
            ui.set_server_custom(!active.is_empty());
            ui.set_server_name(current.into());
        });
    });
}

pub fn install(ui: &MainWindow, shared: &Arc<Shared>) {
    refresh(shared, &ui.as_weak());

    let (s, w) = (shared.clone(), ui.as_weak());
    ui.on_server_add(move |raw| {
        let raw = raw.trim().to_owned();
        let url = match instance::normalize(&raw) {
            Ok(u) if instance::is_original(&u) => {
                on_ui(&w, |ui| ui.set_server_status("That is the original TVFS; it is always in the list.".into()));
                return;
            }
            Ok(u) => u,
            Err(e) => {
                let msg = e.to_string().trim_start_matches("config error: ").to_owned();
                on_ui(&w, move |ui| ui.set_server_status(msg.into()));
                return;
            }
        };
        on_ui(&w, |ui| {
            ui.set_server_busy(true);
            ui.set_server_status("".into());
        });
        let (s2, w2) = (s.clone(), w.clone());
        s.rt.spawn(async move {
            // only a server that answers like TVFS is saved
            let checked: Result<Option<String>, String> = async {
                let c = Client::with_base(&url).map_err(|e| e.to_string())?;
                match tokio::time::timeout(Duration::from_secs(10), c.hosts()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => return Err(format!("No TVFS answers at {url} ({e}).")),
                    Err(_) => return Err(format!("{url} did not answer in 10 s.")),
                }
                let info = tokio::time::timeout(Duration::from_secs(5), c.instance_info()).await.ok().and_then(|r| r.ok());
                Ok(info.map(|i| i.name.trim().to_owned()).filter(|n| !n.is_empty() && n.len() <= 80))
            }
            .await;
            let status = match checked {
                Ok(name) => {
                    let mut list = Instances::load();
                    match list.add(&url, name).and_then(|_| list.save()) {
                        Ok(()) => format!("Saved {}. Press Use to switch to it.", label(&url, &list)),
                        Err(e) => e.to_string(),
                    }
                }
                Err(e) => e,
            };
            let ok = status.starts_with("Saved");
            on_ui(&w2, move |ui| {
                ui.set_server_busy(false);
                ui.set_server_status(status.into());
                if ok {
                    ui.set_server_add_url("".into());
                }
            });
            refresh(&s2, &w2);
        });
    });

    let (s, w) = (shared.clone(), ui.as_weak());
    ui.on_server_use(move |url| {
        let mut list = Instances::load();
        if let Err(e) = list.set_active(url.as_str()).and_then(|()| list.save()) {
            let msg = e.to_string();
            on_ui(&w, move |ui| ui.set_server_status(msg.into()));
            return;
        }
        if crate::upload_ui::busy() {
            on_ui(&w, |ui| ui.set_server_status("Saved. naTiVeFS switches when the upload has finished and the app restarts.".into()));
            refresh(&s, &w);
            return;
        }
        match restart() {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(e) => {
                let msg = format!("Saved; restart naTiVeFS to switch ({e}).");
                on_ui(&w, move |ui| ui.set_server_status(msg.into()));
                refresh(&s, &w);
            }
        }
    });

    let (s, w) = (shared.clone(), ui.as_weak());
    ui.on_server_forget(move |url| {
        let url = url.to_string();
        if url.is_empty() || instance::active() == Some(url.as_str()) {
            return;
        }
        let mut list = Instances::load();
        let who = label(&url, &list);
        session::clear_for(&url);
        list.remove(&url);
        let status = match list.save() {
            Ok(()) => format!("Removed {who} and its saved login."),
            Err(e) => e.to_string(),
        };
        on_ui(&w, move |ui| ui.set_server_status(status.into()));
        refresh(&s, &w);
    });
}

/// Starts this app again a moment after this process has quit (it must release the single-instance socket first).
fn restart() -> Result<(), String> {
    use std::process::Command;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // `ping -n 2` waits about a second without needing a console for `timeout`. raw_arg: cmd does not understand
        // the \" escaping of normal arguments (the quoted path broke and Windows started another installed copy).
        let line = format!("/C ping -n 2 127.0.0.1 >nul & start \"\" \"{}\"", exe.display());
        Command::new("cmd").raw_arg(&line).creation_flags(CREATE_NO_WINDOW).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        Command::new("sh").args(["-c", "sleep 1; exec \"$0\""]).arg(exe).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}
