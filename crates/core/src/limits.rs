//! Usage limits: each account's windows (5h, weekly, …) as % used and when they reset, in
//! `limits/<agent>-<account>.json`, the GNOME extension's layout. Claude Code tells them to its status line only
//! ([`from_status_line`]); they can also be asked of Anthropic ([`from_oauth_usage`], what `/usage` shows) and of
//! `codex app-server` ([`from_codex`]).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{write_atomic, Agent, State};

pub const FIVE_HOURS: u32 = 300;
pub const WEEK: u32 = 7 * 1440;
/// Limits older than this say how old they are (Claude's stop updating with its sessions).
pub const STALE: u64 = 15 * 60;

/// A window as written: % used, and when it resets (seconds since the epoch; none when unknown).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub minutes: u32,
    pub used: f64,
    #[serde(default)]
    pub resets_at: Option<u64>,
}

/// One `limits/<agent>-<account>.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LimitsFile {
    pub agent: Agent,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub updated: u64,
    pub windows: Vec<Window>,
    /// the status line's note of the last session state it recorded the limits for (see [`status_line_record`])
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub seen: String,
}

pub fn limits_dir(dir: &Path) -> PathBuf {
    dir.join("limits")
}

pub fn limits_path(dir: &Path, agent: Agent, account: &str) -> PathBuf {
    limits_dir(dir).join(format!("{}-{account}.json", agent.name()))
}

pub fn read(dir: &Path, agent: Agent, account: &str) -> Option<LimitsFile> {
    serde_json::from_slice(&fs::read(limits_path(dir, agent, account)).ok()?).ok()
}

/// Writes an account's limits. `keep_seen`: keep the status line's note, or it records its own, older values over
/// these the next time it runs.
pub fn store(dir: &Path, agent: Agent, account: &str, windows: Vec<Window>, updated: u64, keep_seen: bool) -> io::Result<()> {
    let seen = if keep_seen { read(dir, agent, account).map(|l| l.seen).unwrap_or_default() } else { String::new() };
    store_file(dir, &LimitsFile { agent, account: account.into(), updated, windows, seen })
}

pub fn store_file(dir: &Path, file: &LimitsFile) -> io::Result<()> {
    fs::create_dir_all(limits_dir(dir))?;
    write_atomic(&limits_path(dir, file.agent, &file.account), &serde_json::to_vec(file)?)
}

/// A window as shown: the share left (0 to 1), and when it resets (0 once that has passed: it then starts again
/// with nothing used).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub minutes: u32,
    pub left: f64,
    pub resets_at: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccountLimits {
    pub updated: u64,
    /// shortest window first
    pub windows: Vec<Shown>,
}

impl AccountLimits {
    /// Whether a window is used up.
    pub fn out(&self) -> bool {
        self.windows.iter().any(|w| w.left <= 0.0)
    }

    /// The shortest and the longest window (5h, weekly): the two the tray icon shows.
    pub fn ends(&self) -> Vec<Shown> {
        match self.windows.as_slice() {
            [] => vec![],
            [one] => vec![*one],
            [first, .., last] => vec![*first, *last],
        }
    }
}

pub fn shown(file: &LimitsFile, now: u64) -> AccountLimits {
    let mut windows: Vec<Shown> = file
        .windows
        .iter()
        .filter(|w| w.minutes > 0 && w.used.is_finite())
        .map(|w| {
            let reset = w.resets_at.is_some_and(|t| t > 0 && t <= now);
            Shown {
                minutes: w.minutes,
                left: if reset { 1.0 } else { (1.0 - w.used / 100.0).clamp(0.0, 1.0) },
                resets_at: if reset { 0 } else { w.resets_at.unwrap_or(0) },
            }
        })
        .collect();
    windows.sort_by_key(|w| w.minutes);
    AccountLimits { updated: file.updated, windows }
}

/// Every account's limits, by agent and account. Files that don't parse or hold no window are skipped.
pub fn read_all(dir: &Path, now: u64) -> BTreeMap<(Agent, String), AccountLimits> {
    let mut all = BTreeMap::new();
    let Ok(entries) = fs::read_dir(limits_dir(dir)) else {
        return all;
    };
    for path in entries.filter_map(Result::ok).map(|e| e.path()) {
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Some(file) = fs::read(&path).ok().and_then(|b| serde_json::from_slice::<LimitsFile>(&b).ok()) else {
            continue;
        };
        let limits = shown(&file, now);
        if !limits.windows.is_empty() {
            let account = if file.account.is_empty() { "default".into() } else { file.account };
            all.insert((file.agent, account), limits);
        }
    }
    all
}

