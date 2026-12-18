//! `claude-codex-sessions-hook`: the console program Claude Code and Codex run, and what the installer runs. A
//! program of its own, not a mode of the tray app: the tray app has no console, and a hook starts on every Claude Code
//! event, so it has to start fast. It replaces the GNOME extension's `bin/` scripts, so it needs neither bash, jq nor
//! curl.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use serde_json::Value;
use sessions_core::account::{account_name, config_dir};
use sessions_core::hook::{handle, HookInput, Processes};
use sessions_core::limits;
use sessions_core::resume::{self, WAKE_MESSAGE};
use sessions_core::session::{load_sessions, now, session_path, state_dir, sweep_temporary, valid_id, Session};
use sessions_core::settings::{self, Settings};
use sessions_core::sweep::{is_codex_daemon, pick_client};
use sessions_core::wiring::{config_dirs, dir_agent, hooks_file, wire_dir, StatusLines};
use sessions_core::{Agent, State};
use sessions_platform::fetch;
use sessions_platform::process::{agent_ancestor, comparable, is_alive, ProcessId, Table};

const USAGE: &str = "\
claude-codex-sessions-hook: records what Claude Code and Codex sessions do, for the Claude & Codex Sessions tray app

  claude-codex-sessions-hook [--agent codex]          the hook: reads a hook event on stdin
  claude-codex-sessions-hook status-line              Claude Code's status line: records the usage limits
  claude-codex-sessions-hook resume-wait              Claude Code's StopFailure hook: wakes a session when its limit resets
  claude-codex-sessions-hook limits <config dir>...   asks for accounts' usage limits now
  claude-codex-sessions-hook plan <session> <claude|codex> <config dir> [auto]
                                                      plans a session's resume for when its limit resets
  claude-codex-sessions-hook install [config dir...]  wires the hooks into every ~/.claude* and ~/.codex* (or those given)
  claude-codex-sessions-hook uninstall [config dir...]
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("install") => wiring(rest, true),
        Some("uninstall") => wiring(rest, false),
        Some("status-line") => status_line(),
        Some("resume-wait") => resume_wait(),
        Some("limits") => limits(rest),
        Some("plan") => plan(rest),
        Some("--version" | "-V") => {
            println!("claude-codex-sessions-hook {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h" | "help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => hook(&args),
    }
}

fn stdin_json<T: serde::de::DeserializeOwned + Default>() -> (String, T) {
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let parsed = serde_json::from_str(&raw).unwrap_or_default();
    (raw, parsed)
}

/// The hook: one event on stdin, into the session's state file. It never fails the agent's turn.
fn hook(args: &[String]) -> ExitCode {
    let agent = match args.iter().position(|a| a == "--agent").and_then(|i| args.get(i + 1)) {
        Some(a) if a == "codex" => Agent::Codex,
        _ => Agent::Claude,
    };
    let (_, input): (_, HookInput) = stdin_json();
    let dir = state_dir();
    let _ = handle(&dir, agent, &input, |previous| processes(&dir, agent, &input, previous));

    // Codex reads the output of Stop and Interrupt as JSON: plain text or nothing is an invalid result
    if agent == Agent::Codex && matches!(input.hook_event_name.as_str(), "Stop" | "Interrupt") {
        println!("{{}}");
    }
    ExitCode::SUCCESS
}

/// The claude / codex process the hook runs under. Codex's TUI (since about 0.16x) runs its threads in a shared daemon,
/// `codex app-server --managed-daemon`, that outlives the terminals: the daemon is then the session's host, and its
/// process is the terminal's codex running the thread, when that can be told. (An editor's own `codex app-server`
/// is no daemon: it ends with the editor, so it stays the session's process.)
fn processes(dir: &Path, agent: Agent, input: &HookInput, previous: Option<&Session>) -> Processes {
    let Some(found) = agent_ancestor(|name, cmd| agent.is_process(name, cmd)) else {
        return Processes::default();
    };
    let mut found = Processes { pid: found.pid, pidstart: found.start, ..Default::default() };
    if agent != Agent::Codex {
        return found;
    }
    let Some(mut table) = Table::new() else {
        return found;
    };
    let args: Vec<String> = table.cmd(found.pid).into_iter().skip(1).collect();
    if !is_codex_daemon(&args) {
        return found;
    }
    found = Processes { pid: 0, pidstart: 0, host: found.pid, hoststart: found.pidstart };
    let home = comparable(&config_dir(Agent::Codex).unwrap_or_default());
    let cwd = comparable(Path::new(&input.cwd));
    let mine = previous.filter(|p| p.host > 0 && p.pid > 0).map(|p| p.pid);
    let taken: Vec<u32> = load_sessions(dir)
        .into_iter()
        .filter(|s| s.host > 0 && s.pid > 0 && s.session != input.session_id)
        .map(|s| s.pid)
        .collect();
    if let Some((pid, pidstart)) = pick_client(&table.codex_clients(), &home, &cwd, mine, &taken) {
        found.pid = pid;
        found.pidstart = pidstart;
    }
    found
}

