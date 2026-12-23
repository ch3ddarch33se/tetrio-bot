//! SPSA self-play tuner for the bot's evaluation weights (NOTES.md §4; method and results in TUNING.md).
//! The `tune` binary is `tune::run`.

pub mod games;
pub mod report;
pub mod spsa;
pub mod state;
pub mod tune;
