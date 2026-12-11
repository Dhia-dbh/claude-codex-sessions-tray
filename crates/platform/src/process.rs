//! Processes: the claude / codex process a hook runs under, and whether a session's process still lives.

use std::ffi::OsString;

use sysinfo::{Pid, Process, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A process as a session's file records it. The start time tells it from a later process that reuses the pid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessId {
    pub pid: u32,
    /// seconds since the epoch
    pub start: u64,
}

/// Reads one process (name, parent, start time and command line) without listing the others where the OS allows.
fn read(system: &mut System, pid: u32) -> Option<&Process> {
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::OnlyIfNotSet),
    );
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
    System::new()
        .ok()
        .and_then(|mut system| read(&mut system, id.pid).map(Process::start_time))
        == Some(id.start)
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
}
