//! supercompactor: short records of long agent sessions, for an orchestrator and a dashboard
//! to read. It reads the transcripts that Claude Code appends to, and doesn't touch them.

pub mod json;
pub mod time;
pub mod clock;
pub mod secrets;
pub mod line;
pub mod files;
pub mod environment;
pub mod process;
pub mod command_line;
pub mod claude;
pub mod id;
pub mod projects;
pub mod session;
pub mod name;
pub mod record;
pub mod git;
pub mod log;
pub mod stream;
pub mod store;
pub mod holding;
pub mod marks;
pub mod origin;
pub mod notice;
pub mod view;
pub mod snapshot;
pub mod listing;
pub mod index;
pub mod history;
pub mod turns;
pub mod scan;
pub mod readable;
pub mod drive;
pub mod status;

#[cfg(test)]
mod testing;
