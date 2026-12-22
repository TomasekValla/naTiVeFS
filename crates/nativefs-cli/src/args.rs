//! Command line parsing (hand written: the option set is tiny and the AI mode must never be surprised).

use std::path::PathBuf;

use crate::expiry;
use crate::settings::ThemeMode;

#[derive(Debug, PartialEq)]
pub enum Command {
    /// Full-screen interface; with `paths` it opens straight on the upload options of those files.
    Tui { theme: Option<ThemeMode>, paths: Vec<PathBuf> },
    /// The full-screen downloader (no login needed for public links), optionally with the link filled in.
    Downloader { theme: Option<ThemeMode>, link: Option<String>, out: Option<PathBuf> },
    /// One-shot mode for AI agents.
    Agent(AgentArgs),
    /// Log in without the full-screen interface (servers, SSH); the password is read without echo, or from stdin.
    Login { user: Option<String>, password_stdin: bool, instance: Option<String> },
    Logout,
    /// The TVFS servers: list, switch, add, forget.
    Instance(InstanceCmd),
    /// Who is logged in and where the login is stored.
    Status { json: bool },
    Help,
    AiHelp,
    Version,
    /// Update a headless build, or turn the new-version notice on / off.
    Update(UpdateCmd),
}

#[derive(Debug, PartialEq)]
pub enum UpdateCmd {
    Install,
    Check { json: bool },
    Notices(bool),
}

#[derive(Debug, PartialEq)]
pub enum InstanceCmd {
    List { json: bool },
    Use(String),
    Add(String),
    Remove(String),
}

/// Takes the global `--instance <server>` (this run only) out of the arguments. `login` and `instance` read their own.
pub fn take_instance(argv: &mut Vec<String>) -> Result<Option<String>, String> {
    if argv.first().is_some_and(|a| a == "login" || a == "instance") {
        return Ok(None);
    }
    let end = argv.iter().position(|a| a == "--").unwrap_or(argv.len());
    let mut found = None;
    let mut i = 0;
    while i < end.min(argv.len()) {
        if argv[i] == "--instance" {
            let v = argv.get(i + 1).filter(|v| !is_flag(v)).cloned().ok_or("--instance needs a server address or name")?;
            once(&mut found, "--instance", v)?;
            argv.drain(i..i + 2);
            continue;
        }
        if let Some(v) = argv[i].strip_prefix("--instance=") {
            let v = v.to_owned();
            once(&mut found, "--instance", v)?;
            argv.remove(i);
            continue;
        }
        i += 1;
    }
    Ok(found)
}

fn parse_instance(argv: &[String]) -> Result<Command, String> {
    let rest: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
    Ok(Command::Instance(match rest.as_slice() {
        [] => InstanceCmd::List { json: false },
        ["list"] | ["ls"] => InstanceCmd::List { json: false },
        ["--json"] | ["list", "--json"] => InstanceCmd::List { json: true },
        ["use", s] | ["switch", s] => InstanceCmd::Use((*s).to_owned()),
        ["add", s] => InstanceCmd::Add((*s).to_owned()),
        ["remove", s] | ["rm", s] | ["forget", s] => InstanceCmd::Remove((*s).to_owned()),
        ["--help"] | ["-h"] => return Ok(Command::Help),
        _ => return Err("usage: naTiVeFS-cli instance [list [--json] | use <server> | add <address> | remove <server>]".into()),
    }))
}

/// Short commands for the agent mode: `up` = `--direct-no-cli-ui --choose-file-directly`, `rm <id>` =
/// `--direct-no-cli-ui --delete <id>`, `get <link>` = `--direct-no-cli-ui --download <link>`. A file really named like
/// one of these words is written as `./up`.
fn expand_short(argv: Vec<String>) -> Vec<String> {
    let Some(first) = argv.first() else { return argv };
    let head: &[&str] = match first.as_str() {
        "up" | "upload" | "send" => &["--direct-no-cli-ui", "--choose-file-directly"],
        "rm" | "delete" => &["--direct-no-cli-ui", "--delete"],
        "get" | "download" => &["--direct-no-cli-ui", "--download"],
        _ => return argv,
    };
    head.iter().map(|s| s.to_string()).chain(argv.into_iter().skip(1)).collect()
}

