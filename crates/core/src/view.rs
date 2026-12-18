//! What the tray shows, decided without any UI: sessions grouped by agent, then account, each account's light, and
//! the words for ages and times. The tray's icon, flyout and tooltip are drawn from this.

use std::collections::BTreeMap;

use chrono::{Local, TimeZone};

use crate::limits::AccountLimits;
use crate::session::{Agent, Session, State};
use crate::settings::Settings;

/// An account's light: its most urgent unmuted session, or a hollow ring when every session is muted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    State(State),
    Muted,
}

impl Light {
    pub fn name(self) -> &'static str {
        match self {
            Light::State(s) => s.name(),
            Light::Muted => "muted",
        }
    }
}

pub fn light(sessions: &[Session]) -> Light {
    sessions.iter().filter(|s| !s.muted).map(|s| s.state).min().map_or(Light::Muted, Light::State)
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccountView {
    pub agent: Agent,
    pub account: String,
    /// its display name (Settings → Accounts), else the account id
    pub name: String,
    pub light: Light,
    /// most urgent first
    pub sessions: Vec<Session>,
    pub limits: Option<AccountLimits>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentView {
    pub agent: Agent,
    pub accounts: Vec<AccountView>,
}

/// The states the settings leave out.
pub fn hidden(settings: &Settings, state: State) -> bool {
    (state == State::Idle && !settings.show_idle) || (state == State::Done && !settings.show_done)
}

/// The sessions to show, by agent (Claude Code, then Codex) and account (the saved order, then the others
/// alphabetically), with how many the settings hide.
pub fn groups(
    sessions: &[Session],
    settings: &Settings,
    limits: &BTreeMap<(Agent, String), AccountLimits>,
) -> (Vec<AgentView>, usize) {
    let shown: Vec<&Session> = sessions.iter().filter(|s| !hidden(settings, s.state)).collect();
    let hidden = sessions.len() - shown.len();
    let mut views = Vec::new();
    for agent in Agent::ALL {
        let mut by_account: BTreeMap<&str, Vec<Session>> = BTreeMap::new();
        for s in shown.iter().filter(|s| s.agent == agent) {
            by_account.entry(&s.account).or_default().push((*s).clone());
        }
        if by_account.is_empty() {
            continue;
        }
        let mut accounts: Vec<AccountView> = by_account
            .into_iter()
            .map(|(account, mut sessions)| {
                crate::session::sort(&mut sessions);
                AccountView {
                    agent,
                    account: account.to_string(),
                    name: settings.account_name(agent, account),
                    light: light(&sessions),
                    limits: limits.get(&(agent, account.to_string())).cloned(),
                    sessions,
                }
            })
            .collect();
        accounts.sort_by(|a, b| {
            settings.rank(agent, &a.account).cmp(&settings.rank(agent, &b.account)).then(a.account.cmp(&b.account))
        });
        views.push(AgentView { agent, accounts });
    }
    (views, hidden)
}

/// How long ago, or until: `45 s`, `12 min`, `3h05min`, `4 days`.
pub fn age(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds} s");
    }
    if seconds < 3600 {
        return format!("{} min", (seconds as f64 / 60.0).round() as u64);
    }
    if seconds < 2 * 86400 {
        let minutes = (seconds as f64 / 60.0).round() as u64;
        return format!("{}h{:02}min", minutes / 60, minutes % 60);
    }
    format!("{} days", (seconds as f64 / 86400.0).round() as u64)
}

/// A moment as a 24h clock time, with its weekday once it is a day or more away: `19:55`, `Sat 09:00`.
pub fn clock(at: u64, now: u64) -> String {
    let Some(time) = Local.timestamp_opt(at as i64, 0).single() else {
        return String::new();
    };
    time.format(if at.saturating_sub(now) < 86400 { "%H:%M" } else { "%a %H:%M" }).to_string()
}

/// What a session's row says after its project: its state, how long ago it changed, and when it resumes.
pub fn session_text(s: &Session, now: u64, resume_at: Option<u64>) -> String {
    let mut text = format!("{}, {} ago", s.state.text(), age(now.saturating_sub(s.updated)));
    if let Some(at) = resume_at.filter(|&at| at > 0) {
        if at > now {
            text += &format!(", resumes in {}", age(at - now));
        } else {
            text += ", resumes now";
        }
    }
    text
}

