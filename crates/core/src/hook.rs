//! What a Claude Code / Codex hook event does to a session's state file. Mirrors `bin/claude-status-hook` of the
//! GNOME extension.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::account::{account_name, config_dir};
use crate::session::{now, remove_session, session_path, valid_id, write_atomic, Agent, Session, State};

/// The fields of the hook's JSON input that matter here.
#[derive(Debug, Default, Deserialize)]
pub struct HookInput {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub hook_event_name: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub transcript_path: Option<String>,
    /// Codex's PermissionRequest: the tool it wants to run, and its input
    #[serde(default)]
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Transition {
    Set(State),
    /// the session ended: delete its files
    Remove,
    Ignore,
}

/// `wound_down`: Claude Code wound the turn down on a usage limit (see [`wound_down`]); asked of Stop only.
pub fn transition(agent: Agent, event: &str, error: &str, current: Option<State>, wound_down: bool) -> Transition {
    use Transition::*;
    match (agent, event) {
        (_, "SessionStart") => Set(State::Idle),
        (_, "UserPromptSubmit") => Set(State::Working),
        // a tool ran, so any permission prompt was answered; nothing to write when already working
        (_, "PostToolUse") if current == Some(State::Working) => Ignore,
        (_, "PostToolUse") => Set(State::Working),
        // a turn Claude Code winds down as a usage limit nears or is reached ends with Stop, not StopFailure
        (Agent::Claude, "Stop") if wound_down => Set(State::Limited),
        (_, "Stop") => Set(State::Done),
        // the turn died on an API error; only a usage limit gets its own state
        (Agent::Claude, "StopFailure") if error == "rate_limit" => Set(State::Limited),
        (Agent::Claude, "Notification") | (Agent::Codex, "PermissionRequest") => Set(State::Waiting),
        (Agent::Codex, "Interrupt") => Set(State::Idle),
        (_, "SessionEnd") => Remove,
        _ => Ignore,
    }
}

/// Whether Claude Code wound the turn that just ended down on a usage limit: it then adds a meta user message with
/// `usageLimitNote` `near_limit` (limit approaching, checkpoint now) or `wrap_up` (limit reached, grace window) to
/// the transcript, or `release` when the limit was lifted after all. The last note since the user's prompt counts.
/// The transcript is read from its end, in growing chunks: it can be tens of MB.
pub fn wound_down(transcript: &Path) -> bool {
    let Ok(mut file) = File::open(transcript) else {
        return false;
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return false;
    };
    let mut size = 256 * 1024;
    loop {
        let start = len.saturating_sub(size);
        let mut chunk = Vec::new();
        if file.seek(SeekFrom::Start(start)).is_err() || (&mut file).take(len - start).read_to_end(&mut chunk).is_err() {
            return false;
        }
        // a chunk that doesn't start the file starts mid-line: leave that line to the next, bigger chunk
        let mut lines: Vec<&[u8]> = chunk.split(|&b| b == b'\n').collect();
        if start > 0 {
            lines.remove(0);
        }
        for line in lines.into_iter().rev() {
            if let Some(note) = turn_note(line) {
                return matches!(note, Some("near_limit" | "wrap_up"));
            }
        }
        if start == 0 {
            return false;
        }
        size *= 4;
    }
}

/// What one transcript line says of the turn, read backwards: Some(note) for a usage-limit note, Some(None) for the
/// user's prompt (the turn starts there, with no note since), None for anything else.
fn turn_note(line: &[u8]) -> Option<Option<&'static str>> {
    // most lines are the assistant's and tools': parse only the user's
    if !line.windows(6).any(|w| w == b"\"user\"") {
        return None;
    }
    let entry: Value = serde_json::from_slice(line).ok()?;
    if entry["type"] != "user" {
        return None;
    }
    if let Some(note) = entry["usageLimitNote"].as_str() {
        return Some(match note {
            "near_limit" => Some("near_limit"),
            "wrap_up" => Some("wrap_up"),
            _ => None,
        });
    }
    let content = &entry["message"]["content"];
    let prompt = entry["isMeta"] != true
        && entry["isCompactSummary"] != true
        && (content.is_string() || content.as_array().is_some_and(|c| c.iter().any(|p| p["type"] == "text")));
    prompt.then_some(None)
}

