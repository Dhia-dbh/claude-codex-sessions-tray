use std::path::{Path, PathBuf};

use crate::session::Agent;

/// The config directory an agent uses: `CLAUDE_CONFIG_DIR` / `CODEX_HOME`, else `~/.claude` / `~/.codex`.
pub fn config_dir(agent: Agent) -> Option<PathBuf> {
    let var = match agent {
        Agent::Claude => "CLAUDE_CONFIG_DIR",
        Agent::Codex => "CODEX_HOME",
    };
    std::env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(format!(".{}", agent.name()))))
}

/// The account is named after its config directory: `.claude-work` is "work", `.claude` is "default".
pub fn account_name(config_dir: &Path, agent: Agent) -> String {
    let base = config_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let base = base.strip_prefix('.').unwrap_or(base);
    let base = base.strip_prefix(agent.name()).unwrap_or(base);
    let base = base.strip_prefix('-').unwrap_or(base);
    if base.is_empty() { "default".into() } else { base.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_accounts_after_their_directory() {
        assert_eq!(account_name(Path::new("/h/.claude"), Agent::Claude), "default");
        assert_eq!(account_name(Path::new("/h/.claude-work"), Agent::Claude), "work");
        assert_eq!(account_name(Path::new("C:/Users/a/.codex-lab"), Agent::Codex), "lab");
        assert_eq!(account_name(Path::new("/h/.codex"), Agent::Codex), "default");
    }
}
