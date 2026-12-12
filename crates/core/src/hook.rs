//! What a Claude Code / Codex hook event does to a session's state file. Mirrors `bin/claude-status-hook`
//! of the GNOME extension.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::account::{account_name, config_dir};
use crate::session::{session_path, Agent, Session, State};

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
    pub transcript_path: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Transition {
    Set(State),
    /// the session ended: delete its file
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
    let entry: serde_json::Value = serde_json::from_slice(line).ok()?;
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

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Apply one hook event to the state directory. `process` finds the claude / codex process the hook runs under, as
/// its pid and start time; it is asked only when the event changes the session's file.
pub fn handle(
    dir: &Path,
    agent: Agent,
    input: &HookInput,
    process: impl FnOnce() -> Option<(u32, u64)>,
) -> io::Result<()> {
    if input.session_id.is_empty() {
        return Ok(());
    }
    let path = session_path(dir, &input.session_id);
    let previous: Option<Session> = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());

    let limited = agent == Agent::Claude
        && input.hook_event_name == "Stop"
        && !input.transcript_path.is_empty()
        && wound_down(Path::new(&input.transcript_path));
    let state = match transition(agent, &input.hook_event_name, &input.error, previous.as_ref().map(|s| s.state), limited) {
        Transition::Ignore => return Ok(()),
        Transition::Remove => {
            let _ = fs::remove_file(&path);
            return Ok(());
        }
        Transition::Set(state) => state,
    };

    fs::create_dir_all(dir)?;
    let config = config_dir(agent).unwrap_or_default();
    let (pid, pidstart) = process().unwrap_or((0, 0));
    let updated = now();
    let session = Session {
        session: input.session_id.clone(),
        agent,
        account: account_name(&config, agent),
        state,
        project: Path::new(&input.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string(),
        cwd: input.cwd.clone(),
        // only a waiting session says what it asks
        message: if state == State::Waiting { input.message.clone() } else { String::new() },
        pid,
        pidstart,
        updated,
        started: previous.map_or(updated, |s| s.started),
    };
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&session)?)?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{load_sessions, worst_state};

    fn input(session: &str, event: &str) -> HookInput {
        HookInput {
            session_id: session.into(),
            hook_event_name: event.into(),
            cwd: "C:/work/app".into(),
            ..Default::default()
        }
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
            stop.transcript_path = transcript(dir.path(), lines);
            handle(dir.path(), Agent::Claude, &stop, || None).unwrap();
            let want = if limited { State::Limited } else { State::Done };
            assert_eq!(load_sessions(dir.path())[0].state, want, "{lines:?}");
        }
        // Codex's Stop, and a transcript that isn't there
        let mut stop = input("s1", "Stop");
        stop.transcript_path = transcript(dir.path(), &[PROMPT, &wrap]);
        handle(dir.path(), Agent::Codex, &stop, || None).unwrap();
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
        handle(dir.path(), Agent::Claude, &input("s1", "PreToolUse"), || panic!("no process to find")).unwrap();
        assert!(load_sessions(dir.path()).is_empty());
    }

    #[test]
    fn a_session_lives_from_start_to_end() {
        let dir = tempfile::tempdir().unwrap();
        handle(dir.path(), Agent::Claude, &input("s1", "UserPromptSubmit"), || Some((42, 1000))).unwrap();
        handle(dir.path(), Agent::Claude, &input("s2", "Stop"), || None).unwrap();
        let sessions = load_sessions(dir.path());
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].state, State::Working);
        assert_eq!(sessions[0].project, "app");
        assert_eq!((sessions[0].pid, sessions[0].pidstart), (42, 1000));
        assert_eq!((sessions[1].pid, sessions[1].pidstart), (0, 0));
        assert_eq!(worst_state(&sessions), Some(State::Working));

        handle(dir.path(), Agent::Claude, &input("s1", "SessionEnd"), || panic!("no process to find")).unwrap();
        assert_eq!(load_sessions(dir.path()).len(), 1);
    }
}
