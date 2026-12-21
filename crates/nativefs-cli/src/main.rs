//! naTiVeFS-cli: terminal client for TVFS. No arguments = full-screen interface; `up` / `rm` / `get` (or the long
//! `--direct-no-cli-ui` forms) = mode for AI agents and scripts; `login` / `logout` / `status` without the interface.
// the mini build leaves the interface out; helpers only it uses are then unused
#![cfg_attr(not(feature = "tui"), allow(dead_code))]

mod account;
mod agent;
mod args;
mod common;
mod confirm;
mod download;
mod expiry;
mod instances;
mod links;
mod places;
mod settings;
#[cfg(feature = "tui")]
mod tui;
mod updates;

use args::Command;

fn main() {
    updates::cleanup_old();
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    // `--instance <server>`: another TVFS server for this run only (before anything talks to a server)
    let chosen = args::take_instance(&mut argv).and_then(|q| match q {
        Some(q) => instances::use_for_this_run(&q),
        None => Ok(()),
    });
    let parsed = chosen.and_then(|()| args::parse(argv.clone()));
    let code = match parsed {
        Ok(Command::Help) => {
            print!("{}", args::help());
            0
        }
        Ok(Command::Version) => {
            println!("naTiVeFS-cli {}{}", env!("CARGO_PKG_VERSION"), build_flavour());
            if let Some(m) = updates::notice_now() {
                println!("{m}");
            }
            0
        }
        Ok(Command::AiHelp) => {
            print!("{}", tvfs_core::ai_help::AI_AGENT_HELP);
            0
        }
        Ok(Command::Login { user, password_stdin, instance }) => account::login(user, password_stdin, instance),
        Ok(Command::Instance(c)) => instances::run(c),
        Ok(Command::Logout) => account::logout(),
        Ok(Command::Status { json }) => {
            let code = account::status(json);
            if let Some(m) = updates::notice_now() {
                eprintln!("{m}");
            }
            code
        }
        Ok(Command::Update(c)) => updates::run(c),
        Ok(Command::Agent(a)) => {
            let code = agent::run(a);
            updates::notice_after_command(code == agent::EXIT_FAILED);
            code
        }
        #[cfg(feature = "tui")]
        Ok(Command::Tui { theme, paths }) => tui::run(theme, paths),
        #[cfg(feature = "tui")]
        Ok(Command::Downloader { theme, link, out }) => tui::run_downloader(theme, link, out),
        #[cfg(not(feature = "tui"))]
        Ok(Command::Downloader { .. }) => {
            eprintln!("This build of naTiVeFS-cli has no full-screen interface (headless mini build). Download with: naTiVeFS-cli get <link>");
            agent::EXIT_USAGE
        }
        #[cfg(not(feature = "tui"))]
        Ok(Command::Tui { .. }) => {
            eprintln!("This build of naTiVeFS-cli has no full-screen interface (headless mini build). Commands:\n");
            eprint!("{}", args::help());
            agent::EXIT_USAGE
        }
        Err(e) => {
            eprintln!("naTiVeFS-cli: {e}");
            // an agent that asked for JSON reads stdout: give it the error there too
            if argv.iter().any(|a| a == "--json") {
                println!("{}", serde_json::json!({ "status": "usage_error", "error": e }));
            }
            agent::EXIT_USAGE
        }
    };
    std::process::exit(code);
}

/// Which parts this build has, shown after the version (empty for the normal build).
fn build_flavour() -> &'static str {
    if !cfg!(feature = "tui") {
        " (headless mini: no interface)"
    } else if !cfg!(feature = "desktop") {
        " (headless)"
    } else {
        ""
    }
}