/// `downloader [<link>] [--theme <t>]`: the full-screen downloader.
fn parse_downloader(rest: &[String]) -> Result<Command, String> {
    let (mut link, mut theme, mut out) = (None, None, None);
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--theme" => {
                i += 1;
                let v = rest.get(i).ok_or("--theme needs auto, dark or light")?;
                theme = Some(ThemeMode::parse(v).ok_or("--theme needs auto, dark or light")?);
            }
            "--out" => {
                i += 1;
                out = Some(PathBuf::from(rest.get(i).ok_or("--out needs a folder")?));
            }
            "--help" | "-h" => return Ok(Command::Help),
            a if is_flag(a) => return Err(format!("unknown argument \"{a}\" for downloader (try --help)")),
            a => {
                if link.replace(a.to_owned()).is_some() {
                    return Err("downloader takes one link".into());
                }
            }
        }
        i += 1;
    }
    Ok(Command::Downloader { theme, link, out })
}

fn parse_account(argv: &[String]) -> Result<Command, String> {
    let (cmd, rest) = (argv[0].as_str(), &argv[1..]);
    let (mut user, mut instance) = (None, None);
    let (mut password_stdin, mut json) = (false, false);
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--user" | "-u" if cmd == "login" => {
                i += 1;
                let v = rest.get(i).filter(|v| !is_flag(v)).ok_or("--user needs a username")?;
                user = Some(v.trim().to_owned());
            }
            a if cmd == "login" && a.starts_with("--user=") => user = Some(a[7..].trim().to_owned()),
            "--password-stdin" if cmd == "login" => password_stdin = true,
            "--instance" if cmd == "login" => {
                i += 1;
                let v = rest.get(i).filter(|v| !is_flag(v)).ok_or("--instance needs a server address")?;
                instance = Some(v.trim().to_owned());
            }
            a if cmd == "login" && a.starts_with("--instance=") => instance = Some(a[11..].trim().to_owned()),
            "--json" if cmd == "status" => json = true,
            "--help" | "-h" => return Ok(Command::Help),
            a => return Err(format!("unknown argument \"{a}\" for {cmd} (try --help)")),
        }
        i += 1;
    }
    if user.as_deref() == Some("") {
        return Err("--user needs a username".into());
    }
    Ok(match cmd {
        "login" => Command::Login { user, password_stdin, instance },
        "logout" => Command::Logout,
        _ => Command::Status { json },
    })
}

#[derive(Debug, PartialEq)]
pub struct AgentArgs {
    pub paths: Vec<PathBuf>,
    pub expire_min: u32,
    pub json: bool,
    pub confirm: Option<String>,
    /// Random file names (the same as the interface's "Anonymize file names").
    pub anonymize: bool,
    /// `--users-only` = Some(true), `--public` = Some(false), neither = the shared config decides.
    pub users_only: Option<bool>,
    /// Leave out files TVFS cannot take instead of failing the whole command.
    pub skip_unsupported: bool,
    /// Folder uploads also take dot files / dot folders and secret-looking files.
    pub include_hidden: bool,
    /// Upload the audio files among the given files as voice notes.
    pub voice_note: bool,
    /// Keep the GPS location in photos and videos (the server removes it by default).
    pub keep_location: bool,
    /// Name of the batch (empty = none).
    pub name: String,
    /// Delete this own upload (by file id) instead of uploading.
    pub delete: Option<String>,
    /// Allow `--delete` for an id that is not among the recent uploads.
    pub force_unknown_id: bool,
    /// Download this TVFS link (with the saved login) instead of uploading.
    pub download: Option<String>,
    /// Folder for `--download` (default: the current folder).
    pub out: Option<PathBuf>,
    /// `--download` a batch as one ZIP.
    pub zip: bool,
    /// `--download` only this file of a batch or share (1-based, as `--list` numbers them).
    pub pick: Option<usize>,
    /// `--download --list`: show what the link holds, download nothing.
    pub list: bool,
}

impl AgentArgs {
    /// Agent arguments with every option at its default (upload of no files).
    fn base(json: bool, confirm: Option<String>) -> Self {
        AgentArgs {
            paths: Vec::new(),
            expire_min: tvfs_core::DEFAULT_EXPIRATION_MIN,
            json,
            confirm,
            anonymize: false,
            users_only: None,
            skip_unsupported: false,
            include_hidden: false,
            voice_note: false,
            keep_location: false,
            name: String::new(),
            delete: None,
            force_unknown_id: false,
            download: None,
            zip: false,
            pick: None,
            list: false,
            out: None,
        }
    }
}

pub const HELP: &str = "\
naTiVeFS-cli - terminal client for TVFS (also: nativefscli, nativecli)

Usage:
  naTiVeFS-cli [--theme dark|light|auto]    full-screen interface (log in, upload, recent uploads, settings); --theme is for this run only
  naTiVeFS-cli <path> [<path>...]           full-screen interface, opened on the upload options of these files/folders
  naTiVeFS-cli downloader [<link>] [--out <folder>]   full-screen downloader: a file, a whole batch or the batch as a ZIP (no login for public links)