/// A window's name: 5h, Daily, Weekly, Monthly, else its length.
pub fn window_name(minutes: u32) -> String {
    match minutes {
        300 => "5h".into(),
        1440 => "Daily".into(),
        WEEK => "Weekly".into(),
        43200 => "Monthly".into(),
        m if m % 1440 != 0 => format!("{}h", (m as f64 / 60.0).round()),
        m => format!("{}d", m / 1440),
    }
}

/// How much is left, for its colour: plenty, 20 % or less, none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Low,
    Out,
}

pub fn level(left: f64) -> Level {
    if left <= 0.0 {
        Level::Out
    } else if left <= 0.2 {
        Level::Low
    } else {
        Level::Ok
    }
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}

/// A reset time: seconds since the epoch, or an ISO 8601 time such as `2026-11-29T23:50:00.817180+00:00`.
fn epoch(v: &Value) -> Option<u64> {
    if let Some(n) = v.as_f64() {
        // milliseconds, from a client that sends them
        let n = if n > 1e11 { n / 1000.0 } else { n };
        return (n > 0.0).then_some(n as u64);
    }
    let text = v.as_str()?;
    let time = chrono::DateTime::parse_from_rfc3339(text)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(&format!("{text}Z")))
        .ok()?;
    u64::try_from(time.timestamp()).ok()
}

fn window(minutes: u32, used: Option<f64>, resets: &Value) -> Option<Window> {
    Some(Window { minutes, used: used?, resets_at: epoch(resets) })
}

/// From the JSON Claude Code gives its status line: `rate_limits.five_hour` / `seven_day`, each with
/// `used_percentage` and `resets_at`. Only Pro and Max subscribers get them, after a session's first response.
pub fn from_status_line(input: &Value) -> Vec<Window> {
    let limits = &input["rate_limits"];
    [("five_hour", FIVE_HOURS), ("seven_day", WEEK)]
        .into_iter()
        .filter_map(|(key, minutes)| {
            let w = &limits[key];
            window(minutes, number(&w["used_percentage"]), &w["resets_at"])
        })
        .collect()
}

/// From Anthropic's answer to `GET /api/oauth/usage`: `five_hour` / `seven_day`, each with `utilization` (% used)
/// and `resets_at` (ISO time).
pub fn from_oauth_usage(reply: &Value) -> Vec<Window> {
    [("five_hour", FIVE_HOURS), ("seven_day", WEEK)]
        .into_iter()
        .filter_map(|(key, minutes)| {
            let w = &reply[key];
            window(minutes, number(&w["utilization"]), &w["resets_at"])
        })
        .collect()
}

/// From `codex app-server`'s answer to `account/rateLimits/read`: `result.rateLimits.primary` / `secondary`, each
/// with `windowDurationMins`, `usedPercent` and `resetsAt`. Codex's windows depend on the plan: 5h and weekly on
/// paid plans, one monthly window on the free plan.
pub fn from_codex(reply: &Value) -> Vec<Window> {
    let limits = &reply["result"]["rateLimits"];
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let w = &limits[key];
            let minutes = u32::try_from(w["windowDurationMins"].as_u64()?).ok().filter(|&m| m > 0)?;
            window(minutes, number(&w["usedPercent"]), &w["resetsAt"])
        })
        .collect()
}

