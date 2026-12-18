//! The tray's settings, in `<config dir>/claude-codex-sessions/settings.json` (`%APPDATA%` on Windows,
//! `~/Library/Application Support` on macOS). They are the GNOME extension's GSettings keys, less those of GNOME's
//! top bar. The hook reads one of them (`auto_resume`), so they live in core. Starting with the system is not one of
//! them: the registry (Windows) or the LaunchAgent (macOS) is where that is kept, so the installer's choice holds.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::session::{write_atomic, Agent};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// sessions that haven't run a turn since they started
    pub show_idle: bool,
    /// sessions whose last turn has ended
    pub show_done: bool,
    /// blink the icon while a session needs you
    pub pulse_waiting: bool,
    /// the 5h and weekly bars of each account in the icon
    pub show_limits: bool,
    /// what a waiting session asks, under it in the flyout
    pub show_messages: bool,
    /// say when a limit resets as a time of day (the time left on hover), rather than the other way round
    pub reset_clock: bool,
    /// equal shares the weekly bar is marked into, 1 to 7 (7: a day each)
    pub weekly_sections: u32,
    /// seconds between sweeps for dead sessions, Monitor scripts and background shells
    pub refresh_interval: u32,
    /// seconds between checks of the limits of Codex accounts with a working session
    pub limits_interval: u32,
    /// check the limits of every account with a session on a timer
    pub limits_auto_check: bool,
    pub limits_check_minutes: u32,
    /// resume a session stopped by its usage limit when the limit resets
    pub auto_resume: bool,
    /// account keys (see [`account_key`]) in the order they are shown; the others come after, alphabetically
    pub account_order: Vec<String>,
    /// display names, by account key
    pub account_names: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            show_idle: false,
            show_done: true,
            pulse_waiting: true,
            show_limits: true,
            show_messages: true,
            reset_clock: false,
            weekly_sections: 7,
            refresh_interval: 10,
            limits_interval: 120,
            limits_auto_check: false,
            limits_check_minutes: 15,
            auto_resume: false,
            account_order: Vec::new(),
            account_names: BTreeMap::new(),
        }
    }
}

/// The key an account's name and position are saved under: the account id for Claude (as the GNOME extension, whose
/// keys predate Codex), `codex:<id>` for Codex.
pub fn account_key(agent: Agent, account: &str) -> String {
    match agent {
        Agent::Claude => account.to_string(),
        Agent::Codex => format!("codex:{account}"),
    }
}

/// `SESSIONS_CONFIG_DIR`, else `<config dir>/claude-codex-sessions`.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SESSIONS_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("claude-codex-sessions")
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

impl Settings {
    /// The settings in a file; the defaults for what it doesn't have, or when it is missing or broken.
    pub fn load_from(path: &Path) -> Settings {
        fs::read(path).ok().and_then(|b| serde_json::from_slice::<Settings>(&b).ok()).unwrap_or_default().clamped()
    }

    pub fn load() -> Settings {
        Settings::load_from(&settings_path())
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(path, (serde_json::to_string_pretty(self)? + "\n").as_bytes())
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&settings_path())
    }

    /// Each number within its range (the GSettings schema's).
    pub fn clamped(mut self) -> Settings {
        self.weekly_sections = self.weekly_sections.clamp(1, 7);
        self.refresh_interval = self.refresh_interval.clamp(1, 300);
        self.limits_interval = self.limits_interval.clamp(60, 3600);
        self.limits_check_minutes = self.limits_check_minutes.clamp(5, 1440);
        self
    }

    pub fn account_name(&self, agent: Agent, account: &str) -> String {
        match self.account_names.get(&account_key(agent, account)) {
            Some(name) if !name.trim().is_empty() => name.trim().to_string(),
            _ => account.to_string(),
        }
    }

    /// Where an account goes: its place in the saved order, else after them.
    pub fn rank(&self, agent: Agent, account: &str) -> usize {
        let key = account_key(agent, account);
        self.account_order.iter().position(|k| *k == key).unwrap_or(self.account_order.len())
    }

    /// Moves an account one place up (`-1`) or down (`1`) among its agent's `accounts`, shown in the current order.
    /// The saved order then lists them all.
    pub fn move_account(&mut self, agent: Agent, accounts: &[String], account: &str, by: i32) {
        let keys: Vec<String> = accounts.iter().map(|a| account_key(agent, a)).collect();
        let Some(from) = keys.iter().position(|k| *k == account_key(agent, account)) else {
            return;
        };
        let to = from as i64 + by as i64;
        if to < 0 || to as usize >= keys.len() {
            return;
        }
        let mut keys = keys;
        keys.swap(from, to as usize);
        // the other agent's keep their places; this agent's go in their new order
        self.account_order.retain(|k| !keys.contains(k));
        self.account_order.extend(keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_for_what_is_missing_and_ranges_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert_eq!(Settings::load_from(&path), Settings::default());
        fs::write(&path, r#"{"show_idle": true, "weekly_sections": 40, "unknown": 1}"#).unwrap();
        let s = Settings::load_from(&path);
        assert!(s.show_idle && s.show_done);
        assert_eq!(s.weekly_sections, 7);
        fs::write(&path, "{").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());

        let mut s = Settings::default();
        s.account_names.insert("codex:work".into(), "Company".into());
        s.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), s);
        assert_eq!(s.account_name(Agent::Codex, "work"), "Company");
        assert_eq!(s.account_name(Agent::Claude, "work"), "work");
    }

    #[test]
    fn orders_accounts() {
        let mut s = Settings { account_order: vec!["codex:a".into(), "work".into()], ..Default::default() };
        assert_eq!(s.rank(Agent::Claude, "work"), 1);
        assert_eq!(s.rank(Agent::Claude, "personal"), 2);
        let shown = ["work".to_string(), "personal".to_string()];
        s.move_account(Agent::Claude, &shown, "personal", -1);
        assert_eq!(s.account_order, ["codex:a", "personal", "work"]);
        s.move_account(Agent::Claude, &shown, "work", -1); // already first in `shown`: nothing to do
        assert_eq!(s.account_order, ["codex:a", "personal", "work"]);
    }
}
