//! Processes, through `sysinfo` on every OS: the claude / codex process a hook runs under, whether a session's
//! process still lives, what runs under it, and its environment.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::Path;

use sessions_core::sweep::{self, CodexClient};
use sessions_core::Agent;
use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A process as a session's file records it. The start time tells it from a later process that reuses the pid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessId {
    pub pid: u32,
    /// seconds since the epoch
    pub start: u64,
}

fn everything() -> ProcessRefreshKind {
    ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_environ(UpdateKind::OnlyIfNotSet)
        .with_cwd(UpdateKind::OnlyIfNotSet)
}

/// Reads one process (name, parent, start time, command line, environment) without listing the others where the
/// OS allows.
fn read(system: &mut System, pid: u32) -> Option<&Process> {
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, everything());
    system.process(pid)
}

/// The nearest ancestor of this process that `is_agent(name, command line)` accepts. A hook runs under a shell
/// (`bash`, `cmd`, `sh`) that runs under the agent, so the agent is a few parents up, not the direct one.
pub fn agent_ancestor(is_agent: impl Fn(&str, &[OsString]) -> bool) -> Option<ProcessId> {
    let mut system = System::new().ok()?;
    let mut pid = read(&mut system, std::process::id())?.parent()?.as_u32();
    // a bound against a parent loop, which pid reuse can make
    for _ in 0..32 {
        let process = read(&mut system, pid)?;
        if is_agent(&process.name().to_string_lossy(), process.cmd()) {
            return Some(ProcessId { pid, start: process.start_time() });
        }
        pid = process.parent()?.as_u32();
    }
    None
}

/// Whether the process still runs: the same pid, started at the same time.
pub fn is_alive(id: ProcessId) -> bool {
    System::new().ok().and_then(|mut system| read(&mut system, id.pid).map(Process::start_time)) == Some(id.start)
}

fn lossy(args: &[OsString]) -> Vec<String> {
    args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
}

/// A path made comparable: canonical where it exists; on Windows, case doesn't matter.
pub fn comparable(path: &Path) -> String {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text).trim_end_matches(['/', '\\']).to_string();
    if cfg!(windows) { text.replace('\\', "/").to_lowercase() } else { text }
}

/// Every process, read once: what the tray's sweep and the hook's Codex search look at. Command lines and
/// environments are read for the processes asked about only.
pub struct Table {
    system: System,
    children: HashMap<u32, Vec<u32>>,
}

impl Table {
    pub fn new() -> Option<Table> {
        let mut system = System::new().ok()?;
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (pid, process) in system.processes() {
            if let Some(parent) = process.parent() {
                children.entry(parent.as_u32()).or_default().push(pid.as_u32());
            }
        }
        Some(Table { system, children })
    }

    fn process(&mut self, pid: u32) -> Option<&Process> {
        read(&mut self.system, pid)
    }

    pub fn start(&self, pid: u32) -> Option<u64> {
        self.system.process(Pid::from_u32(pid)).map(Process::start_time)
    }

    pub fn parent(&self, pid: u32) -> Option<u32> {
        self.system.process(Pid::from_u32(pid))?.parent().map(Pid::as_u32)
    }