Login without the interface (servers, SSH; for people, never for AI agents):
  naTiVeFS-cli login [--user <name>] [--password-stdin]   asks for the password without showing it, or reads it from stdin
  naTiVeFS-cli logout                       removes the saved login (it is shared with the naTiVeFS app)
  naTiVeFS-cli status [--json]              who is logged in and where the login is stored

Updates (a new version is announced with how much it matters; at most once a day after a command):
  naTiVeFS-cli update                       install the newest version of this headless build (signature checked)
  naTiVeFS-cli update check [--json]        is there a newer version, how important is it and what changed
  naTiVeFS-cli update off | on              turn the new-version notice off / back on (also in the interface's Settings;
                                            NATIVEFS_NO_UPDATE_CHECK=1 turns it off too). The naTiVeFS app updates itself.

TVFS servers (the original TVFS is the default; a self-hosted TVFS is added by its address):
  naTiVeFS-cli login --instance <address>   log in to another TVFS server and use it from now on
  naTiVeFS-cli instance [list] [--json]     the saved servers, which one is used and where you are logged in
  naTiVeFS-cli instance use <server>        switch (address, host or name; `default` = the original TVFS); logins stay saved
  naTiVeFS-cli instance add <address>       save a server without switching;  instance remove <server>  forget it and its login
  --instance <server>                       any other command: use this server for this run only
The login is kept in the system credential store; where there is none (servers without a desktop) it goes to
session.json next to the config, readable by its owner only. NATIVEFS_LOGIN_STORE=file|keyring picks one.

Without the interface (AI agents and scripts; needs a login). Every upload and every delete takes two steps: the
first prints what will happen plus a one-time code, the second repeats the command with --confirm <CODE>.
  naTiVeFS-cli up <path> [<path>...] [options] [--json]            then the same with --confirm <CODE>
  naTiVeFS-cli rm <id> [--force-unknown-id] [--json]               then the same with --confirm <CODE>
  naTiVeFS-cli get <link> [--out <folder>] [--zip | --pick <n> | --list] [--json]   one step, nothing is uploaded
  (long forms, still accepted: --direct-no-cli-ui --choose-file-directly <path>..., --direct-no-cli-ui --delete <id>,
  --direct-no-cli-ui --download <link>; aliases upload / send, delete, download. A file named like a command: ./up)

Upload options:
  --expire <time>     5m 30m 1h 6h 12h 1d 2d 3d 5d 7d 10d 14d 30d (default 7d; the account decides the longest)
  --anonymize         random file names (the extension is kept)
  --users-only        only logged-in TVFS users can open the link (overrides the setting); at most 200 files per share
  --public            public link (overrides the TVFS Users Only setting); without either, the setting decides
  --skip-unsupported  skip files TVFS cannot take (no extension, over 10 GB) instead of failing; they are listed as skipped
  --include-hidden    folders: also take dot files / dot folders and secret-looking files (*.pem, *.key, id_rsa*,
                      .env*, *.p12, *.pfx, credentials*, ...), which are left out and listed as skipped by default
  --name <text>       name of the batch, shown on its page and in link previews (two or more files, public link)
  --voice-note        upload the audio files as voice notes (public uploads only; needs at least one audio file)
  --keep-location     keep the GPS location in photos and videos (TVFS removes it by default; camera and time always stay)
  --json              machine-readable output (includes the file_id of every upload); errors are JSON on stdout too
  --ai-help           onboarding text for AI agents (alias: help ai)
  --                  everything after it is a file or folder path (for names that start with a dash)

--delete: the id of an upload or of a TVFS Users Only share (both are printed as `id:` after an upload).
  --force-unknown-id allows an id that is neither among the recent uploads nor one of your shares.
