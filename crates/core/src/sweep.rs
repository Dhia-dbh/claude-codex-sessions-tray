//! What no hook reports, decided from what the OS says of the processes: whether a session still lives, and which
//! terminal's `codex` runs a thread of the Codex daemon. The OS calls are the caller's (crates/platform).

use std::collections::HashMap;

use crate::session::{Agent, Session};

/// Sessions whose process could not be found are dropped after this long.
pub const STALE: u64 = 12 * 3600;

/// What the sweep asks of the OS.
pub trait Processes {
    /// Whether the process runs: the same pid, started at the same time (pids get reused).
    fn running(&self, pid: u32, start: u64) -> bool;
    /// Its command line, without the program.
    fn args(&mut self, pid: u32) -> Vec<String>;
    /// The paths of the files it has open; None where the OS doesn't tell.
    fn open_files(&self, pid: u32) -> Option<Vec<String>>;
}

/// Whether `codex app-server --managed-daemon` runs this process: the daemon recent Codex TUIs run their threads in,
/// which outlives the terminals.
pub fn is_codex_daemon(args: &[String]) -> bool {
    args.iter().any(|a| a == "--managed-daemon")
}

/// A session is alive while its process runs. A Codex thread run by the Codex daemon (its host) is alive while the
/// daemon has it loaded (its transcript or writer lock open: the daemon unloads a thread a minute after its last
/// terminal closes; where the OS can't tell, while the daemon runs) and while its terminal's codex runs, when the hook
/// could tell which one that is. Files from before the hook recorded a host have the daemon as their pid. `opened`
/// keeps each daemon's open files for one sweep.
pub fn alive(s: &Session, os: &mut impl Processes, now: u64, opened: &mut HashMap<u32, Option<Vec<String>>>) -> bool {
    let (mut pid, mut pidstart, mut host, mut hoststart) = (s.pid, s.pidstart, s.host, s.hoststart);
    if host == 0 && s.agent == Agent::Codex && pid > 0 && is_codex_daemon(&os.args(pid)) {
        (host, hoststart, pid, pidstart) = (pid, pidstart, 0, 0);
    }
    if host > 0 {
        if !os.running(host, hoststart) {
            return false;
        }
        let files = opened.entry(host).or_insert_with(|| os.open_files(host));
        let loaded = files.as_ref().is_none_or(|files| files.iter().any(|f| f.contains(&s.session)));
        return loaded && (pid == 0 || os.running(pid, pidstart));
    }
    if pid == 0 {
        return now.saturating_sub(s.updated) < STALE;
    }
    os.running(pid, pidstart)
}

/// A `codex` process that may run a session's thread, as the hook sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexClient {
    pub pid: u32,
    pub start: u64,
    pub args: Vec<String>,
    /// its working directory and Codex home, made comparable by the caller (canonical paths)
    pub cwd: String,
    pub home: String,
}

