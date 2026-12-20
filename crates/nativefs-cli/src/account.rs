//! `login`, `logout` and `status` without the full-screen interface: for servers reached over SSH and for scripts.
//! The login is for people only; the agent mode never asks for credentials.

use std::io::{BufRead, IsTerminal, Write};
use std::time::Duration;

use serde_json::json;
use tvfs_core::session::{self, Store, StoredSession};
use tvfs_core::Client;

use crate::agent::{EXIT_FAILED, EXIT_NOT_LOGGED_IN, EXIT_OK, EXIT_USAGE};

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())
}

fn store_text(store: &Store) -> String {
    match store {
        Store::Keyring => "the system credential store".into(),
        Store::File(p) => format!("{} (readable by its owner only)", p.display()),
    }
}

pub fn login(user: Option<String>, password_stdin: bool, instance: Option<String>) -> i32 {
    // `--instance`: save the server and use it from now on (before anything talks to a server)
    if let Some(q) = instance {
        if let Err(e) = crate::instances::switch_to(&q) {
            eprintln!("naTiVeFS-cli: {e}");
            return EXIT_USAGE;
        }
    }
    let stdin = std::io::stdin();
    let user = match user {
        Some(u) => u,
        None if password_stdin => {
            eprintln!("naTiVeFS-cli: --password-stdin needs --user <name>");
            return EXIT_USAGE;
        }
        None => {
            if !stdin.is_terminal() {
                eprintln!("naTiVeFS-cli: login needs a terminal (or --user <name> --password-stdin)");
                return EXIT_USAGE;
            }
            eprint!("Username: ");
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            if stdin.lock().read_line(&mut line).is_err() {
                return EXIT_FAILED;
            }
            line.trim().to_owned()
        }
    };
    if user.is_empty() {
        eprintln!("naTiVeFS-cli: no username given");
        return EXIT_USAGE;
    }
    let pass = if password_stdin {
        let mut line = String::new();
        if stdin.lock().read_line(&mut line).is_err() {
            return EXIT_FAILED;
        }
        line.trim_end_matches(['\r', '\n']).to_owned()
    } else {
        if !stdin.is_terminal() {
            eprintln!("naTiVeFS-cli: no terminal to ask for the password; use --password-stdin");
            return EXIT_USAGE;
        }
        match read_hidden("Password: ") {
            Ok(p) => p,
            Err(e) => {
                eprintln!("naTiVeFS-cli: could not read the password: {e}");
                return EXIT_FAILED;
            }
        }
    };
    if pass.is_empty() {
        eprintln!("naTiVeFS-cli: no password given");
        return EXIT_USAGE;
    }
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("naTiVeFS-cli: {e}");
            return EXIT_FAILED;
        }
    };
    let r: Result<Store, String> = rt.block_on(async {
        let client = Client::new().map_err(|e| e.to_string())?;
        client.login(&user, &pass, true).await.map_err(|e| if e.is_auth() { "Wrong username or password.".to_owned() } else { e.to_string() })?;
        let token = client.session_token().ok_or("The server did not start a session.")?;
        let store = session::save(&StoredSession { username: user.clone(), token }).map_err(|e| format!("Logged in, but the login could not be saved: {e}"))?;
        crate::instances::keep_active().map_err(|e| format!("Logged in, but the server could not be saved as the one in use: {e}"))?;
        crate::instances::remember_name(&client).await;
        Ok(store)
    });
    match r {
        Ok(store) => {
            println!("Logged in as {user} on {}. The login is saved in {} and shared with the naTiVeFS app.", crate::instances::current_label(), store_text(&store));
            EXIT_OK
        }
        Err(e) => {
            eprintln!("naTiVeFS-cli: {e}");
            EXIT_FAILED
        }
    }
}

pub fn logout() -> i32 {
    let saved = session::load().ok().flatten();
    if let Err(e) = session::clear() {
        eprintln!("naTiVeFS-cli: could not remove the saved login: {e}");
        return EXIT_FAILED;
    }
    let Some(s) = saved else {
        println!("Not logged in.");
        return EXIT_OK;
    };
    // end the session on the server too; a slow or unreachable server does not keep the local logout from finishing
    if let Ok(rt) = runtime() {
        rt.block_on(async {
            if let Ok(client) = Client::new() {
                client.restore_session(&s.token);
                let _ = tokio::time::timeout(Duration::from_secs(5), client.logout()).await;
            }
        });
    }
    println!("Logged out (the login is shared, so the naTiVeFS app is signed out too).");
    EXIT_OK
}

