//! Resuming a session stopped by its usage limit once the limit resets. Its resume is planned in
//! `resume/<session id>.json`: when (`at`, 0 once cancelled), when that was decided (`made`, to tell a plan the
//! session has moved on from), and whether the setting planned it (`auto`) rather than the alarm button. The
//! GNOME extension's layout.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::limits::Window;
use crate::session::{write_atomic, Session, State};

/// Seconds a limited session's own hook (`resume-wait`) has to plan its resume, before the tray does.
pub const PLAN_GRACE: u64 = 30;
/// And to wake the session once the time comes, before the tray types `continue` instead.
pub const WAKE_GRACE: u64 = 60;
/// When no window resets later: try again in half an hour.
pub const FALLBACK: u64 = 30 * 60;
/// What the hook wakes a Claude session with.
pub const WAKE_MESSAGE: &str =
    "The usage limit that stopped this session has reset. Carry on with the task you were doing when it stopped.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub at: u64,
    #[serde(default)]
    pub made: u64,
    #[serde(default)]
    pub auto: bool,
}

impl Plan {
    pub fn is_planned(&self) -> bool {
        self.at > 0
    }
}

pub fn resume_dir(dir: &Path) -> PathBuf {
    dir.join("resume")
}

pub fn plan_path(dir: &Path, session: &str) -> PathBuf {
    resume_dir(dir).join(format!("{session}.json"))
}

/// When to resume: a minute after the window that stopped the session resets. That is the most used window that
/// resets later (the latest of them, if several are as full). None when no window resets later.
pub fn resume_at(windows: &[Window], now: u64) -> Option<u64> {
    let later: Vec<&Window> = windows.iter().filter(|w| w.resets_at.unwrap_or(0) > now).collect();
    let top = later.iter().map(|w| w.used).fold(f64::NEG_INFINITY, f64::max);
    later.iter().filter(|w| w.used == top).filter_map(|w| w.resets_at).max().map(|t| t + 60)
}

pub fn write_plan(dir: &Path, session: &str, plan: &Plan) -> io::Result<()> {
    fs::create_dir_all(resume_dir(dir))?;
    write_atomic(&plan_path(dir, session), &serde_json::to_vec(plan)?)
}

/// Plans a session's resume from its account's limits (as fresh as the caller could get them).
pub fn plan(dir: &Path, session: &str, windows: &[Window], auto: bool, now: u64) -> io::Result<Plan> {
    let plan = Plan { at: resume_at(windows, now).unwrap_or(now + FALLBACK), made: now, auto };
    write_plan(dir, session, &plan)?;
    Ok(plan)
}

/// Cancelled rather than removed, so auto-resume leaves the session be until its next limit.
pub fn cancel(dir: &Path, session: &str, now: u64) -> io::Result<()> {
    write_plan(dir, session, &Plan { at: 0, made: now, auto: false })
}

pub fn read_plan(dir: &Path, session: &str) -> Option<Plan> {
    serde_json::from_slice(&fs::read(plan_path(dir, session)).ok()?).ok()
}

pub fn remove_plan(dir: &Path, session: &str) {
    let _ = fs::remove_file(plan_path(dir, session));
}

