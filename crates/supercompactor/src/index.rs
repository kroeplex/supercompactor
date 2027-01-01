//! The index of a transcript: what reading it once found, so that it needn't be read again. It
//! takes in the transcripts of its subagents, holds places in them instead of their texts, and
//! is brought up to date by reading only what was added.

pub mod bytes;
pub mod again;
pub mod follow;
pub mod message;
pub mod stop;
pub mod event;
pub mod contents;
