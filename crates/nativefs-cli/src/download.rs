//! `--download <link>`: saves the file(s) behind a TVFS link with the saved login. It reads TVFS only (the link must
//! be on a TVFS host, the same check the app uses for every link) and only creates new files: nothing on the server
//! changes and no local file is overwritten, so it needs no confirmation code.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tvfs_core::content::{self, Resolved};
use tvfs_core::fmt::fmt_bytes;
use tvfs_core::hosts::TrustedUrl;
use tvfs_core::Client;

use crate::agent::{fail, EXIT_FAILED, EXIT_NOT_LOGGED_IN, EXIT_OK, EXIT_USAGE, NOT_LOGGED_IN};
use crate::args::AgentArgs;
use crate::common::*;

/// One file to fetch: its URL and where it goes below the output folder (folders of a share kept).
#[derive(Debug, Clone, PartialEq)]
struct Item {
    url: String,
    rel: Vec<String>,
}

#[derive(Debug)]
struct Saved {
    name: String,
    result: Result<(PathBuf, u64), String>,
}

pub async fn run(a: &AgentArgs, link: &str) -> i32 {
    let Some(url) = TrustedUrl::link(link) else {
        let msg = match tvfs_core::instance::active() {
            Some(server) => format!("This is not a TVFS link (links on the server in use, {server}, or https on tvfs.tomasekvalla.cz). Only TVFS links can be downloaded."),
            None => "This is not a TVFS link (https on tvfs.tomasekvalla.cz or tvfs-usercontent.tomasekvalla.cz, old links on files.tomasekvalla.cz too). Only TVFS links can be downloaded.".to_owned(),
        };
        return fail(a.json, EXIT_USAGE, "not_tvfs_link", &msg);
    };
    // a public link works without a login; a Users Only share needs it
    let (client, logged_in) = match client_with_saved_session() {
        Ok(Some((c, _user))) => (c, true),
        Ok(None) => match Client::new() {
            Ok(c) => (c, false),
            Err(e) => return fail(a.json, EXIT_FAILED, "error", &e.to_string()),
        },
        Err(e) => return fail(a.json, EXIT_FAILED, "error", &format!("Could not read the saved login: {e}")),
    };
    let needs_login = |json: bool| {
        if logged_in {
            fail(json, EXIT_NOT_LOGGED_IN, "not_logged_in", "TVFS refused the saved login for this link (it may have expired). Open naTiVeFS or run naTiVeFS-cli once to log in again.")
        } else {
            fail(json, EXIT_NOT_LOGGED_IN, "not_logged_in", &format!("This link needs a TVFS login (a TVFS Users Only share). {NOT_LOGGED_IN}"))
        }
    };
    let items = match content::resolve(&client, url.as_url()).await {
        Ok(Resolved::Content(c)) => vec![Item { url: c.url, rel: vec![c.name] }],
        Ok(Resolved::Batch(b)) => b.files.into_iter().map(|f| Item { url: f.url, rel: vec![f.name] }).collect(),
        Ok(Resolved::Share { meta, .. }) => meta
            .files
            .iter()
            .map(|f| Item { url: meta.content(client.base(), f).url, rel: f.relative_path.split(['/', '\\']).map(str::to_owned).collect() })
            .collect(),
        Ok(Resolved::Browser(_)) => {
            return fail(
                a.json,
                EXIT_USAGE,
                "not_a_file",
                "This TVFS link is not a file, a reader / player page, a batch page or a TVFS Users Only share, so there is nothing to download.",
            )
        }
        Err(e) if e.is_auth() => return needs_login(a.json),
        Err(e) => return fail(a.json, EXIT_FAILED, "error", &format!("Could not open the link: {e}")),
    };
    if items.is_empty() {
        return fail(a.json, EXIT_FAILED, "error", "The link holds no files (expired or removed?).");
    }
    let dir = a.out.clone().unwrap_or_else(|| PathBuf::from("."));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(a.json, EXIT_FAILED, "error", &format!("Could not create the folder {}: {e}", dir.display()));
    }

    let mut saved = Vec::new();
    let mut last_note = Instant::now();
    for item in &items {
        let name = item.rel.iter().map(|s| clean_component(s)).collect::<Vec<_>>().join("/");
        let dest = match unique_dest(&dir, &item.rel) {
            Ok(d) => d,
            Err(e) => {
                saved.push(Saved { name, result: Err(e) });
                continue;
            }
        };
        let r = client
            .download_to(&item.url, &dest, CancellationToken::new(), |done, total| {
                // a line on stderr every 10 s keeps a long download from looking stuck
                if last_note.elapsed().as_secs() >= 10 {
                    last_note = Instant::now();
                    eprintln!("downloading {name}: {}{}", fmt_bytes(done), total.map(|t| format!(" / {}", fmt_bytes(t))).unwrap_or_default());
                }
            })
            .await;
        match r {
            Ok(n) => saved.push(Saved { name, result: Ok((dest, n)) }),
            // the login can lapse between the page and a file: say so once, for the whole command
            Err(e) if e.is_auth() && saved.iter().all(|s| s.result.is_err()) => return needs_login(a.json),
            Err(e) => saved.push(Saved { name, result: Err(e.to_string()) }),
        }
    }
    let ok: Vec<_> = saved.iter().filter_map(|s| s.result.as_ref().ok()).collect();
    let bytes: u64 = ok.iter().map(|(_, n)| n).sum();
    let status = if ok.len() == saved.len() { "downloaded" } else if ok.is_empty() { "failed" } else { "partial" };
    let shown_dir = display_path(&dir);
    if a.json {
        let files: Vec<_> = saved
            .iter()
            .map(|s| match &s.result {
                Ok((p, n)) => json!({ "name": s.name, "ok": true, "path": display_path(p), "size": n }),
                Err(e) => json!({ "name": s.name, "ok": false, "error": e }),
            })
            .collect();
        println!("{}", json!({ "status": status, "downloaded": !ok.is_empty(), "folder": shown_dir, "files": files, "total_bytes": bytes }));
    } else {
        print!("{}", render_text(&saved, &shown_dir, bytes));
    }
    if ok.len() == saved.len() {
        EXIT_OK
    } else {
        EXIT_FAILED
    }
}