    pub fn name(&self, pid: u32) -> String {
        self.system.process(Pid::from_u32(pid)).map(|p| p.name().to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn children(&self, pid: u32) -> Vec<u32> {
        self.children.get(&pid).cloned().unwrap_or_default()
    }

    /// Its command line, the program first.
    pub fn cmd(&mut self, pid: u32) -> Vec<String> {
        self.process(pid).map(|p| lossy(p.cmd())).unwrap_or_default()
    }

    /// A variable of its environment. Names are matched as the OS does: on Windows, whatever their case (`PATH` is
    /// usually `Path` there).
    pub fn env(&mut self, pid: u32, name: &str) -> Option<String> {
        self.process(pid)?.environ().iter().find_map(|e| env_value(e.to_str()?, name))
    }

    pub fn cwd(&mut self, pid: u32) -> Option<String> {
        self.process(pid)?.cwd().map(comparable)
    }

    /// The pids of the processes whose name `is` accepts.
    pub fn find(&self, is: impl Fn(&str) -> bool) -> Vec<u32> {
        self.system
            .processes()
            .iter()
            .filter(|(_, p)| is(&p.name().to_string_lossy()))
            .map(|(pid, _)| pid.as_u32())
            .collect()
    }

    /// Every `codex` process, as [`sweep::pick_client`] compares them: working directory and Codex home.
    pub fn codex_clients(&mut self) -> Vec<CodexClient> {
        let pids = self.find(|name| Agent::Codex.is_process(name, &[]));
        let default_home = dirs::home_dir().map(|h| h.join(".codex")).unwrap_or_default();
        pids.into_iter()
            .filter_map(|pid| {
                let start = self.start(pid)?;
                let args = self.cmd(pid).into_iter().skip(1).collect();
                let cwd = self.cwd(pid)?;
                let home = self.env(pid, "CODEX_HOME").map_or_else(|| default_home.clone(), Into::into);
                Some(CodexClient { pid, start, args, cwd, home: comparable(&home) })
            })
            .collect()
    }

    /// Whether a process under `pid` (a child, or a child's child) has `needle` in its command line.
    pub fn runs_below(&mut self, pid: u32, needle: &str) -> bool {
        let mut below = self.children(pid);
        below.extend(below.clone().into_iter().flat_map(|c| self.children(c)));
        below.into_iter().any(|p| self.cmd(p).iter().any(|a| a.contains(needle)))
    }

    /// What a done or idle Claude session still runs in the background. Claude Code runs every Bash command and every
    /// Monitor script as a direct child `<shell> -c source …/shell-snapshots/snapshot-…`. A Monitor's output is a
    /// pipe (a socket on Linux and macOS) Claude reads its events from; a Bash command's is its task output file.
    pub fn background_work(&mut self, pid: u32) -> Option<Background> {
        let mut work = None;
        for child in self.children(pid) {
            if !self.cmd(child).iter().any(|a| a.contains("shell-snapshots")) {
                continue;
            }
            if crate::os::stdout_is_pipe(child) == Some(true) {
                return Some(Background::Monitor);
            }
            work = Some(Background::Shell);
        }
        work
    }

    /// The first ancestor of `pid` (itself included) that `is` accepts by its name and command line.
    pub fn ancestor(&mut self, pid: u32, is: impl Fn(&str, &[String]) -> bool) -> Option<u32> {
        let mut p = pid;
        for _ in 0..32 {
            let name = self.name(p);
            if name.is_empty() {
                return None;
            }
            let cmd = self.cmd(p);
            if is(&name, &cmd) {
                return Some(p);
            }
            p = self.parent(p).filter(|&q| q != p)?;
        }
        None
    }
}

/// The value of `entry` (`NAME=value`) if it is the variable `name`.
fn env_value(entry: &str, name: &str) -> Option<String> {
    let (key, value) = entry.split_once('=')?;
    let same = if cfg!(windows) { key.eq_ignore_ascii_case(name) } else { key == name };
    same.then(|| value.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    Monitor,
    Shell,
}

impl sweep::Processes for Table {
    fn running(&self, pid: u32, start: u64) -> bool {
        self.start(pid) == Some(start)
    }

    fn args(&mut self, pid: u32) -> Vec<String> {
        self.cmd(pid).into_iter().skip(1).collect()
    }

    fn open_files(&self, pid: u32) -> Option<Vec<String>> {
        crate::os::open_files(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_ancestor_and_sees_it_alive() {
        // the test runner's parent (cargo, a shell) is an ancestor of every test process
        let parent = agent_ancestor(|_, _| true).expect("a parent process");
        assert!(is_alive(parent));
        assert!(!is_alive(ProcessId { start: parent.start + 1, ..parent }));
    }

    #[test]
    fn finds_nothing_without_a_match() {
        assert_eq!(agent_ancestor(|_, _| false), None);
    }

    #[test]
    fn matches_environment_names_as_the_os_does() {
        assert_eq!(env_value("CODEX_HOME=C:/x", "CODEX_HOME").as_deref(), Some("C:/x"));
        assert_eq!(env_value("A=b=c", "A").as_deref(), Some("b=c"));
        assert_eq!(env_value("CODEX_HOMES=x", "CODEX_HOME"), None);
        assert_eq!(env_value("Path=C:/bin", "PATH").is_some(), cfg!(windows));
    }

    #[test]
    fn reads_the_table() {
        let mut table = Table::new().expect("a process table");
        let me = std::process::id();
        let parent = table.parent(me).expect("a parent");
        assert!(table.children(parent).contains(&me));
        // Wine doesn't give other processes' command lines and environments (scripts/wine.sh sets WINEPREFIX)
        if std::env::var_os("WINEPREFIX").is_none() {
            assert!(!table.cmd(me).is_empty());
            assert!(table.env(me, "PATH").is_some());
        }
        assert_eq!(table.ancestor(me, |_, _| true), Some(me));
        assert!(table.background_work(me).is_none());
    }
}