/// The terminal's `codex` that runs a daemon thread: the one client with the thread's Codex home and directory that
/// no other session has claimed (`taken`). A client the session already had (`mine`) stays its own. None when that
/// can't be told: then no terminal is raised and nothing is typed into one.
pub fn pick_client(clients: &[CodexClient], home: &str, cwd: &str, mine: Option<u32>, taken: &[u32]) -> Option<(u32, u64)> {
    let fits: Vec<&CodexClient> = clients
        .iter()
        .filter(|c| !c.args.iter().any(|a| a == "app-server" || a == "--no-daemon"))
        .filter(|c| c.cwd == cwd && c.home == home)
        .collect();
    if let Some(c) = fits.iter().find(|c| Some(c.pid) == mine) {
        return Some((c.pid, c.start));
    }
    match fits.iter().filter(|c| !taken.contains(&c.pid)).collect::<Vec<_>>().as_slice() {
        [one] => Some((one.pid, one.start)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::State;

    struct Os {
        running: Vec<(u32, u64)>,
        daemons: Vec<u32>,
        files: Option<Vec<String>>,
    }

    impl Processes for Os {
        fn running(&self, pid: u32, start: u64) -> bool {
            self.running.contains(&(pid, start))
        }
        fn args(&mut self, pid: u32) -> Vec<String> {
            if self.daemons.contains(&pid) { vec!["app-server".into(), "--managed-daemon".into()] } else { vec![] }
        }
        fn open_files(&self, _: u32) -> Option<Vec<String>> {
            self.files.clone()
        }
    }

    fn session(agent: Agent, pid: u32, host: u32, updated: u64) -> Session {
        Session {
            session: "019a-thread".into(),
            agent,
            account: "default".into(),
            state: State::Done,
            project: String::new(),
            cwd: String::new(),
            message: String::new(),
            pid,
            pidstart: pid as u64 * 10,
            host,
            hoststart: host as u64 * 10,
            updated,
            started: 0,
            muted: false,
        }
    }

    #[test]
    fn a_session_lives_with_its_process() {
        let mut os = Os { running: vec![(5, 50)], daemons: vec![], files: None };
        let mut cache = HashMap::new();
        assert!(alive(&session(Agent::Claude, 5, 0, 0), &mut os, 100, &mut cache));
        assert!(!alive(&session(Agent::Claude, 6, 0, 0), &mut os, 100, &mut cache));
        // no process known: for a while
        assert!(alive(&session(Agent::Claude, 0, 0, 100), &mut os, 200, &mut cache));
        assert!(!alive(&session(Agent::Claude, 0, 0, 100), &mut os, 100 + STALE, &mut cache));
    }

    #[test]
    fn a_daemon_thread_lives_while_loaded_and_its_terminal_runs() {
        let loaded = Some(vec![r"C:\Users\a\.codex\sessions\rollout-019a-thread.jsonl".to_string()]);
        let mut os = Os { running: vec![(7, 70), (5, 50)], daemons: vec![7], files: loaded };
        assert!(alive(&session(Agent::Codex, 5, 7, 0), &mut os, 0, &mut HashMap::new()));
        assert!(alive(&session(Agent::Codex, 0, 7, 0), &mut os, 0, &mut HashMap::new()));
        // its terminal closed
        assert!(!alive(&session(Agent::Codex, 6, 7, 0), &mut os, 0, &mut HashMap::new()));
        // an older file, with the daemon as its pid
        let mut old = session(Agent::Codex, 7, 0, 0);
        old.pidstart = 70;
        assert!(alive(&old, &mut os, 0, &mut HashMap::new()));

        let mut unloaded = Os { files: Some(vec![]), ..os };
        assert!(!alive(&session(Agent::Codex, 5, 7, 0), &mut unloaded, 0, &mut HashMap::new()));
        // where the OS can't list open files, the daemon running is enough
        let mut blind = Os { files: None, ..unloaded };
        assert!(alive(&session(Agent::Codex, 0, 7, 0), &mut blind, 0, &mut HashMap::new()));
        let mut stopped = Os { running: vec![], ..blind };
        assert!(!alive(&session(Agent::Codex, 0, 7, 0), &mut stopped, 0, &mut HashMap::new()));
    }

    fn client(pid: u32, cwd: &str, args: &[&str]) -> CodexClient {
        CodexClient { pid, start: pid as u64, args: args.iter().map(|a| a.to_string()).collect(), cwd: cwd.into(), home: "H".into() }
    }

    #[test]
    fn picks_the_terminal_of_a_daemon_thread() {
        let clients = [client(1, "/a", &[]), client(2, "/b", &[]), client(3, "/b", &[]), client(4, "/a", &["app-server"])];
        assert_eq!(pick_client(&clients, "H", "/a", None, &[]), Some((1, 1)));
        // two terminals in /b: can't tell, unless the other is taken or this one was the session's
        assert_eq!(pick_client(&clients, "H", "/b", None, &[]), None);
        assert_eq!(pick_client(&clients, "H", "/b", None, &[2]), Some((3, 3)));
        assert_eq!(pick_client(&clients, "H", "/b", Some(2), &[]), Some((2, 2)));
        assert_eq!(pick_client(&clients, "other home", "/a", None, &[]), None);
    }
}
