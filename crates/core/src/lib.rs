//! What a Claude Code or Codex session is doing, as recorded by the hook and read by the tray app.

pub mod account;
pub mod hook;
pub mod session;
pub mod wiring;

pub use session::{Agent, Session, State};
