//! Wiring the hook into the agents' configuration: the `hooks` of each Claude Code `settings.json` and Codex
//! `hooks.json`, and Claude Code's `statusLine`. Mirrors `install.sh` of the GNOME extension. Our entries are the
//! ones whose command runs `claude-codex-sessions-hook`, wherever it is installed, so wiring again replaces them and
//! unwiring finds them.
//!
//! Claude Code tells its usage limits to its status line only, so each Claude account gets ours
//! (`claude-codex-sessions-hook status-line`). A status line the account already had is kept in our own file,
//! `status-lines.json` (by config dir), not on our command line: no shell quoting to get right, whichever shell
//! Claude Code runs it with. Ours runs it and prints its output, and unwiring puts it back.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::session::{write_atomic, Agent};

/// The hook's file name without `.exe`: what tells our entries from the others.
pub const HOOK: &str = "claude-codex-sessions-hook";
/// Waits in the background (asyncRewake) for a usage limit to reset: a week at most, so 10 days.
const RESUME_TIMEOUT: u32 = 864_000;

/// The events each agent sends the hook: event, matcher, timeout in seconds.
fn events(agent: Agent) -> &'static [(&'static str, Option<&'static str>, u32)] {
    match agent {
        Agent::Claude => &[
            ("SessionStart", None, 10),
            ("UserPromptSubmit", None, 10),
            ("PostToolUse", None, 10),
            ("Notification", Some("permission_prompt|elicitation_dialog"), 10),
            ("Stop", None, 10),
            ("StopFailure", Some("rate_limit"), 10),
            ("SessionEnd", None, 10),
        ],
        // Codex allows SessionEnd and Interrupt 3 s at most
        Agent::Codex => &[
            ("SessionStart", None, 10),
            ("UserPromptSubmit", None, 10),
            ("PostToolUse", None, 10),
            ("PermissionRequest", None, 10),
            ("Stop", None, 10),
            ("Interrupt", None, 3),
            ("SessionEnd", None, 3),
        ],
    }
}

/// The hook by absolute path, since agents started from the Desktop app or an editor don't have our install dir on
/// `PATH`. Forward slashes, so a POSIX shell (Claude Code's Git Bash on Windows) doesn't read the backslashes as
/// escapes, and quoted only when it has a space (a quoted program is a string, not a command, to PowerShell).
pub fn exe_command(exe: &Path) -> String {
    let path = exe.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path).replace('\\', "/");
    if path.contains(' ') { format!("\"{path}\"") } else { path }
}

/// The commands wired into an agent's config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commands {
    /// the event hook
    pub hook: String,
    /// Claude's status line
    pub status_line: String,
    /// Claude's second StopFailure hook, which wakes a session when its limit resets
    pub resume: String,
}

impl Commands {
    pub fn new(exe: &Path, agent: Agent) -> Commands {
        let exe = exe_command(exe);
        Commands {
            hook: match agent {
                Agent::Claude => exe.clone(),
                Agent::Codex => format!("{exe} --agent codex"),
            },
            status_line: format!("{exe} status-line"),
            resume: format!("{exe} resume-wait"),
        }
    }
}

fn is_ours_command(command: &str) -> bool {
    command.contains(HOOK)
}

fn is_ours(hook: &Value) -> bool {
    hook.get("command").and_then(Value::as_str).is_some_and(is_ours_command)
}

/// Whether a config's status line is ours.
pub fn has_our_status_line(config: &Value) -> bool {
    config["statusLine"]["command"].as_str().is_some_and(is_ours_command)
}

/// Takes our entries out of a config's hooks, and the groups, events and `hooks` that this leaves empty (what was
/// empty before stays). Our status line gives way to `previous`, the one it replaced, if any.
pub fn unwire(config: &mut Value, previous: Option<Value>) {
    if has_our_status_line(config) {
        if let Some(c) = config.as_object_mut() {
            match previous {
                Some(previous) => c.insert("statusLine".into(), previous),
                None => c.remove("statusLine"),
            };
        }
    }
    let Some(events) = config.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    let had_events = !events.is_empty();
    events.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else {
            return true;
        };
        let before = groups.len();
        groups.retain_mut(|group| {
            let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = hooks.len();
            hooks.retain(|h| !is_ours(h));
            !hooks.is_empty() || hooks.len() == before
        });
        !groups.is_empty() || groups.len() == before
    });
    if had_events && events.is_empty() {
        config.as_object_mut().map(|c| c.remove("hooks"));
    }
}

