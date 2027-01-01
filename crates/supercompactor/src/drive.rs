//! Summarizes sessions as they go on, with one model call for each window of turns.

pub mod window;
pub mod prompt;
pub mod answer;
pub mod call;
pub mod state;
pub mod config;
pub mod pace;
pub mod shared;
pub mod outcome;
pub mod wake;
pub mod follow;
pub mod driver;

#[cfg(all(test, unix))]
mod testing;
