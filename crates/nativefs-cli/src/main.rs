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
mod links;
mod settings;
#[cfg(feature = "tui")]
mod tui;

use args::Command;

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match args::parse(argv.clone()) {
        Ok(Command::Help) => {
            print!("{}", args::HELP);
            0
        }
        Ok(Command::Version) => {
            println!("naTiVeFS-cli {}{}", env!("CARGO_PKG_VERSION"), build_flavour());
            0
        }
        Ok(Command::AiHelp) => {
            print!("{}", tvfs_core::ai_help::AI_AGENT_HELP);
            0
        }
        Ok(Command::Login { user, password_stdin }) => account::login(user, password_stdin),
        Ok(Command::Logout) => account::logout(),
        Ok(Command::Status { json }) => account::status(json),
        Ok(Command::Agent(a)) => agent::run(a),
        #[cfg(feature = "tui")]
        Ok(Command::Tui { theme, paths }) => tui::run(theme, paths),
        #[cfg(not(feature = "tui"))]
        Ok(Command::Tui { .. }) => {
            eprintln!("This build of naTiVeFS-cli has no full-screen interface (headless mini build). Commands:\n");
            eprint!("{}", args::HELP);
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