/// Every plan, by session.
pub fn read_plans(dir: &Path) -> BTreeMap<String, Plan> {
    let Ok(entries) = fs::read_dir(resume_dir(dir)) else {
        return BTreeMap::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.strip_suffix(".json")?.to_string();
            let plan = serde_json::from_slice(&fs::read(e.path()).ok()?).ok()?;
            Some((name, plan))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// the session is gone, or did something else since: its plan goes
    Drop(String),
    /// auto-resume: plan this limited session's resume
    Plan(String),
    /// its time came and no hook wakes it: type `continue` into its terminal
    Wake(String),
}

/// What the tray does with the plans on each sweep. `auto`: Settings → Resume sessions when their limit resets.
/// `hook_waits`: whether the session's own `resume-wait` hook waits under its process, to wake it. `auto_planned`
/// remembers, per session, the limit (its `updated`) auto-resume already planned for, so it plans once per limit.
pub fn actions(
    sessions: &[Session],
    plans: &BTreeMap<String, Plan>,
    auto: bool,
    now: u64,
    auto_planned: &mut HashMap<String, u64>,
    hook_waits: impl Fn(&Session) -> bool,
) -> Vec<Action> {
    let mut actions = Vec::new();
    for (id, plan) in plans {
        let gone = match sessions.iter().find(|s| &s.session == id) {
            None => true,
            Some(s) => plan.made < s.updated && s.state != State::Limited,
        };
        if gone {
            actions.push(Action::Drop(id.clone()));
        }
    }
    auto_planned.retain(|id, _| sessions.iter().any(|s| &s.session == id));
    for s in sessions {
        let plan = plans.get(&s.session).filter(|_| !actions.contains(&Action::Drop(s.session.clone())));
        if auto && s.state == State::Limited && plan.is_none_or(|p| p.made < s.updated) {
            if now.saturating_sub(s.updated) >= PLAN_GRACE && auto_planned.get(&s.session) != Some(&s.updated) {
                auto_planned.insert(s.session.clone(), s.updated);
                actions.push(Action::Plan(s.session.clone()));
            }
        } else if let Some(p) = plan {
            if p.is_planned() && p.at <= now && !s.state.is_busy() && (!hook_waits(s) || now - p.at > WAKE_GRACE) {
                actions.push(Action::Wake(s.session.clone()));
            }
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Agent;

    fn w(minutes: u32, used: f64, resets_at: u64) -> Window {
        Window { minutes, used, resets_at: Some(resets_at) }
    }

    #[test]
    fn plans_for_the_window_that_stopped_it() {
        // the weekly window is the fuller one
        assert_eq!(resume_at(&[w(300, 40.0, 2000), w(10080, 100.0, 9000)], 1000), Some(9060));
        // as full: the later
        assert_eq!(resume_at(&[w(300, 100.0, 2000), w(10080, 100.0, 9000)], 1000), Some(9060));
        // a window that already reset doesn't count
        assert_eq!(resume_at(&[w(300, 100.0, 500), w(10080, 20.0, 9000)], 1000), Some(9060));
        assert_eq!(resume_at(&[w(300, 100.0, 500)], 1000), None);
        assert_eq!(resume_at(&[Window { minutes: 300, used: 100.0, resets_at: None }], 1000), None);
    }

    #[test]
    fn writes_cancels_and_reads_plans() {
        let dir = tempfile::tempdir().unwrap();
        let p = plan(dir.path(), "s1", &[], true, 1000).unwrap();
        assert_eq!(p, Plan { at: 1000 + FALLBACK, made: 1000, auto: true });
        cancel(dir.path(), "s2", 1000).unwrap();
        let plans = read_plans(dir.path());
        assert_eq!(plans.len(), 2);
        assert!(!plans["s2"].is_planned());
        remove_plan(dir.path(), "s1");
        assert_eq!(read_plan(dir.path(), "s1"), None);
    }

    fn session(id: &str, state: State, updated: u64) -> Session {
        Session {
            session: id.into(),
            agent: Agent::Claude,
            account: "default".into(),
            state,
            project: "p".into(),
            cwd: String::new(),
            message: String::new(),
            pid: 1,
            pidstart: 1,
            host: 0,
            hoststart: 0,
            updated,
            started: 0,
            muted: false,
        }
    }

    #[test]
    fn decides_what_to_do_with_each_plan() {
        let mut planned = HashMap::new();
        let plans = BTreeMap::from([
            ("gone".to_string(), Plan { at: 10, made: 5, auto: false }),
            ("moved-on".to_string(), Plan { at: 10, made: 5, auto: false }),
            ("due".to_string(), Plan { at: 900, made: 5, auto: false }),
            ("busy".to_string(), Plan { at: 980, made: 5, auto: false }),
            ("later".to_string(), Plan { at: 2000, made: 5, auto: false }),
        ]);
        let sessions = [
            session("moved-on", State::Done, 8),
            session("due", State::Limited, 5),
            session("busy", State::Limited, 5),
            session("later", State::Limited, 5),
            session("new-limit", State::Limited, 900),
            session("fresh-limit", State::Limited, 990),
        ];
        let actions = actions(&sessions, &plans, true, 1000, &mut planned, |s| s.session == "busy");
        assert_eq!(
            actions,
            [
                Action::Drop("gone".into()),
                Action::Drop("moved-on".into()),
                Action::Wake("due".into()),
                Action::Plan("new-limit".into()),
            ]
        );
        // planned once per limit
        let again = super::actions(&sessions, &BTreeMap::new(), true, 1000, &mut planned, |_| false);
        assert!(!again.contains(&Action::Plan("new-limit".into())));
        // the hook had its minute: the tray types instead
        let late = super::actions(&sessions, &plans, false, 1000 + WAKE_GRACE + 200, &mut planned, |_| true);
        assert!(late.contains(&Action::Wake("busy".into())));
        // a session working or waiting gets nothing typed in
        let working = [session("due", State::Working, 3)];
        let plans = BTreeMap::from([("due".to_string(), Plan { at: 900, made: 5, auto: false })]);
        assert!(super::actions(&working, &plans, false, 1000, &mut planned, |_| false).is_empty());
    }
}
