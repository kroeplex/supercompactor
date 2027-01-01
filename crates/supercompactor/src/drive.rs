//! Summarizes sessions as they go on, with one model call for each window of turns.

pub mod window;
pub mod prompt;
pub mod answer;
pub mod call;
pub mod state;
pub mod config;
pub mod pace;
pub mod wake;
pub mod follow;
pub mod driver;