/// What a waiting session asks: Claude's notification text, or what Codex wants to run (the tool's description, else
/// its name and command), on one line of at most 200 characters.
pub fn waiting_message(agent: Agent, input: &HookInput) -> String {
    let text = match agent {
        Agent::Claude => input.message.clone(),
        Agent::Codex => match input.tool_input["description"].as_str() {
            Some(description) if !description.is_empty() => description.to_string(),
            _ => {
                let command = match &input.tool_input["command"] {
                    Value::Array(parts) => {
                        parts.iter().map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_string)).collect::<Vec<_>>().join(" ")
                    }
                    Value::String(s) => s.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                format!("{}: {command}", input.tool_name)
            }
        },
    };
    text.lines().next().unwrap_or("").chars().take(200).collect()
}

/// The processes a hook event is recorded with: the session's own (claude, the terminal's codex) and, for a Codex
/// thread run by the shared Codex daemon, the daemon as its host. A zero pid is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Processes {
    pub pid: u32,
    pub pidstart: u64,
    pub host: u32,
    pub hoststart: u64,
}

/// Apply one hook event to the state directory. `processes` finds the processes the hook runs under, given the
/// session's file as it was; it is asked only when the event changes that file.
pub fn handle(
    dir: &Path,
    agent: Agent,
    input: &HookInput,
    processes: impl FnOnce(Option<&Session>) -> Processes,
) -> io::Result<()> {
    if !valid_id(&input.session_id) {
        return Ok(());
    }
    // Codex's own background threads (the memories agent, in $CODEX_HOME/memories) keep no transcript and never send
    // Stop or SessionEnd: not shown
    let transcript = input.transcript_path.as_deref().unwrap_or("");
    if agent == Agent::Codex && transcript.is_empty() {
        return Ok(());
    }
    let path = session_path(dir, &input.session_id);
    let previous: Option<Session> = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());

    let limited = agent == Agent::Claude
        && input.hook_event_name == "Stop"
        && !transcript.is_empty()
        && wound_down(Path::new(transcript));
    let state = match transition(agent, &input.hook_event_name, &input.error, previous.as_ref().map(|s| s.state), limited) {
        Transition::Ignore => return Ok(()),
        Transition::Remove => {
            remove_session(dir, &input.session_id);
            return Ok(());
        }
        Transition::Set(state) => state,
    };

    fs::create_dir_all(dir)?;
    let config = config_dir(agent).unwrap_or_default();
    let found = processes(previous.as_ref());
    let updated = now();
    let session = Session {
        session: input.session_id.clone(),
        agent,
        account: account_name(&config, agent),
        state,
        project: project(&input.cwd),
        cwd: input.cwd.clone(),
        // only a waiting session says what it asks
        message: if state == State::Waiting { waiting_message(agent, input) } else { String::new() },
        pid: found.pid,
        pidstart: found.pidstart,
        host: found.host,
        hoststart: if found.host > 0 { found.hoststart } else { 0 },
        updated,
        started: previous.map_or(updated, |s| s.started),
        muted: false,
    };
    write_atomic(&path, &serde_json::to_vec(&session)?)
}