--download: saves the file(s) behind a TVFS link (no login needed for public links; a TVFS Users Only share uses
  the saved login): a direct link, a reader / player page, a batch page or a TVFS Users Only share (all its files,
  in their folders). --out <folder> (created if missing; default: the download folder from the settings, else
  the Downloads folder - on Android (Termux) the phone's Download folder - else the current folder). --list shows the files and
  downloads nothing, --pick <n> takes only file n of that list, --zip takes a batch as one ZIP. In a terminal a live
  block shows speed (MB/s and Mbps), average, elapsed time (TE) and time left; the summary ends with the average.
  Existing files are never overwritten: a new name gets \" (1)\", \" (2)\", ...
The confirmation code is bound to the exact files (paths, sizes, modification times), the options and the logged-in
account. stdin is not supported: write the content to a temporary file first.

  --help              this text
  --version           version
";

/// The help of this build: the headless-mini build has no full-screen interface, so its help does not offer one.
pub fn help() -> String {
    if cfg!(feature = "tui") {
        return HELP.to_owned();
    }
    let mut out = String::new();
    let mut in_usage = false;
    for line in HELP.lines() {
        if line == "Usage:" {
            in_usage = true;
            out.push_str("Usage (this headless-mini build has no full-screen interface; the --headless build has it):\n");
            continue;
        }
        if in_usage {
            if line.is_empty() {
                in_usage = false;
                out.push_str("  naTiVeFS-cli login | status | up | rm | get ...   see below\n\n");
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn is_flag(s: &str) -> bool {
    s.starts_with("--")
}

/// Store a single-value option; giving it twice is an error (the second would silently win otherwise).
fn once(slot: &mut Option<String>, name: &str, v: String) -> Result<(), String> {
    if slot.replace(v).is_some() {
        return Err(format!("{name} was given more than once"));
    }
    Ok(())
}

pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let argv: Vec<String> = args.into_iter().collect();
    if argv.is_empty() {
        return Ok(Command::Tui { theme: None, paths: Vec::new() });
    }
    if argv.len() == 2 && argv[0] == "help" && argv[1] == "ai" {
        return Ok(Command::AiHelp);
    }
    if argv.len() == 1 && argv[0] == "help" {
        return Ok(Command::Help);
    }
    if matches!(argv[0].as_str(), "login" | "logout" | "status" | "whoami") {
        return parse_account(&argv);
    }
    if argv[0] == "instance" || argv[0] == "instances" {
        return parse_instance(&argv);
    }
    if argv[0] == "update" {
        return Ok(Command::Update(match argv[1..].iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            [] => UpdateCmd::Install,
            ["check"] => UpdateCmd::Check { json: false },
            ["check", "--json"] | ["--json"] => UpdateCmd::Check { json: true },
            ["off"] => UpdateCmd::Notices(false),
            ["on"] => UpdateCmd::Notices(true),
            ["--help"] | ["-h"] => return Ok(Command::Help),
            _ => return Err("usage: naTiVeFS-cli update [check [--json] | off | on]".into()),
        }));
    }
    if argv[0] == "downloader" {
        return parse_downloader(&argv[1..]);
    }
    let argv = expand_short(argv);
    let mut direct = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut expire: Option<String> = None;
    let mut json = false;
    let mut confirm: Option<String> = None;
    let mut theme_raw: Option<String> = None;
    let mut choose = false;
    let mut positional: Vec<PathBuf> = Vec::new();
    let (mut anonymize, mut users_only, mut public, mut skip_unsupported) = (false, false, false, false);
    let (mut include_hidden, mut voice_note, mut force_unknown_id, mut keep_location) = (false, false, false, false);
    let mut batch_name: Option<String> = None;
    let mut delete: Option<String> = None;
    let mut download: Option<String> = None;
    let mut out: Option<String> = None;
    let (mut zip, mut list) = (false, false);
    let mut pick: Option<String> = None;
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].clone();
        if a == "--" {
            // everything after the terminator is a path
            let rest = argv[i + 1..].iter().map(PathBuf::from);
            if choose {
                paths.extend(rest);
            } else {
                positional.extend(rest);
            }
            break;
        }
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if is_flag(n) => (n.to_owned(), Some(v.to_owned())),
            _ => (a.clone(), None),
        };
        // the value of an option: inline (`--x=v`) or the next argument
        let value = |what: &str, i: &mut usize| -> Result<String, String> {
            if let Some(v) = inline.clone() {
                return Ok(v);
            }
            *i += 1;
            argv.get(*i).filter(|v| !is_flag(v)).cloned().ok_or_else(|| format!("{name} needs {what}"))
        };
        match name.as_str() {
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" => return Ok(Command::Version),
            "--ai-help" => return Ok(Command::AiHelp),
            "--direct-no-cli-ui" => direct = true,
            "--json" => json = true,
            "--anonymize" => anonymize = true,
            "--users-only" => users_only = true,
            "--public" => public = true,
            "--skip-unsupported" => skip_unsupported = true,
            "--include-hidden" => include_hidden = true,
            "--voice-note" => voice_note = true,
            "--keep-location" => keep_location = true,
            "--name" => {
                let v = value("a batch name", &mut i)?;
                let v = tvfs_core::upload::clean_batch_name(&v).ok_or("--name needs a batch name")?;
                once(&mut batch_name, "--name", v)?;
            }
            "--force-unknown-id" => force_unknown_id = true,
            "--delete" => {
                let v = value("a file id", &mut i)?;
                once(&mut delete, "--delete", v)?;
            }
            "--download" => {
                let v = value("a TVFS link", &mut i)?;
                once(&mut download, "--download", v)?;
            }
            "--out" => {
                let v = value("a folder", &mut i)?;
                once(&mut out, "--out", v)?;
            }
            "--zip" => zip = true,
            "--list" => list = true,
            "--pick" => {
                let v = value("a file number (see --list)", &mut i)?;
                once(&mut pick, "--pick", v)?;
            }
            "--choose-file-directly" => {
                choose = true;
                if let Some(v) = inline {
                    paths.push(PathBuf::from(v));
                }
                while let Some(next) = argv.get(i + 1).filter(|v| !is_flag(v)) {
                    paths.push(PathBuf::from(next));
                    i += 1;
                }
            }
            "--expire" => {
                let v = value("a time such as 7d", &mut i)?;
                once(&mut expire, "--expire", v)?;
            }
            "--confirm" => {
                let v = value("the code printed by the first step", &mut i)?;
                once(&mut confirm, "--confirm", v)?;
            }
            "--theme" => {
                let v = value("dark, light or auto", &mut i)?;
                once(&mut theme_raw, "--theme", v)?;
            }
            // a plain path (no dash): opens the interface on the upload options
            _ if !a.starts_with('-') => positional.push(PathBuf::from(&a)),
            _ => return Err(format!("unknown argument \"{a}\" (try --help; a path that starts with a dash goes after --)")),
        }
        i += 1;
    }
    let theme = match &theme_raw {
        Some(v) => Some(ThemeMode::parse(v).ok_or_else(|| format!("unknown theme \"{v}\" (dark, light or auto)"))?),
        None => None,
    };
    if users_only && public {
        return Err("--users-only and --public exclude each other".into());
    }
    let upload_only = anonymize || users_only || public || skip_unsupported || include_hidden || voice_note || keep_location || batch_name.is_some() || expire.is_some();
    if direct || choose || upload_only || confirm.is_some() || json || delete.is_some() || force_unknown_id || download.is_some() || out.is_some() || zip || list || pick.is_some() {
        if !direct {
            return Err("these options need --direct-no-cli-ui (the AI agent mode)".into());
        }
        if theme.is_some() {
            return Err("--theme only applies to the full-screen interface, not to --direct-no-cli-ui".into());
        }
        if let Some(first) = positional.first() {
            return Err(format!("unexpected argument \"{}\": in the agent mode, list files after --choose-file-directly", first.display()));
        }
        if let Some(link) = download {
            if choose || delete.is_some() {
                return Err("--download cannot be combined with --choose-file-directly or --delete".into());
            }
            if upload_only || confirm.is_some() || force_unknown_id {
                return Err("--download takes only --out, --zip, --pick, --list and --json (it uploads nothing and needs no --confirm)".into());
            }
            if [zip, list, pick.is_some()].iter().filter(|x| **x).count() > 1 {
                return Err("--zip, --pick and --list exclude each other".into());
            }
            let pick = match pick {
                Some(p) => Some(p.trim().parse::<usize>().ok().filter(|n| *n > 0).ok_or("--pick needs a file number from 1 (see --list)")?),
                None => None,
            };
            let link = link.trim().to_owned();
            if link.is_empty() {
                return Err("--download needs a TVFS link".into());
            }
            return Ok(Command::Agent(AgentArgs { download: Some(link), out: out.map(PathBuf::from), zip, pick, list, ..AgentArgs::base(json, None) }));
        }
        if out.is_some() || zip || list || pick.is_some() {
            return Err("--out, --zip, --pick and --list only go with --download (get <link>)".into());
        }
        if let Some(id) = delete {
            if choose {
                return Err("--delete cannot be combined with --choose-file-directly".into());
            }
            if upload_only {
                return Err("--delete cannot be combined with the upload options (--expire, --anonymize, --users-only, --public, --skip-unsupported, --include-hidden, --voice-note, --keep-location, --name)".into());
            }
            let id = id.trim().to_owned();
            if id.is_empty() {
                return Err("--delete needs a file id".into());
            }
            return Ok(Command::Agent(AgentArgs { paths, delete: Some(id), force_unknown_id, ..AgentArgs::base(json, confirm) }));
        }
        if force_unknown_id {
            return Err("--force-unknown-id only goes with --delete".into());
        }
        if paths.is_empty() {
            return Err("--choose-file-directly needs at least one file or folder".into());
        }
        if voice_note && users_only {
            return Err("--voice-note is for public uploads only (it cannot be combined with --users-only)".into());
        }
        let expire_min = match expire {
            None => tvfs_core::DEFAULT_EXPIRATION_MIN,
            Some(e) => expiry::parse(&e).ok_or_else(|| format!("unknown expiry \"{e}\" (use one of: {})", expiry::labels()))?,
        };
        let users_only = if users_only {
            Some(true)
        } else if public {
            Some(false)
        } else {
            None
        };
        return Ok(Command::Agent(AgentArgs {
            paths,
            expire_min,
            anonymize,
            users_only,
            skip_unsupported,
            include_hidden,
            voice_note,
            keep_location,
            name: batch_name.unwrap_or_default(),
            ..AgentArgs::base(json, confirm)
        }));
    }
    Ok(Command::Tui { theme, paths: positional })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_instance_option() {
        let v = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let mut a = v("up a.txt --instance pepa --json");
        assert_eq!(take_instance(&mut a).unwrap().as_deref(), Some("pepa"));
        assert_eq!(a, v("up a.txt --json"));
        let mut a = v("status --instance=x.example");
        assert_eq!(take_instance(&mut a).unwrap().as_deref(), Some("x.example"));
        assert_eq!(a, v("status"));
        let mut a = v("up -- --instance");
        assert_eq!(take_instance(&mut a).unwrap(), None, "after -- it is a file name");
        let mut a = v("login --instance x.example");
        assert_eq!(take_instance(&mut a).unwrap(), None, "login reads its own");
        assert!(take_instance(&mut v("up a --instance")).is_err());
        assert!(take_instance(&mut v("up a --instance x --instance y")).is_err());
    }

    fn p(s: &str) -> Result<Command, String> {
        parse(s.split_whitespace().map(str::to_owned))
    }

    fn agent(s: &str) -> AgentArgs {
        let Command::Agent(a) = p(s).unwrap() else { panic!("not agent mode: {s}") };
        a
    }

    #[test]
    fn download_options_and_the_downloader() {
        let a = agent("get https://tvfs.tomasekvalla.cz/files/batch/b.html --zip --json");
        assert!(a.zip && a.json && a.download.is_some() && a.pick.is_none() && !a.list);
        assert_eq!(agent("get https://tvfs.tomasekvalla.cz/x.png --pick 2").pick, Some(2));
        assert!(agent("get https://tvfs.tomasekvalla.cz/x.png --list").list);
        assert!(p("get https://tvfs.tomasekvalla.cz/x.png --pick 0").is_err());
        assert!(p("get https://tvfs.tomasekvalla.cz/x.png --zip --list").is_err());
        assert!(p("up a.txt --zip").is_err());
        assert_eq!(p("downloader").unwrap(), Command::Downloader { theme: None, link: None, out: None });
        assert_eq!(
            p("downloader https://tvfs.tomasekvalla.cz/x.png --out dl --theme dark").unwrap(),
            Command::Downloader { theme: Some(ThemeMode::Dark), link: Some("https://tvfs.tomasekvalla.cz/x.png".into()), out: Some(PathBuf::from("dl")) }
        );
        assert!(p("downloader a b").is_err());
    }

    #[test]
    fn no_arguments_is_the_interface() {
        assert_eq!(p("").unwrap(), Command::Tui { theme: None, paths: vec![] });
        assert_eq!(p("--theme light").unwrap(), Command::Tui { theme: Some(ThemeMode::Light), paths: vec![] });
    }

    #[test]
    fn agent_step_one_and_two() {
        let a = agent("--direct-no-cli-ui --choose-file-directly a.txt b.png --expire 1d --json");
        assert_eq!(a.paths, vec![PathBuf::from("a.txt"), PathBuf::from("b.png")]);
        assert_eq!((a.expire_min, a.json, a.confirm), (1440, true, None));
        let a = agent("--direct-no-cli-ui --choose-file-directly a.txt --confirm ABCD-EFGH");
        assert_eq!(a.confirm.as_deref(), Some("ABCD-EFGH"));
        assert_eq!(a.expire_min, tvfs_core::DEFAULT_EXPIRATION_MIN);
    }

    #[test]
    fn options_before_the_files_and_equals_form() {
        let a = agent("--direct-no-cli-ui --expire=14d --choose-file-directly x.zip");
        assert_eq!((a.paths.len(), a.expire_min), (1, 20160));
    }

    #[test]
    fn mistakes_are_errors() {
        assert!(p("--choose-file-directly a.txt").is_err());
        assert!(p("--direct-no-cli-ui").is_err());
        assert!(p("--direct-no-cli-ui --choose-file-directly a --expire 9d").is_err());
        assert!(p("--direct-no-cli-ui --choose-file-directly a --confirm").is_err());
        assert!(p("--bogus").is_err());
        assert!(p("--theme pink").is_err());
    }

    #[test]
    fn new_upload_flags() {
        let a = agent("--direct-no-cli-ui --choose-file-directly a.txt --anonymize --users-only --skip-unsupported");
        assert_eq!((a.anonymize, a.users_only, a.skip_unsupported, a.delete), (true, Some(true), true, None));
        let a = agent("--direct-no-cli-ui --public --choose-file-directly a.txt");
        assert_eq!((a.anonymize, a.users_only, a.skip_unsupported), (false, Some(false), false));
        assert_eq!(agent("--direct-no-cli-ui --choose-file-directly a.txt").users_only, None);
    }

    #[test]
    fn hidden_and_voice_note_flags() {
        let a = agent("--direct-no-cli-ui --choose-file-directly dir --include-hidden --voice-note");
        assert_eq!((a.include_hidden, a.voice_note), (true, true));
        let a = agent("--direct-no-cli-ui --choose-file-directly dir");
        assert_eq!((a.include_hidden, a.voice_note), (false, false));
        assert!(p("--direct-no-cli-ui --choose-file-directly a.ogg --voice-note --users-only").is_err());
        assert!(p("--include-hidden").is_err());
        assert!(p("--direct-no-cli-ui --delete x --voice-note").is_err());
    }

    #[test]
    fn users_only_and_public_exclude_each_other() {
        let e = p("--direct-no-cli-ui --choose-file-directly a --users-only --public").unwrap_err();
        assert!(e.contains("exclude each other"), "{e}");
        // the upload flags need the agent mode
        assert!(p("--users-only a.txt").is_err());
        assert!(p("--anonymize").is_err());
        assert!(p("--skip-unsupported").is_err());
    }

    #[test]
    fn delete_forms_and_errors() {
        let a = agent("--direct-no-cli-ui --delete abc123 --json");
        assert_eq!((a.delete.as_deref(), a.json, a.paths.len()), (Some("abc123"), true, 0));
        let a = agent("--direct-no-cli-ui --delete=abc123 --confirm ABCD-EFGH");
        assert_eq!((a.delete.as_deref(), a.confirm.as_deref()), (Some("abc123"), Some("ABCD-EFGH")));
        assert!(agent("--direct-no-cli-ui --delete abc --force-unknown-id").force_unknown_id);
        assert!(p("--direct-no-cli-ui --choose-file-directly a.txt --force-unknown-id").is_err());
        assert!(p("--direct-no-cli-ui --delete").is_err());
        assert!(p("--delete abc").is_err());
        assert!(p("--direct-no-cli-ui --delete abc --choose-file-directly a.txt").is_err());
        assert!(p("--direct-no-cli-ui --choose-file-directly a.txt --delete abc").is_err());
        assert!(p("--direct-no-cli-ui --delete abc --expire 1d").is_err());
        assert!(p("--direct-no-cli-ui --delete abc --anonymize").is_err());
    }

    #[test]
    fn download_forms_and_errors() {
        let a = agent("--direct-no-cli-ui --download https://tvfs.tomasekvalla.cz/files/protected/pages/ab.html --out dl --json");
        assert_eq!(a.download.as_deref(), Some("https://tvfs.tomasekvalla.cz/files/protected/pages/ab.html"));
        assert_eq!((a.out, a.json, a.paths.len(), a.delete), (Some(PathBuf::from("dl")), true, 0, None));
        assert_eq!(agent("--direct-no-cli-ui --download=https://x/f").out, None);
        assert!(p("--download https://x/f").is_err());
        assert!(p("--direct-no-cli-ui --download").is_err());
        assert!(p("--direct-no-cli-ui --download https://x/f --confirm ABCD").is_err());
        assert!(p("--direct-no-cli-ui --download https://x/f --delete abc").is_err());
        assert!(p("--direct-no-cli-ui --download https://x/f --choose-file-directly a").is_err());
        assert!(p("--direct-no-cli-ui --download https://x/f --expire 1d").is_err());
        assert!(p("--direct-no-cli-ui --choose-file-directly a --out dl").is_err());
        assert!(p("--direct-no-cli-ui --download a --download b").is_err());
    }

    #[test]
    fn plain_paths_open_the_interface() {
        let Command::Tui { theme, paths } = p("a.txt b.png").unwrap() else { panic!() };
        assert_eq!((theme, paths), (None, vec![PathBuf::from("a.txt"), PathBuf::from("b.png")]));
        let Command::Tui { theme, paths } = p("--theme dark docs").unwrap() else { panic!() };
        assert_eq!((theme, paths.len()), (Some(ThemeMode::Dark), 1));
        // unknown flags still fail, and paths do not mix with the agent mode
        assert!(p("a.txt --bogus").is_err());
        assert!(p("-x a.txt").is_err());
        assert!(p("--direct-no-cli-ui a.txt").is_err());
        assert!(p("a.txt --json").is_err());
    }

    #[test]
    fn double_dash_takes_dash_leading_paths() {
        let a = agent("--direct-no-cli-ui --choose-file-directly a.txt -- -notes.txt --weird.md");
        assert_eq!(a.paths, vec![PathBuf::from("a.txt"), PathBuf::from("-notes.txt"), PathBuf::from("--weird.md")]);
        let Command::Tui { paths, .. } = p("-- -notes.txt").unwrap() else { panic!() };
        assert_eq!(paths, vec![PathBuf::from("-notes.txt")]);
    }

    #[test]
    fn repeated_single_value_options_and_theme_in_agent_mode_are_errors() {
        assert!(p("--direct-no-cli-ui --choose-file-directly a --expire 1d --expire 2d").unwrap_err().contains("more than once"));
        assert!(p("--direct-no-cli-ui --choose-file-directly a --confirm X --confirm Y").is_err());
        assert!(p("--theme dark --theme light").is_err());
        assert!(p("--direct-no-cli-ui --choose-file-directly a --theme dark").is_err());
    }

    #[test]
    fn help_forms() {
        assert_eq!(p("--help").unwrap(), Command::Help);
        assert_eq!(p("--version").unwrap(), Command::Version);
        assert_eq!(p("--ai-help").unwrap(), Command::AiHelp);
        assert_eq!(p("help ai").unwrap(), Command::AiHelp);
        assert_eq!(p("help").unwrap(), Command::Help);
    }

    #[test]
    fn short_commands_equal_the_long_forms() {
        let same = |short: &str, long: &str| assert_eq!(p(short).unwrap(), p(long).unwrap(), "{short}");
        same("up a.txt b --expire 1d --json", "--direct-no-cli-ui --choose-file-directly a.txt b --expire 1d --json");
        same("send a.txt --confirm ABC", "--direct-no-cli-ui --choose-file-directly a.txt --confirm ABC");
        same("rm f_1 --confirm ABC", "--direct-no-cli-ui --delete f_1 --confirm ABC");
        same("delete f_1 --force-unknown-id", "--direct-no-cli-ui --delete f_1 --force-unknown-id");
        same("get https://tvfs.tomasekvalla.cz/x --out d", "--direct-no-cli-ui --download https://tvfs.tomasekvalla.cz/x --out d");
        assert!(p("up").is_err());
        assert!(p("rm").is_err());
        // a path that only looks like a command still opens the interface
        assert_eq!(p("./up").unwrap(), Command::Tui { theme: None, paths: vec![PathBuf::from("./up")] });
    }

    #[test]
    fn account_commands() {
        assert_eq!(p("login").unwrap(), Command::Login { user: None, password_stdin: false, instance: None });
        assert_eq!(p("login --user bob --password-stdin").unwrap(), Command::Login { user: Some("bob".into()), password_stdin: true, instance: None });
        assert_eq!(p("login --user=bob").unwrap(), Command::Login { user: Some("bob".into()), password_stdin: false, instance: None });
        assert_eq!(
            p("login --instance files.example.com --user bob").unwrap(),
            Command::Login { user: Some("bob".into()), password_stdin: false, instance: Some("files.example.com".into()) }
        );
        assert_eq!(p("instance").unwrap(), Command::Instance(InstanceCmd::List { json: false }));
        assert_eq!(p("instance list --json").unwrap(), Command::Instance(InstanceCmd::List { json: true }));
        assert_eq!(p("instance use default").unwrap(), Command::Instance(InstanceCmd::Use("default".into())));
        assert_eq!(p("instance add https://x.example").unwrap(), Command::Instance(InstanceCmd::Add("https://x.example".into())));
        assert_eq!(p("instance remove x.example").unwrap(), Command::Instance(InstanceCmd::Remove("x.example".into())));
        assert!(p("instance use").is_err());
        assert!(p("login --user").is_err());
        assert!(p("login --json").is_err());
        assert_eq!(p("logout").unwrap(), Command::Logout);
        assert_eq!(p("status --json").unwrap(), Command::Status { json: true });
        assert_eq!(p("whoami").unwrap(), Command::Status { json: false });
        assert!(p("logout --user x").is_err());
    }

    /// Every flag the parser accepts is described in both help texts (they were maintained by hand and drifted).
    #[test]
    fn every_flag_is_in_both_help_texts() {
        for flag in [
            "--direct-no-cli-ui", "--choose-file-directly", "--expire", "--anonymize", "--users-only", "--public", "--skip-unsupported", "--include-hidden",
            "--voice-note", "--keep-location", "--name", "--json", "--confirm", "--delete", "--force-unknown-id", "--download", "--out", "--zip", "--pick", "--list", "--ai-help", "--theme",
        ] {
            assert!(HELP.contains(flag), "HELP lacks {flag}");
            if flag != "--theme" && flag != "--ai-help" {
                assert!(tvfs_core::ai_help::AI_AGENT_HELP.contains(flag), "AI help lacks {flag}");
            }
        }
    }
}