pub fn status(as_json: bool) -> i32 {
    let saved = match session::load() {
        Ok(s) => s,
        Err(e) => {
            if as_json {
                println!("{}", json!({ "status": "error", "error": format!("could not read the saved login: {e}") }));
            } else {
                eprintln!("naTiVeFS-cli: could not read the saved login: {e}");
            }
            return EXIT_FAILED;
        }
    };
    let Some(s) = saved else {
        if as_json {
            println!("{}", json!({ "status": "not_logged_in" }));
        } else {
            println!("Not logged in on {}. Run: naTiVeFS-cli login", crate::instances::current_label());
        }
        return EXIT_NOT_LOGGED_IN;
    };
    let file = session::file_path().ok().filter(|p| p.is_file());
    let store = file.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "system credential store".into());
    // ask the server whether the session is still valid
    let check: Result<u8, String> = runtime().and_then(|rt| {
        rt.block_on(async {
            let client = Client::new().map_err(|e| e.to_string())?;
            client.restore_session(&s.token);
            match tokio::time::timeout(Duration::from_secs(10), client.status()).await {
                Ok(Ok(st)) => Ok(st.tier),
                Ok(Err(e)) if e.is_auth() => Err("expired".into()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err("the server did not answer in 10 s".into()),
            }
        })
    });
    let valid = match &check {
        Ok(_) => Some(true),
        Err(e) if e == "expired" => Some(false),
        Err(_) => None,
    };
    if as_json {
        println!(
            "{}",
            json!({
                "status": match valid { Some(true) => "logged_in", Some(false) => "expired", None => "unknown" },
                "username": s.username,
                "instance": tvfs_core::base_url(),
                "store": if file.is_some() { "file" } else { "keyring" },
                "error": check.as_ref().err().filter(|e| *e != "expired"),
            })
        );
    } else {
        match valid {
            Some(true) => println!("Logged in as {} on {} (login saved in {store}).", s.username, crate::instances::current_label()),
            Some(false) => println!("The saved login of {} has expired. Run: naTiVeFS-cli login", s.username),
            None => println!("Saved login: {} (in {store}); could not check it with the server: {}", s.username, check.unwrap_err()),
        }
    }
    match valid {
        Some(true) => EXIT_OK,
        Some(false) => EXIT_NOT_LOGGED_IN,
        None => EXIT_FAILED,
    }
}

/// Reads one line from the terminal with echo turned off (restored afterwards, also on error).
fn read_hidden(prompt: &str) -> std::io::Result<String> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let _echo = EchoOff::new()?;
    let mut line = String::new();
    let r = std::io::stdin().lock().read_line(&mut line);
    eprintln!();
    r?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

#[cfg(unix)]
struct EchoOff(libc::termios);

#[cfg(unix)]
impl EchoOff {
    fn new() -> std::io::Result<Self> {
        // SAFETY: tcgetattr/tcsetattr on stdin with a zeroed, then filled termios struct
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut t) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let old = t;
            t.c_lflag &= !libc::ECHO;
            t.c_lflag |= libc::ECHONL;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &t) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(EchoOff(old))
        }
    }
}

#[cfg(unix)]
impl Drop for EchoOff {
    fn drop(&mut self) {
        // SAFETY: restores the attributes read in `new`
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
        }
    }
}

#[cfg(windows)]
struct EchoOff(windows_sys::Win32::Foundation::HANDLE, u32);

#[cfg(windows)]
impl EchoOff {
    fn new() -> std::io::Result<Self> {
        use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE};
        // SAFETY: console mode calls on the process's own stdin handle
        unsafe {
            let h = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0u32;
            if GetConsoleMode(h, &mut mode) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            if SetConsoleMode(h, mode & !ENABLE_ECHO_INPUT) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(EchoOff(h, mode))
        }
    }
}

#[cfg(windows)]
impl Drop for EchoOff {
    fn drop(&mut self) {
        // SAFETY: restores the mode read in `new`
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(self.0, self.1);
        }
    }
}