/// The project a session works on: its directory's name. Either slash separates, whatever the OS: a Windows path can
/// reach a hook built for another one (tests, Wine).
pub fn project(cwd: &str) -> String {
    let name = cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("");
    if name.is_empty() || name.ends_with(':') { "unknown".into() } else { name.into() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{is_muted, load_sessions, set_muted, worst_state};
    use serde_json::json;

    fn input(session: &str, event: &str) -> HookInput {
        HookInput {
            session_id: session.into(),
            hook_event_name: event.into(),
            cwd: "C:/work/app".into(),
            transcript_path: Some("C:/t.jsonl".into()),
            ..Default::default()
        }
    }

    fn at(pid: u32, pidstart: u64) -> Processes {
        Processes { pid, pidstart, ..Default::default() }
    }

    #[test]
    fn only_a_rate_limit_failure_is_a_limit() {
        assert_eq!(transition(Agent::Claude, "StopFailure", "rate_limit", None, false), Transition::Set(State::Limited));
        assert_eq!(transition(Agent::Claude, "StopFailure", "overloaded", None, false), Transition::Ignore);
        assert_eq!(transition(Agent::Codex, "StopFailure", "rate_limit", None, false), Transition::Ignore);
    }

    fn transcript(dir: &Path, lines: &[&str]) -> String {
        let path = dir.join("t.jsonl");
        fs::write(&path, lines.join("\n") + "\n").unwrap();
        path.to_string_lossy().into_owned()
    }

    const PROMPT: &str = r#"{"type":"user","message":{"role":"user","content":"do it"}}"#;
    const TOOL: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"ok"}]}}"#;
    const REPLY: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#;
    fn note(kind: &str) -> String {
        format!(r#"{{"type":"user","isMeta":true,"usageLimitNote":"{kind}","message":{{"role":"user","content":"[note]"}}}}"#)
    }

    #[test]
    fn a_turn_wound_down_on_a_limit_is_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        let (wrap, near, release) = (note("wrap_up"), note("near_limit"), note("release"));
        let cases: [(&[&str], bool); 6] = [
            (&[PROMPT, TOOL, &wrap, TOOL, REPLY], true),
            (&[PROMPT, &near, REPLY], true),
            (&[PROMPT, &wrap, &release, REPLY], false),
            // a note from an earlier turn
            (&[PROMPT, &wrap, REPLY, PROMPT, TOOL, REPLY], false),
            (&[PROMPT, TOOL, REPLY], false),
            (&[], false),
        ];
        for (lines, limited) in cases {
            let mut stop = input("s1", "Stop");
            stop.transcript_path = Some(transcript(dir.path(), lines));
            handle(dir.path(), Agent::Claude, &stop, |_| Processes::default()).unwrap();
            let want = if limited { State::Limited } else { State::Done };
            assert_eq!(load_sessions(dir.path())[0].state, want, "{lines:?}");
        }
        // Codex's Stop, and a transcript that isn't there
        let mut stop = input("s1", "Stop");
        stop.transcript_path = Some(transcript(dir.path(), &[PROMPT, &wrap]));
        handle(dir.path(), Agent::Codex, &stop, |_| Processes::default()).unwrap();
        assert_eq!(load_sessions(dir.path())[0].state, State::Done);
        assert!(!wound_down(&dir.path().join("missing.jsonl")));
    }

    #[test]
    fn a_long_transcript_is_read_back_far_enough() {
        let dir = tempfile::tempdir().unwrap();
        let wrap = note("wrap_up");
        let mut lines = vec![PROMPT, wrap.as_str()];
        lines.extend(std::iter::repeat_n(TOOL, 20_000));
        lines.push(REPLY);
        assert!(wound_down(Path::new(&transcript(dir.path(), &lines))));
    }

    #[test]
    fn a_tool_use_while_working_writes_nothing() {
        assert_eq!(transition(Agent::Claude, "PostToolUse", "", Some(State::Working), false), Transition::Ignore);
        assert_eq!(transition(Agent::Claude, "PostToolUse", "", Some(State::Waiting), false), Transition::Set(State::Working));
    }

    #[test]
    fn an_ignored_event_looks_for_no_process() {
        let dir = tempfile::tempdir().unwrap();
        handle(dir.path(), Agent::Claude, &input("s1", "PreToolUse"), |_| panic!("no process to find")).unwrap();
        assert!(load_sessions(dir.path()).is_empty());
    }

    #[test]
    fn a_session_lives_from_start_to_end() {
        let dir = tempfile::tempdir().unwrap();
        handle(dir.path(), Agent::Claude, &input("s1", "UserPromptSubmit"), |_| at(42, 1000)).unwrap();
        handle(dir.path(), Agent::Claude, &input("s2", "Stop"), |_| Processes::default()).unwrap();
        let sessions = load_sessions(dir.path());
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].state, State::Working);
        assert_eq!(sessions[0].project, "app");
        assert_eq!((sessions[0].pid, sessions[0].pidstart), (42, 1000));
        assert_eq!((sessions[1].pid, sessions[1].pidstart), (0, 0));
        assert_eq!(worst_state(&sessions), Some(State::Working));

        // its end takes its mute and its resume plan with it
        set_muted(dir.path(), "s1", true).unwrap();
        fs::create_dir_all(dir.path().join("resume")).unwrap();
        fs::write(crate::resume::plan_path(dir.path(), "s1"), "{}").unwrap();
        handle(dir.path(), Agent::Claude, &input("s1", "SessionEnd"), |_| panic!("no process to find")).unwrap();
        assert_eq!(load_sessions(dir.path()).len(), 1);
        assert!(!is_muted(dir.path(), "s1"));
        assert!(!crate::resume::plan_path(dir.path(), "s1").exists());
    }

    #[test]
    fn codex_threads_without_a_transcript_are_not_shown() {
        let dir = tempfile::tempdir().unwrap();
        let mut start = input("m1", "SessionStart");
        start.transcript_path = None;
        handle(dir.path(), Agent::Codex, &start, |_| panic!("no process to find")).unwrap();
        start.transcript_path = Some(String::new());
        handle(dir.path(), Agent::Codex, &start, |_| panic!("no process to find")).unwrap();
        assert!(load_sessions(dir.path()).is_empty());
        // Claude Code's SessionStart may come before its transcript exists
        start.transcript_path = None;
        handle(dir.path(), Agent::Claude, &start, |_| Processes::default()).unwrap();
        assert_eq!(load_sessions(dir.path()).len(), 1);
    }

    #[test]
    fn records_the_codex_daemon_as_host() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = Processes { pid: 0, pidstart: 0, host: 7, hoststart: 70 };
        handle(dir.path(), Agent::Codex, &input("c1", "UserPromptSubmit"), |_| daemon).unwrap();
        let s = &load_sessions(dir.path())[0];
        assert_eq!((s.pid, s.host, s.hoststart), (0, 7, 70));
        // the next event sees what the last one found
        handle(dir.path(), Agent::Codex, &input("c1", "Stop"), |previous| {
            assert_eq!(previous.map(|p| p.host), Some(7));
            Processes { pid: 9, pidstart: 90, ..daemon }
        })
        .unwrap();
        assert_eq!(load_sessions(dir.path())[0].pid, 9);
    }

    #[test]
    fn says_what_a_waiting_session_asks() {
        let mut claude = input("s", "Notification");
        claude.message = "Claude needs your permission to use Bash\nsecond line".into();
        assert_eq!(waiting_message(Agent::Claude, &claude), "Claude needs your permission to use Bash");

        let mut codex = input("s", "PermissionRequest");
        codex.tool_name = "shell".into();
        codex.tool_input = json!({"command": ["cargo", "test"]});
        assert_eq!(waiting_message(Agent::Codex, &codex), "shell: cargo test");
        codex.tool_input = json!({"command": "rm -rf target", "description": "Clean the build"});
        assert_eq!(waiting_message(Agent::Codex, &codex), "Clean the build");
        codex.tool_input = json!({"command": "x".repeat(300)});
        assert_eq!(waiting_message(Agent::Codex, &codex).chars().count(), 200);

        let dir = tempfile::tempdir().unwrap();
        codex.tool_input = json!({"command": ["ls"]});
        handle(dir.path(), Agent::Codex, &codex, |_| Processes::default()).unwrap();
        assert_eq!(load_sessions(dir.path())[0].message, "shell: ls");
    }

    #[test]
    fn refuses_ids_that_would_write_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("state");
        handle(&inner, Agent::Claude, &input("../escaped", "UserPromptSubmit"), |_| panic!()).unwrap();
        assert!(!dir.path().join("escaped.json").exists());
    }

    #[test]
    fn names_the_project_after_its_directory() {
        assert_eq!(project("C:/work/app"), "app");
        assert_eq!(project(r"C:\Users\a\code\api\"), "api");
        assert_eq!(project("/home/a/site"), "site");
        assert_eq!(project(""), "unknown");
        assert_eq!(project("C:\\"), "unknown");
    }
}