/// What Claude's status line should record, as the `seen` note to write, or None to write nothing. Limits only
/// move while a session works: they are recorded then (when they changed, or every 5 minutes to say they are still
/// current), and once more after it stops, for what its last turn used. A session without a state file (the hook
/// isn't wired) records them every time, as there is no state to go by.
/// `state`: the session's state and when it changed, from its file.
pub fn status_line_record(
    session: &str,
    state: Option<(State, u64)>,
    current: Option<&LimitsFile>,
    windows: &[Window],
    now: u64,
) -> Option<String> {
    if windows.is_empty() {
        return None;
    }
    let seen = match state {
        Some((state, changed)) => format!("{session}:{}:{changed}", state.name()),
        None => format!("{session}::"),
    };
    let working = state.is_none_or(|(s, _)| s == State::Working);
    let stopped = !working && current.is_none_or(|c| c.seen != seen);
    if !working && !stopped {
        return None;
    }
    let changed = current.is_none_or(|c| c.windows != windows || now.saturating_sub(c.updated) >= 300);
    (stopped || changed).then_some(seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_each_source_says() {
        let line = json!({"rate_limits": {"five_hour": {"used_percentage": 42.5, "resets_at": 1_800_000_000},
                                          "seven_day": {"used_percentage": 10, "resets_at": 1_800_100_000}}});
        assert_eq!(
            from_status_line(&line),
            [
                Window { minutes: 300, used: 42.5, resets_at: Some(1_800_000_000) },
                Window { minutes: WEEK, used: 10.0, resets_at: Some(1_800_100_000) }
            ]
        );
        assert!(from_status_line(&json!({"session_id": "s"})).is_empty());

        let usage = json!({"five_hour": {"utilization": 3.0, "resets_at": "2026-11-29T23:50:00.817180+00:00"},
                           "seven_day": {"utilization": 51.0, "resets_at": null}, "seven_day_opus": null});
        let windows = from_oauth_usage(&usage);
        assert_eq!(windows[0].resets_at, Some(1_795_996_200));
        assert_eq!((windows[1].used, windows[1].resets_at), (51.0, None));

        let codex = json!({"id": 2, "result": {"rateLimits": {
            "primary": {"usedPercent": 7, "windowDurationMins": 300, "resetsAt": 1_800_000_000},
            "secondary": null}}});
        assert_eq!(from_codex(&codex), [Window { minutes: 300, used: 7.0, resets_at: Some(1_800_000_000) }]);
        assert!(from_codex(&json!({"error": {"message": "no"}})).is_empty());
    }

    #[test]
    fn a_window_past_its_reset_is_unused() {
        let file = LimitsFile {
            agent: Agent::Claude,
            account: "work".into(),
            updated: 100,
            windows: vec![
                Window { minutes: WEEK, used: 120.0, resets_at: Some(5000) },
                Window { minutes: 300, used: 90.0, resets_at: Some(500) },
            ],
            seen: String::new(),
        };
        let limits = shown(&file, 1000);
        assert_eq!(limits.windows[0], Shown { minutes: 300, left: 1.0, resets_at: 0 });
        assert_eq!(limits.windows[1], Shown { minutes: WEEK, left: 0.0, resets_at: 5000 });
        assert!(limits.out());
        assert_eq!(limits.ends().len(), 2);
    }

    #[test]
    fn stores_and_reads_back_keeping_the_status_lines_note() {
        let dir = tempfile::tempdir().unwrap();
        let w = vec![Window { minutes: 300, used: 50.0, resets_at: None }];
        store_file(dir.path(), &LimitsFile { agent: Agent::Claude, account: "work".into(), updated: 1, windows: w.clone(), seen: "s:done:5".into() }).unwrap();
        store(dir.path(), Agent::Claude, "work", w.clone(), 2, true).unwrap();
        assert_eq!(read(dir.path(), Agent::Claude, "work").unwrap().seen, "s:done:5");
        store(dir.path(), Agent::Codex, "default", w, 3, false).unwrap();
        let all = read_all(dir.path(), 10);
        assert_eq!(all.len(), 2);
        assert_eq!(all[&(Agent::Codex, "default".into())].windows[0].left, 0.5);
    }

    #[test]
    fn names_windows_and_levels() {
        assert_eq!(window_name(300), "5h");
        assert_eq!(window_name(WEEK), "Weekly");
        assert_eq!(window_name(43200), "Monthly");
        assert_eq!(window_name(120), "2h");
        assert_eq!(window_name(2880), "2d");
        assert_eq!(level(0.5), Level::Ok);
        assert_eq!(level(0.2), Level::Low);
        assert_eq!(level(0.0), Level::Out);
    }

    #[test]
    fn the_status_line_records_while_working_and_once_after() {
        let w = vec![Window { minutes: 300, used: 50.0, resets_at: None }];
        let file = |seen: &str, updated: u64, used: f64| LimitsFile {
            agent: Agent::Claude,
            account: "a".into(),
            updated,
            windows: vec![Window { minutes: 300, used, resets_at: None }],
            seen: seen.into(),
        };
        let working = Some((State::Working, 7));
        // working: when they changed, or are 5 minutes old
        assert!(status_line_record("s", working, None, &w, 1000).is_some());
        assert!(status_line_record("s", working, Some(&file("", 900, 40.0)), &w, 1000).is_some());
        assert!(status_line_record("s", working, Some(&file("", 900, 50.0)), &w, 1000).is_none());
        assert!(status_line_record("s", working, Some(&file("", 600, 50.0)), &w, 1000).is_some());
        // stopped: once
        let done = Some((State::Done, 9));
        let seen = status_line_record("s", done, Some(&file("s:working:7", 990, 50.0)), &w, 1000).unwrap();
        assert_eq!(seen, "s:done:9");
        assert!(status_line_record("s", done, Some(&file(&seen, 1000, 50.0)), &w, 1100).is_none());
        // no hook: every time it changes
        assert!(status_line_record("s", None, Some(&file("", 990, 40.0)), &w, 1000).is_some());
        // nothing to record
        assert!(status_line_record("s", working, None, &[], 1000).is_none());
    }
}
