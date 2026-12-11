//! Wiring the hook into the agents' configuration: the `hooks` of each Claude Code `settings.json` and Codex
//! `hooks.json`. Mirrors `install.sh` of the GNOME extension. Our entries are the ones whose command runs
//! `claude-codex-sessions-hook`, wherever it is installed, so wiring again replaces them and unwiring finds them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::session::Agent;

/// The hook's file name without `.exe`: what tells our entries from the others.
pub const HOOK: &str = "claude-codex-sessions-hook";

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

/// The command an agent runs: the hook by absolute path, since agents started from the Desktop app or an editor
/// don't have our install dir on `PATH`. Forward slashes, so a POSIX shell (Claude Code's Git Bash on Windows)
/// doesn't read the backslashes as escapes, and quoted only when it has a space.
pub fn hook_command(exe: &Path, agent: Agent) -> String {
    let path = exe.to_string_lossy();
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path).replace('\\', "/");
    let path = if path.contains(' ') { format!("\"{path}\"") } else { path };
    match agent {
        Agent::Claude => path,
        Agent::Codex => format!("{path} --agent codex"),
    }
}

fn is_ours(hook: &Value) -> bool {
    hook.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(HOOK))
}

/// Takes our entries out of a config's hooks, and the groups, events and `hooks` that this leaves empty. What was
/// empty before stays.
pub fn unwire(config: &mut Value) {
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

/// Wires the hook into a config for every event of the agent, replacing the entries it had.
pub fn wire(config: &mut Value, agent: Agent, command: &str) -> io::Result<()> {
    unwire(config);
    let hooks = config
        .as_object_mut()
        .ok_or_else(|| invalid("it is not a JSON object".into()))?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| invalid("its \"hooks\" is not an object".into()))?;
    for &(event, matcher, timeout) in events(agent) {
        let groups = hooks
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| invalid(format!("its hooks.{event} is not a list")))?;
        let mut group = Map::new();
        if let Some(matcher) = matcher {
            group.insert("matcher".into(), matcher.into());
        }
        group.insert("hooks".into(), json!([{"type": "command", "command": command, "timeout": timeout}]));
        groups.push(Value::Object(group));
    }
    Ok(())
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
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| invalid(format!("it is not valid JSON ({e})")))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e),
    };
    let mut after = before.clone();
    change(&mut after)?;
    if after == before {
        return Ok(false);
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&after)? + "\n")?;
    fs::rename(tmp, path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: &str = "C:/Users/a/AppData/Local/Programs/claude-codex-sessions/claude-codex-sessions-hook.exe";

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
        assert_eq!(hook_command(exe, Agent::Claude), CMD);
        assert_eq!(hook_command(exe, Agent::Codex), format!("{CMD} --agent codex"));
        let spaced = Path::new(r"\\?\C:\Users\Jo Ann\hook\claude-codex-sessions-hook.exe");
        assert_eq!(hook_command(spaced, Agent::Claude), "\"C:/Users/Jo Ann/hook/claude-codex-sessions-hook.exe\"");
    }

    #[test]
    fn wires_beside_other_hooks_and_again_without_duplicates() {
        let mut config = json!({
            "model": "opus",
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}]}
        });
        wire(&mut config, Agent::Claude, CMD).unwrap();
        // an older install somewhere else is replaced too
        wire(&mut config, Agent::Claude, "D:/old/claude-codex-sessions-hook.exe").unwrap();
        wire(&mut config, Agent::Claude, CMD).unwrap();

        assert_eq!(commands(&config, "Stop"), ["notify-send done", CMD]);
        assert_eq!(commands(&config, "SessionStart"), [CMD]);
        assert_eq!(config["hooks"]["StopFailure"][0]["matcher"], "rate_limit");
        assert_eq!(config["model"], "opus");
        // the user's keys keep their order
        assert_eq!(config.as_object().unwrap().keys().next().unwrap(), "model");
    }

    #[test]
    fn unwires_only_what_it_wired() {
        let mine = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}],
                                    "PreToolUse": []}});
        let mut config = mine.clone();
        wire(&mut config, Agent::Codex, &format!("{CMD} --agent codex")).unwrap();
        assert_eq!(commands(&config, "Interrupt"), [format!("{CMD} --agent codex")]);
        unwire(&mut config);
        assert_eq!(config, mine);

        let mut only_ours = json!({});
        wire(&mut only_ours, Agent::Claude, CMD).unwrap();
        unwire(&mut only_ours);
        assert_eq!(only_ours, json!({}));
    }

    #[test]
    fn refuses_a_config_of_another_shape() {
        assert!(wire(&mut json!([]), Agent::Claude, CMD).is_err());
        assert!(wire(&mut json!({"hooks": []}), Agent::Claude, CMD).is_err());
        assert!(wire(&mut json!({"hooks": {"Stop": {}}}), Agent::Claude, CMD).is_err());
    }

    #[test]
    fn edits_files_and_leaves_broken_ones_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert!(!edit_json(&file, |c| {
            unwire(c);
            Ok(())
        })
        .unwrap());
        assert!(!file.exists(), "unwiring a missing file creates nothing");

        assert!(edit_json(&file, |c| wire(c, Agent::Claude, CMD)).unwrap());
        assert!(!edit_json(&file, |c| wire(c, Agent::Claude, CMD)).unwrap(), "wiring again changes nothing");

        fs::write(&file, "{ \"hooks\": ").unwrap();
        assert!(edit_json(&file, |c| wire(c, Agent::Claude, CMD)).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ \"hooks\": ");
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