/// Claude Code's status line: records the account's usage limits (`rate_limits`, which only the status line gets),
/// then runs the status line the account had before, if any, and prints its output.
fn status_line() -> ExitCode {
    let (raw, input): (_, Value) = stdin_json();
    let dir = state_dir();
    let config = config_dir(Agent::Claude).unwrap_or_default();
    let account = account_name(&config, Agent::Claude);
    let session = input["session_id"].as_str().unwrap_or("");
    let state = valid_id(session)
        .then(|| std::fs::read(session_path(&dir, session)).ok())
        .flatten()
        .and_then(|b| serde_json::from_slice::<Session>(&b).ok())
        .map(|s| (s.state, s.updated));
    let current = limits::read(&dir, Agent::Claude, &account);
    let windows = limits::from_status_line(&input);
    let time = now();
    if let Some(seen) = limits::status_line_record(session, state, current.as_ref(), &windows, time) {
        // Claude Code kills a status line still running when the next one starts: leftovers of killed runs go
        sweep_temporary(&limits::limits_dir(&dir));
        let file = limits::LimitsFile { agent: Agent::Claude, account, updated: time, windows, seen };
        let _ = limits::store_file(&dir, &file);
    }

    let lines = StatusLines::load(settings::config_dir().join("status-lines.json"));
    if let Some(previous) = lines.command(&config) {
        run_status_line(&previous, &raw);
    }
    ExitCode::SUCCESS
}

/// The shell Claude Code runs commands with: on Windows its Git Bash (`CLAUDE_CODE_GIT_BASH_PATH`, else bash where Git
/// puts it), else cmd.
fn shell() -> (PathBuf, &'static str) {
    if cfg!(not(windows)) {
        return ("sh".into(), "-c");
    }
    let mut candidates: Vec<PathBuf> = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from).into_iter().collect();
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(std::env::split_paths(&path).map(|d| d.join("bash.exe")));
    }
    for root in ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"].iter().filter_map(std::env::var_os) {
        let root = PathBuf::from(root);
        candidates.extend([root.join(r"Git\bin\bash.exe"), root.join(r"Programs\Git\bin\bash.exe")]);
    }
    // not WSL's bash, which runs in Linux
    let bash = candidates.into_iter().find(|p| p.is_file() && !p.to_string_lossy().to_lowercase().contains(r"\system32\"));
    match bash {
        Some(bash) => (bash, "-c"),
        None => ("cmd.exe".into(), "/C"),
    }
}

fn run_status_line(command: &str, input: &str) {
    let (shell, flag) = shell();
    let child = sessions_platform::command(shell).arg(flag).arg(command).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
    let Ok(mut child) = child else {
        return;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes());
    }
    if let Ok(out) = child.wait_with_output() {
        let _ = std::io::stdout().write_all(&out.stdout);
    }
}