fn invalid(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn group(matcher: Option<&str>, hook: Value) -> Value {
    let mut group = Map::new();
    if let Some(matcher) = matcher {
        group.insert("matcher".into(), matcher.into());
    }
    group.insert("hooks".into(), json!([hook]));
    Value::Object(group)
}

/// Wires the hook into a config for every event of the agent, replacing the entries it had. For Claude, also the
/// resume hook and the status line. Returns the status line ours replaced, which the caller keeps (see
/// [`StatusLines`]); None when there was none, or it was ours already.
pub fn wire(config: &mut Value, agent: Agent, commands: &Commands) -> io::Result<Option<Value>> {
    let object = config.as_object_mut().ok_or_else(|| invalid("it is not a JSON object".into()))?;
    if object.get("hooks").is_some_and(|h| !h.is_object()) {
        return Err(invalid("its \"hooks\" is not an object".into()));
    }
    if let Some((event, _)) = object
        .get("hooks")
        .and_then(Value::as_object)
        .and_then(|h| h.iter().find(|(_, groups)| !groups.is_array()))
    {
        return Err(invalid(format!("its hooks.{event} is not a list")));
    }
    let replaced = match agent {
        Agent::Claude if !has_our_status_line(config) => config.get("statusLine").cloned(),
        _ => None,
    };
    // our status line stays where it is (it keeps its fields), with our current command
    let ours = has_our_status_line(config).then(|| config["statusLine"].clone());
    unwire(config, None);
    let object = config.as_object_mut().expect("checked above");
    let hooks = object.entry("hooks").or_insert_with(|| json!({})).as_object_mut().expect("checked above");
    for &(event, matcher, timeout) in events(agent) {
        let groups = hooks.entry(event).or_insert_with(|| json!([])).as_array_mut().expect("checked above");
        groups.push(group(matcher, json!({"type": "command", "command": commands.hook, "timeout": timeout})));
    }
    if agent == Agent::Claude {
        let groups = hooks.entry("StopFailure").or_insert_with(|| json!([])).as_array_mut().expect("checked above");
        groups.push(group(
            Some("rate_limit"),
            json!({"type": "command", "command": commands.resume, "timeout": RESUME_TIMEOUT, "asyncRewake": true}),
        ));
        let mut line = ours.or_else(|| replaced.clone()).filter(Value::is_object).unwrap_or_else(|| json!({}));
        line["type"] = "command".into();
        line["command"] = commands.status_line.clone().into();
        object.insert("statusLine".into(), line);
    }
    Ok(replaced)
}

/// The agent a config dir belongs to: `.codex` and `.codex-*` are Codex homes, anything else a Claude config dir.
pub fn dir_agent(dir: &Path) -> Agent {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name == ".codex" || name.starts_with(".codex-") { Agent::Codex } else { Agent::Claude }
}

/// The file that holds an agent's hooks in its config dir.
pub fn hooks_file(dir: &Path, agent: Agent) -> PathBuf {
    dir.join(match agent {
        Agent::Claude => "settings.json",
        Agent::Codex => "hooks.json",
    })
}

/// Every `.claude`, `.claude-*`, `.codex` and `.codex-*` directory in `home`, sorted.
pub fn config_dirs(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(home) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            ["claude", "codex"].iter().any(|agent| {
                let rest = name.strip_prefix('.').and_then(|n| n.strip_prefix(agent));
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
        })
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs
}

/// Applies `change` to a JSON file (a missing one reads as `{}`) and writes it back, atomically, if that changed
/// it. A file that doesn't parse is left alone: it may be the user's, half edited. Returns whether it wrote.
pub fn edit_json(path: &Path, change: impl FnOnce(&mut Value) -> io::Result<()>) -> io::Result<bool> {
    let before = match fs::read(path) {
        // a UTF-8 BOM, as Notepad and PowerShell's Out-File write
        Ok(bytes) => serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
            .map_err(|e| invalid(format!("it is not valid JSON ({e})")))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e),
    };
    let mut after = before.clone();
    change(&mut after)?;
    if after == before {
        return Ok(false);
    }
    write_atomic(path, (serde_json::to_string_pretty(&after)? + "\n").as_bytes())?;
    Ok(true)
}

/// The status lines ours replaced, by Claude config dir: `status-lines.json` in our config dir.
#[derive(Debug, Default)]
pub struct StatusLines {
    path: PathBuf,
    lines: BTreeMap<String, Value>,
}

