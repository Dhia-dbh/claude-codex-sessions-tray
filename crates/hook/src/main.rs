//! `claude-codex-sessions-hook [--agent codex]`: reads the hook's JSON from stdin and updates the session's state
//! file. A console program of its own, not a mode of the tray app: the tray app has no console, and a hook starts on
//! every Claude Code event, so it has to start fast.
//!
//! `claude-codex-sessions-hook install|uninstall [config dir...]` wires the hook into (or out of) the given config
//! dirs, by default every `.claude*` and `.codex*` one in the home directory. The installer runs it.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use sessions_core::hook::{handle, HookInput};
use sessions_core::session::state_dir;
use sessions_core::wiring::{config_dirs, dir_agent, edit_json, hook_command, hooks_file, unwire, wire};
use sessions_core::Agent;
use sessions_platform::process::agent_ancestor;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("install") => return wiring(&args[1..], true),
        Some("uninstall") => return wiring(&args[1..], false),
        _ => {}
    }
    let agent = match args.iter().position(|a| a == "--agent").and_then(|i| args.get(i + 1)) {
        Some(a) if a == "codex" => Agent::Codex,
        _ => Agent::Claude,
    };

    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let input: HookInput = serde_json::from_str(&raw).unwrap_or_default();

    // a hook must never fail the agent's turn
    let _ = handle(&state_dir(), agent, &input, || {
        agent_ancestor(|name, cmd| agent.is_process(name, cmd)).map(|p| (p.pid, p.start))
    });

    // Codex reads the output of Stop and Interrupt as JSON: plain text or nothing is an invalid result
    if agent == Agent::Codex && matches!(input.hook_event_name.as_str(), "Stop" | "Interrupt") {
        println!("{{}}");
    }
    ExitCode::SUCCESS
}

/// Wires this program into (`install`) or out of each config dir. Says what it changed, and fails when a file
/// couldn't be changed (one that isn't valid JSON is left as it is).
fn wiring(dirs: &[String], install: bool) -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("can't tell where this program is: {e}");
            return ExitCode::FAILURE;
        }
    };
    let dirs: Vec<PathBuf> = if dirs.is_empty() {
        dirs::home_dir().map(|home| config_dirs(&home)).unwrap_or_default()
    } else {
        dirs.iter().map(PathBuf::from).collect()
    };
    if dirs.is_empty() {
        println!("no Claude Code or Codex config dir found (~/.claude*, ~/.codex*)");
    }

    let (mut failed, mut codex) = (false, false);
    for dir in dirs {
        let agent = dir_agent(&dir);
        let file = hooks_file(&dir, agent);
        let command = hook_command(&exe, agent);
        let changed = edit_json(&file, |config| {
            if install {
                wire(config, agent, &command)
            } else {
                unwire(config);
                Ok(())
            }
        });
        match changed {
            Ok(true) => println!("{} {}", if install { "wired into" } else { "unwired from" }, file.display()),
            Ok(false) => println!("unchanged: {}", file.display()),
            Err(e) => {
                eprintln!("{}: left as it is: {e}", file.display());
                failed = true;
            }
        }
        codex |= agent == Agent::Codex;
    }
    if install && codex {
        println!("Codex runs a hook only once you trust it: start codex, type /hooks and trust these entries.");
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
