//! Asking for an account's usage limits on demand, the ports of the GNOME extension's `bin/claude-limits` and
//! `bin/codex-limits`. Claude: what `/usage` shows (`GET api.anthropic.com/api/oauth/usage`), with the login Claude
//! Code keeps. Codex: `account/rateLimits/read` of `codex app-server`, which needs no session or terminal. Errors are
//! one line saying why, for a notification.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{json, Value};
use sessions_core::account::account_name;
use sessions_core::limits::{self, Window};
use sessions_core::session::now;
use sessions_core::Agent;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const TIMEOUT: Duration = Duration::from_secs(20);

/// The login Claude Code keeps for a config dir: its access token and when it expires (ms since the epoch).
pub fn claude_login(config: &Path) -> Result<(String, u64), String> {
    let text = std::fs::read(config.join(".credentials.json"))
        .ok()
        .or_else(|| crate::os::keychain_credentials(config).map(String::into_bytes))
        .ok_or("not signed in to a Claude subscription")?;
    let creds: Value = serde_json::from_slice(&text).map_err(|_| "its login file can't be read")?;
    let oauth = &creds["claudeAiOauth"];
    let token = oauth["accessToken"].as_str().filter(|t| !t.is_empty()).ok_or("not signed in to a Claude subscription")?;
    let expires = oauth["expiresAt"].as_f64().unwrap_or(0.0) as u64;
    Ok((token.to_string(), expires))
}

/// A Claude account's limits, from Anthropic. A login whose token has expired is skipped: Claude Code renews it the
/// next time a session runs, and renewing it here could race with that.
pub fn claude_limits(config: &Path) -> Result<Vec<Window>, String> {
    let (token, expires) = claude_login(config)?;
    if expires <= now() * 1000 {
        return Err("its login has expired; Claude Code renews it when a session runs".into());
    }
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).http_status_as_error(false).build().into();
    let mut reply = agent
        .get(USAGE_URL)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call()
        .map_err(|e| format!("network error ({e})"))?;
    let status = reply.status().as_u16();
    let body = reply.body_mut().read_to_string().map_err(|e| format!("network error ({e})"))?;
    match status {
        200 => {}
        401 | 403 => return Err(format!("Anthropic refused its login (HTTP {status}); sign in again in Claude Code")),
        429 => return Err("Anthropic asks to wait before asking again (HTTP 429)".into()),
        _ => return Err(format!("Anthropic answered HTTP {status}")),
    }
    let reply: Value = serde_json::from_str(&body).map_err(|_| "Anthropic's answer can't be read")?;
    let windows = limits::from_oauth_usage(&reply);
    if windows.is_empty() {
        return Err("no limits in Anthropic's answer".into());
    }
    Ok(windows)
}

/// Where a program installed by npm, nvm, Homebrew or a native installer is: on `PATH`, else where those put it. A tray
/// started at login rarely has an nvm prefix on its `PATH`, and on Windows npm installs `<name>.cmd`, which
/// `Command::new("<name>")` doesn't find.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let names: Vec<String> =
        if cfg!(windows) { ["exe", "cmd", "bat"].iter().map(|x| format!("{name}.{x}")).collect() } else { vec![name.to_string()] };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(appdata) = dirs::data_dir().filter(|_| cfg!(windows)) {
        dirs.push(appdata.join("npm"));
    }
    if let Some(home) = dirs::home_dir() {
        dirs.extend([".local/bin", ".npm-global/bin", ".bun/bin", ".volta/bin"].map(|d| home.join(d)));
        let mut nvm: Vec<PathBuf> = std::fs::read_dir(home.join(".nvm/versions/node"))
            .map(|e| e.filter_map(Result::ok).map(|e| e.path().join("bin")).collect())
            .unwrap_or_default();
        nvm.sort();
        dirs.extend(nvm.into_iter().rev());
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

/// A Codex account's limits, from `codex app-server` run with its Codex home.
pub fn codex_limits(home: &Path) -> Result<Vec<Window>, String> {
    let codex = find_program("codex").ok_or("the codex command was not found")?;
    let mut command = crate::os::command(&codex);
    // npm's codex.cmd and codex.js need node, usually next to them
    if let (Some(dir), Some(path)) = (codex.parent(), std::env::var_os("PATH")) {
        let mut paths = vec![dir.to_path_buf()];
        paths.extend(std::env::split_paths(&path));
        if let Ok(joined) = std::env::join_paths(paths) {
            command.env("PATH", joined);
        }
    }
    let mut child = command
        .arg("app-server")
        .env("CODEX_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("codex can't be started ({e})"))?;
    let mut stdin = child.stdin.take().expect("piped");
    let stdout = child.stdout.take().expect("piped");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let requests = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
               "params": {"clientInfo": {"name": "claude-codex-sessions", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"jsonrpc": "2.0", "method": "initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "account/rateLimits/read"}),
    ];
    let sent = requests.iter().try_for_each(|r| writeln!(stdin, "{r}"));
    let deadline = std::time::Instant::now() + TIMEOUT;
    let mut reply = None;
    while sent.is_ok() {
        let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        match rx.recv_timeout(left) {
            Ok(line) => {
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if message["id"] == 2 {
                    reply = Some(message);
                    break;
                }
            }
            Err(_) => break,
        }
    }
    // the end of its input ends it; npm's shims (cmd, node) pass that on, where a kill would stop the shim only
    drop(stdin);
    for _ in 0..20 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();

    let reply = reply.ok_or("codex didn't answer")?;
    if let Some(error) = reply["error"]["message"].as_str() {
        return Err(format!("codex says: {error}"));
    }
    let windows = limits::from_codex(&reply);
    if windows.is_empty() {
        return Err("no limits in Codex's answer".into());
    }
    Ok(windows)
}

/// Asks for an account's limits and writes them to the state dir. Returns them, or why it couldn't.
pub fn refresh(state: &Path, agent: Agent, config: &Path) -> Result<Vec<Window>, String> {
    let windows = match agent {
        Agent::Claude => claude_limits(config)?,
        Agent::Codex => codex_limits(config)?,
    };
    let account = account_name(config, agent);
    // keep the status line's note, or it records its own, older values over these
    limits::store(state, agent, &account, windows.clone(), now(), agent == Agent::Claude)
        .map_err(|e| format!("the limits can't be saved ({e})"))?;
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_claudes_login() {
        let dir = tempfile::tempdir().unwrap();
        assert!(claude_login(dir.path()).is_err());
        std::fs::write(dir.path().join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":1}}"#).unwrap();
        assert_eq!(claude_login(dir.path()).unwrap(), ("t".into(), 1));
        // expired: not sent anywhere
        assert!(claude_limits(dir.path()).unwrap_err().contains("expired"));
    }
}