/// A config dir as a key: its canonical path where it exists, so `C:\Users\a\.claude` and `c:/users/a/.claude/`
/// are one; on Windows, case doesn't matter.
pub fn dir_key(dir: &Path) -> String {
    let path = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let key = path.to_string_lossy();
    let key = key.strip_prefix(r"\\?\").unwrap_or(&key).trim_end_matches(['/', '\\']).to_string();
    if cfg!(windows) { key.to_lowercase() } else { key }
}

impl StatusLines {
    pub fn load(path: PathBuf) -> StatusLines {
        let lines = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        StatusLines { path, lines }
    }

    pub fn get(&self, dir: &Path) -> Option<&Value> {
        self.lines.get(&dir_key(dir))
    }

    /// The command of the status line ours replaced in this config dir.
    pub fn command(&self, dir: &Path) -> Option<String> {
        Some(self.get(dir)?["command"].as_str()?.to_string()).filter(|c| !c.trim().is_empty())
    }

    pub fn set(&mut self, dir: &Path, line: Value) {
        self.lines.insert(dir_key(dir), line);
    }

    pub fn remove(&mut self, dir: &Path) -> Option<Value> {
        self.lines.remove(&dir_key(dir))
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&self.path, (serde_json::to_string_pretty(&self.lines)? + "\n").as_bytes())
    }
}