fn render_text(saved: &[Saved], dir: &str, bytes: u64) -> String {
    let ok = saved.iter().filter(|s| s.result.is_ok()).count();
    let mut out = format!("Downloaded {ok} of {} file(s) ({}) into {dir}:\n", saved.len(), fmt_bytes(bytes));
    for s in saved {
        match &s.result {
            Ok((p, n)) => out.push_str(&format!("  {} ({})\n", display_path(p), fmt_bytes(*n))),
            Err(e) => out.push_str(&format!("  {} FAILED: {e}\n", s.name)),
        }
    }
    out
}

/// One part of a file name from the server, made safe as a single local name: no folder separators, no `..`, no
/// characters or names Windows refuses (the server is trusted to be TVFS, but its names come from other users).
fn clean_component(s: &str) -> String {
    let mut c: String = s.chars().map(|ch| if ch.is_control() || "<>:\"/\\|?*".contains(ch) { '_' } else { ch }).collect();
    c = c.trim().trim_end_matches(['.', ' ']).to_owned();
    if c.is_empty() || c == "." || c == ".." {
        c = "_".into();
    }
    let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        c.insert(0, '_');
    }
    // long names: keep the end (the extension) and the start
    if c.chars().count() > 180 {
        let chars: Vec<char> = c.chars().collect();
        c = chars[..120].iter().chain(chars[chars.len() - 50..].iter()).collect();
    }
    c
}

/// Where a file goes: `dir/folder/name`, with ` (1)`, ` (2)`, ... before the extension when the name is taken.
fn unique_dest(dir: &Path, rel: &[String]) -> Result<PathBuf, String> {
    let parts: Vec<String> = rel.iter().filter(|s| !s.trim().is_empty()).map(|s| clean_component(s)).collect();
    let Some((name, folders)) = parts.split_last() else { return Err("the file has no name".into()) };
    let mut parent = dir.to_path_buf();
    for f in folders {
        parent.push(f);
    }
    std::fs::create_dir_all(&parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    let (stem, ext) = match name.rfind('.') {
        Some(d) if d > 0 => (&name[..d], &name[d..]),
        _ => (name.as_str(), ""),
    };
    for n in 0..1000 {
        let candidate = if n == 0 { parent.join(name) } else { parent.join(format!("{stem} ({n}){ext}")) };
        // a `.part` beside it is another download still running
        let part = candidate.with_file_name(format!("{}.part", candidate.file_name().and_then(|f| f.to_str()).unwrap_or("")));
        if !candidate.exists() && !part.exists() {
            return Ok(candidate);
        }
    }
    Err(format!("too many files named {name} in {}", parent.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_the_server_stay_inside_the_folder() {
        assert_eq!(clean_component(".."), "_");
        assert_eq!(clean_component("a/b\\c"), "a_b_c");
        assert_eq!(clean_component("C:evil"), "C_evil");
        assert_eq!(clean_component("con.txt"), "_con.txt");
        assert_eq!(clean_component("COM1"), "_COM1");
        assert_eq!(clean_component("COMMON.txt"), "COMMON.txt");
        assert_eq!(clean_component("notes. "), "notes");
        assert_eq!(clean_component("tab\there"), "tab_here");
        let long = format!("{}.md", "x".repeat(300));
        assert!(clean_component(&long).ends_with(".md") && clean_component(&long).chars().count() == 170);
    }

    #[test]
    fn existing_files_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let rel = vec!["photos".to_string(), "a.png".to_string()];
        let first = unique_dest(dir.path(), &rel).unwrap();
        assert_eq!(first, dir.path().join("photos").join("a.png"));
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(unique_dest(dir.path(), &rel).unwrap(), dir.path().join("photos").join("a (1).png"));
        std::fs::write(dir.path().join("photos").join("a (1).png.part"), b"x").unwrap();
        assert_eq!(unique_dest(dir.path(), &rel).unwrap(), dir.path().join("photos").join("a (2).png"));
        // a hostile path from a share cannot climb out
        let p = unique_dest(dir.path(), &["..".into(), "..".into(), "x.txt".into()]).unwrap();
        assert!(p.starts_with(dir.path()), "{}", p.display());
        assert!(unique_dest(dir.path(), &[]).is_err());
    }
}