/// The icon's tooltip: no `&` in it (the Windows notification area reads one as a mnemonic prefix and underlines
/// the next letter), and under 128 characters (the notification area's limit; Wine and older shells cut at 64, so
/// what matters comes first).
pub fn tooltip(views: &[AgentView]) -> String {
    let accounts: Vec<&AccountView> = views.iter().flat_map(|v| &v.accounts).collect();
    if accounts.is_empty() {
        return "Claude and Codex: no sessions".into();
    }
    let count: usize = accounts.iter().map(|a| a.sessions.len()).sum();
    let worst = accounts.iter().filter_map(|a| match a.light {
        Light::State(s) => Some(s),
        Light::Muted => None,
    });
    let mut tip = format!("{count} session{}", if count == 1 { "" } else { "s" });
    if let Some(worst) = worst.min() {
        tip += &format!(", most urgent {}", worst.text());
    }
    for a in &accounts {
        let line = format!("\n{} {}: {}", a.agent.title(), a.name, a.light.name());
        if tip.chars().count() + line.chars().count() > 127 {
            break;
        }
        tip += &line;
    }
    tip.replace('&', "+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Shown;

    fn session(id: &str, agent: Agent, account: &str, state: State, updated: u64) -> Session {
        Session {
            session: id.into(),
            agent,
            account: account.into(),
            state,
            project: id.into(),
            cwd: String::new(),
            message: String::new(),
            pid: 0,
            pidstart: 0,
            host: 0,
            hoststart: 0,
            updated,
            started: 0,
            muted: false,
        }
    }

    #[test]
    fn groups_by_agent_then_account() {
        let mut muted = session("m", Agent::Claude, "work", State::Waiting, 5);
        muted.muted = true;
        let sessions = vec![
            session("a", Agent::Codex, "default", State::Working, 1),
            session("b", Agent::Claude, "work", State::Done, 2),
            muted,
            session("c", Agent::Claude, "personal", State::Idle, 3),
            session("d", Agent::Claude, "alpha", State::Done, 3),
        ];
        let settings = Settings { account_order: vec!["work".into()], ..Default::default() };
        let limits = BTreeMap::from([(
            (Agent::Codex, "default".to_string()),
            AccountLimits { updated: 0, windows: vec![Shown { minutes: 300, left: 0.5, resets_at: 0 }] },
        )]);
        let (views, hidden) = groups(&sessions, &settings, &limits);
        assert_eq!(hidden, 1, "the idle one");
        assert_eq!(views.iter().map(|v| v.agent).collect::<Vec<_>>(), [Agent::Claude, Agent::Codex]);
        let claude: Vec<&str> = views[0].accounts.iter().map(|a| a.account.as_str()).collect();
        assert_eq!(claude, ["work", "alpha"]);
        // the muted waiting session doesn't colour its account
        assert_eq!(views[0].accounts[0].light, Light::State(State::Done));
        assert_eq!(views[0].accounts[0].sessions[0].session, "m", "but is listed first");
        assert!(views[1].accounts[0].limits.is_some());

        let only_muted = [sessions[2].clone()];
        assert_eq!(light(&only_muted), Light::Muted);
    }

    #[test]
    fn says_ages_and_times() {
        assert_eq!(age(5), "5 s");
        assert_eq!(age(600), "10 min");
        assert_eq!(age(3 * 3600 + 5 * 60), "3h05min");
        assert_eq!(age(5 * 86400), "5 days");
        let now = 1_800_000_000;
        assert_eq!(clock(now + 3600, now).len(), 5);
        assert!(clock(now + 3 * 86400, now).contains(' '));
    }

    #[test]
    fn a_rows_text() {
        let s = session("a", Agent::Claude, "w", State::Limited, 100);
        assert_eq!(session_text(&s, 220, None), "hit its usage limit, 2 min ago");
        assert_eq!(session_text(&s, 220, Some(820)), "hit its usage limit, 2 min ago, resumes in 10 min");
        assert_eq!(session_text(&s, 220, Some(200)), "hit its usage limit, 2 min ago, resumes now");
    }

    #[test]
    fn the_tooltip_fits_and_has_no_mnemonic() {
        assert_eq!(tooltip(&[]), "Claude and Codex: no sessions");
        let sessions: Vec<Session> =
            (0..40).map(|i| session(&format!("s{i}"), Agent::Claude, &format!("acc{i}"), State::Working, 0)).collect();
        let settings = Settings { account_names: [("acc1".to_string(), "R&D".to_string())].into(), ..Default::default() };
        let (views, _) = groups(&sessions, &settings, &BTreeMap::new());
        let tip = tooltip(&views);
        assert!(tip.chars().count() < 128, "{tip}");
        assert!(!tip.contains('&'), "{tip}");
        assert!(tip.starts_with("40 sessions, most urgent working"), "{tip}");
    }
}
