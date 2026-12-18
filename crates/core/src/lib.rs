//! What a Claude Code or Codex session is doing, as recorded by the hook and read by the tray app: the state files,
//! usage limits, resume plans and settings, and every decision made from them. No OS calls (crates/platform has
//! those), so all of it builds and is tested anywhere.

pub mod account;
pub mod hook;
pub mod limits;
pub mod resume;
pub mod session;
pub mod settings;
pub mod sweep;
pub mod view;
pub mod wiring;

pub use session::{Agent, Session, State};
pub use settings::Settings;
