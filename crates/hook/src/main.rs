//! `claude-codex-sessions-hook [--agent codex]`: reads the hook's JSON from stdin and updates the session's state
//! file. A console program of its own, not a mode of the tray app: the tray app has no console, and a hook starts on
//! every Claude Code event, so it has to start fast.

use std::io::Read;
use std::process::ExitCode;

use sessions_core::hook::{handle, HookInput};
use sessions_core::session::state_dir;
use sessions_core::Agent;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut agent = Agent::Claude;
    while let Some(arg) = args.next() {
        if arg == "--agent" && args.next().as_deref() == Some("codex") {
            agent = Agent::Codex;
        }
    }

    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let input: HookInput = serde_json::from_str(&raw).unwrap_or_default();

    // a hook must never fail the agent's turn
    let _ = handle(&state_dir(), agent, &input);

    // Codex reads the output of Stop and Interrupt as JSON: plain text or nothing is an invalid result
    if agent == Agent::Codex && matches!(input.hook_event_name.as_str(), "Stop" | "Interrupt") {
        println!("{{}}");
    }
    ExitCode::SUCCESS
}