/// Claude Code's StopFailure hook (rate_limit only, with asyncRewake): waits in the background while the session
/// stays stopped on its limit, and when its planned resume comes exits 2, which wakes the session with the message.
/// With Settings → Resume on, it plans the resume itself, so it works without the tray. It gives up when the session
/// does anything else or ends, and never holds up `claude -p`, which waits for its hooks.
fn resume_wait() -> ExitCode {
    let (_, input): (_, HookInput) = stdin_json();
    let session = input.session_id;
    if !valid_id(&session) {
        return ExitCode::SUCCESS;
    }
    let dir = state_dir();
    let Some(claude) = agent_ancestor(|name, cmd| Agent::Claude.is_process(name, cmd)) else {
        return ExitCode::SUCCESS;
    };
    let printing = Table::new().is_some_and(|mut t| t.cmd(claude.pid).iter().any(|a| a == "-p" || a == "--print"));
    if printing {
        return ExitCode::SUCCESS;
    }

    // the limit to wait on, as the hook records it for this same event
    let state = || -> Option<(State, u64)> {
        let s: Session = serde_json::from_slice(&std::fs::read(session_path(&dir, &session)).ok()?).ok()?;
        Some((s.state, s.updated))
    };
    let mut since = None;
    for _ in 0..10 {
        if let Some((State::Limited, updated)) = state() {
            since = Some(updated);
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let Some(since) = since else {
        return ExitCode::SUCCESS;
    };

    if Settings::load().auto_resume && resume::read_plan(&dir, &session).is_none_or(|p| p.made < since) {
        let config = config_dir(Agent::Claude).unwrap_or_default();
        let _ = plan_now(&dir, &session, Agent::Claude, &config, true);
    }

    loop {
        std::thread::sleep(Duration::from_secs(10));
        if state() != Some((State::Limited, since)) || !is_alive(ProcessId { pid: claude.pid, start: claude.start }) {
            return ExitCode::SUCCESS;
        }
        if resume::read_plan(&dir, &session).is_some_and(|p| p.is_planned() && p.at <= now()) {
            resume::remove_plan(&dir, &session);
            eprintln!("{WAKE_MESSAGE}");
            return ExitCode::from(2);
        }
    }
}

/// Plans a session's resume with fresh limits (the stored ones if they can't be had).
fn plan_now(dir: &Path, session: &str, agent: Agent, config: &Path, auto: bool) -> std::io::Result<resume::Plan> {
    let windows = fetch::refresh(dir, agent, config)
        .ok()
        .or_else(|| limits::read(dir, agent, &account_name(config, agent)).map(|l| l.windows))
        .unwrap_or_default();
    resume::plan(dir, session, &windows, auto, now())
}

/// Asks for the limits of each config dir given, and writes them. Says on stderr which failed and why
/// (`<account>: why`), and then fails.
fn limits(dirs: &[String]) -> ExitCode {
    if dirs.is_empty() {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    }
    let state = state_dir();
    let mut failed = false;
    for dir in dirs.iter().map(PathBuf::from) {
        let agent = dir_agent(&dir);
        let account = account_name(&dir, agent);
        match fetch::refresh(&state, agent, &dir) {
            Ok(windows) => {
                let shown: Vec<String> =
                    windows.iter().map(|w| format!("{} {:.0}% used", limits::window_name(w.minutes), w.used)).collect();
                println!("{} {account}: {}", agent.title(), shown.join(", "));
            }
            Err(why) => {
                eprintln!("{account}: {why}");
                failed = true;
            }
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn plan(args: &[String]) -> ExitCode {
    let (Some(session), Some(agent), Some(config)) = (args.first(), args.get(1).and_then(|a| Agent::from_name(a)), args.get(2)) else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    if !valid_id(session) {
        eprintln!("not a session id: {session}");
        return ExitCode::from(2);
    }
    let auto = args.get(3).is_some_and(|a| a == "auto");
    match plan_now(&state_dir(), session, agent, Path::new(config), auto) {
        Ok(p) => {
            println!("resumes at {} ({} from now)", sessions_core::view::clock(p.at, now()), sessions_core::view::age(p.at.saturating_sub(now())));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("the plan can't be saved: {e}");
            ExitCode::FAILURE
        }
    }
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

    let mut lines = StatusLines::load(settings::config_dir().join("status-lines.json"));
    let (mut failed, mut codex) = (false, false);
    for dir in dirs {
        let agent = dir_agent(&dir);
        let file = hooks_file(&dir, agent);
        if !dir.is_dir() {
            eprintln!("{}: no such directory", dir.display());
            failed = true;
            continue;
        }
        match wire_dir(&dir, &exe, install, &mut lines) {
            Ok(true) => println!("{} {}", if install { "wired into" } else { "unwired from" }, file.display()),
            Ok(false) => println!("unchanged: {}", file.display()),
            Err(e) => {
                eprintln!("{}: left as it is: {e}", file.display());
                failed = true;
            }
        }
        codex |= agent == Agent::Codex;
        // Codex loads hooks from both files of a layer, and warns when both have some ([hooks.state] is only its
        // record of which hooks are trusted)
        let toml = std::fs::read_to_string(dir.join("config.toml")).unwrap_or_default();
        if install && agent == Agent::Codex && toml.lines().any(|l| l.trim_start().starts_with("[[hooks.")) {
            println!("note: {} also declares hooks; Codex will warn that the layer has two hook sources", dir.join("config.toml").display());
        }
    }
    if let Err(e) = lines.save() {
        eprintln!("the status lines it replaced can't be kept: {e}");
        failed = true;
    }
    if install {
        println!("Sessions already running pick up the hooks when they are restarted.");
        if codex {
            println!("Codex runs a hook only once you trust it: start codex, type /hooks and trust these entries.");
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