/// Wires the hook into (or out of) a config dir: its hooks file, and the status line store. Returns whether the
/// file changed.
pub fn wire_dir(dir: &Path, exe: &Path, install: bool, lines: &mut StatusLines) -> io::Result<bool> {
    let agent = dir_agent(dir);
    let file = hooks_file(dir, agent);
    if install {
        let commands = Commands::new(exe, agent);
        let mut replaced = None;
        let changed = edit_json(&file, |config| {
            replaced = wire(config, agent, &commands)?;
            Ok(())
        })?;
        if let Some(line) = replaced {
            lines.set(dir, line);
        }
        Ok(changed)
    } else {
        let previous = lines.get(dir).cloned();
        let changed = edit_json(&file, |config| {
            unwire(config, previous);
            Ok(())
        })?;
        lines.remove(dir);
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "C:/Users/a/AppData/Local/Programs/claude-codex-sessions/claude-codex-sessions-hook.exe";

    fn claude() -> Commands {
        Commands::new(Path::new(EXE), Agent::Claude)
    }

    fn commands(config: &Value, event: &str) -> Vec<String> {
        config["hooks"][event]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|g| g["hooks"].as_array().into_iter().flatten())
            .map(|h| h["command"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[test]
    fn writes_the_command_for_each_shell() {
        let exe = Path::new(r"C:\Users\a\AppData\Local\Programs\claude-codex-sessions\claude-codex-sessions-hook.exe");
        let c = Commands::new(exe, Agent::Claude);
        assert_eq!(c.hook, EXE);
        assert_eq!(c.status_line, format!("{EXE} status-line"));
        assert_eq!(c.resume, format!("{EXE} resume-wait"));
        assert_eq!(Commands::new(exe, Agent::Codex).hook, format!("{EXE} --agent codex"));
        let spaced = Path::new(r"\\?\C:\Users\Jo Ann\hook\claude-codex-sessions-hook.exe");
        assert_eq!(exe_command(spaced), "\"C:/Users/Jo Ann/hook/claude-codex-sessions-hook.exe\"");
    }

    #[test]
    fn wires_beside_other_hooks_and_again_without_duplicates() {
        let mut config = json!({
            "model": "opus",
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}]}
        });
        wire(&mut config, Agent::Claude, &claude()).unwrap();
        // an older install somewhere else is replaced too
        wire(&mut config, Agent::Claude, &Commands::new(Path::new("D:/old/claude-codex-sessions-hook.exe"), Agent::Claude)).unwrap();
        wire(&mut config, Agent::Claude, &claude()).unwrap();

        assert_eq!(commands(&config, "Stop"), ["notify-send done", EXE]);
        assert_eq!(commands(&config, "SessionStart"), [EXE]);
        assert_eq!(commands(&config, "StopFailure"), [EXE.to_string(), format!("{EXE} resume-wait")]);
        assert_eq!(config["hooks"]["StopFailure"][1]["hooks"][0]["asyncRewake"], true);
        assert_eq!(config["hooks"]["StopFailure"][0]["matcher"], "rate_limit");
        assert_eq!(config["statusLine"]["command"], format!("{EXE} status-line"));
        assert_eq!(config["model"], "opus");
        // the user's keys keep their order
        assert_eq!(config.as_object().unwrap().keys().next().unwrap(), "model");
    }

    #[test]
    fn keeps_the_status_line_it_replaces_and_puts_it_back() {
        let line = json!({"type": "command", "command": "~/bin/my-line --short", "padding": 1});
        let mut config = json!({"statusLine": line});
        let replaced = wire(&mut config, Agent::Claude, &claude()).unwrap();
        assert_eq!(replaced, Some(line.clone()));
        assert_eq!(config["statusLine"]["padding"], 1);
        // wiring again replaces nothing more
        assert_eq!(wire(&mut config, Agent::Claude, &claude()).unwrap(), None);
        unwire(&mut config, replaced);
        assert_eq!(config, json!({"statusLine": line}));

        // none before: none after
        let mut config = json!({});
        assert_eq!(wire(&mut config, Agent::Claude, &claude()).unwrap(), None);
        unwire(&mut config, None);
        assert_eq!(config, json!({}));
    }

    #[test]
    fn unwires_only_what_it_wired() {
        let mine = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}],
                                    "PreToolUse": []}});
        let mut config = mine.clone();
        let codex = Commands::new(Path::new(EXE), Agent::Codex);
        wire(&mut config, Agent::Codex, &codex).unwrap();
        assert_eq!(commands(&config, "Interrupt"), [format!("{EXE} --agent codex")]);
        assert!(config.get("statusLine").is_none(), "Codex has no status line of ours");
        unwire(&mut config, None);
        assert_eq!(config, mine);
    }

    #[test]
    fn refuses_a_config_of_another_shape() {
        assert!(wire(&mut json!([]), Agent::Claude, &claude()).is_err());
        assert!(wire(&mut json!({"hooks": []}), Agent::Claude, &claude()).is_err());
        let mut odd = json!({"hooks": {"Stop": {}}});
        assert!(wire(&mut odd, Agent::Claude, &claude()).is_err());
        assert_eq!(odd, json!({"hooks": {"Stop": {}}}), "left as it was");
    }

    #[test]
    fn edits_files_and_leaves_broken_ones_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert!(!edit_json(&file, |c| {
            unwire(c, None);
            Ok(())
        })
        .unwrap());
        assert!(!file.exists(), "unwiring a missing file creates nothing");

        assert!(edit_json(&file, |c| wire(c, Agent::Claude, &claude()).map(drop)).unwrap());
        assert!(!edit_json(&file, |c| wire(c, Agent::Claude, &claude()).map(drop)).unwrap(), "wiring again changes nothing");

        fs::write(&file, "{ \"hooks\": ").unwrap();
        assert!(edit_json(&file, |c| wire(c, Agent::Claude, &claude()).map(drop)).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ \"hooks\": ");

        fs::write(&file, "\u{feff}{\"model\": \"opus\"}").unwrap();
        assert!(edit_json(&file, |c| wire(c, Agent::Claude, &claude()).map(drop)).unwrap());
    }

    #[test]
    fn wires_dirs_and_restores_their_status_lines() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude-work");
        fs::create_dir(&dir).unwrap();
        let before = "{\"statusLine\": {\"type\": \"command\", \"command\": \"echo hi\"}}";
        fs::write(dir.join("settings.json"), before).unwrap();
        let store = home.path().join("cfg").join("status-lines.json");

        let mut lines = StatusLines::load(store.clone());
        assert!(wire_dir(&dir, Path::new(EXE), true, &mut lines).unwrap());
        lines.save().unwrap();
        let lines = StatusLines::load(store.clone());
        assert_eq!(lines.command(&dir).as_deref(), Some("echo hi"));

        // installing again (an update) keeps what it had kept
        let mut lines = StatusLines::load(store.clone());
        wire_dir(&dir, Path::new(EXE), true, &mut lines).unwrap();
        assert_eq!(lines.command(&dir).as_deref(), Some("echo hi"));

        assert!(wire_dir(&dir, Path::new(EXE), false, &mut lines).unwrap());
        let after: Value = serde_json::from_slice(&fs::read(dir.join("settings.json")).unwrap()).unwrap();
        assert_eq!(after, serde_json::from_str::<Value>(before).unwrap());
        assert!(lines.get(&dir).is_none());
    }

    #[test]
    fn finds_the_config_dirs() {
        let home = tempfile::tempdir().unwrap();
        for d in [".claude", ".claude-work", ".codex-lab", ".claudette", ".config", "claude"] {
            fs::create_dir(home.path().join(d)).unwrap();
        }
        fs::write(home.path().join(".claude.json"), "{}").unwrap();
        let found: Vec<_> = config_dirs(home.path()).iter().map(|d| d.file_name().unwrap().to_owned()).collect();
        assert_eq!(found, [".claude", ".claude-work", ".codex-lab"]);
        assert_eq!(dir_agent(Path::new("/h/.codex-lab")), Agent::Codex);
        assert_eq!(dir_agent(Path::new("/h/.claude-work")), Agent::Claude);
    }
}
