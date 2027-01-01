//! Black-box conformance tests for a `supercompactor` command: its tests, under `tests/`,
//! run the command that `SUPERCOMPACTOR_BIN` names in a scratch directory, and compare what
//! it prints, its exit statuses and the files it leaves with supercompactor's contract. Each
//! is ignored unless asked for, which `scripts/conformance` does. They need `git` on `PATH`.

pub mod process;
pub mod harness;
pub mod record;
pub mod store;
pub mod secrets;
pub mod session;
pub mod marks;
pub mod variables;
pub mod state;
pub mod drive;
