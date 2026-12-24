//! tb-bot: the Tetrio Bot AI (NOTES.md §3). Single-threaded, deterministic, no clock, threads or files
//! (builds for wasm32-unknown-unknown).
//!
//! - `obs`: what the bot may see (`Observation`, `OpponentView`, `Incoming`).
//! - `sim`: the search's `State` and its transition `Sim::advance` → `Outcome` (the only module that touches the
//!   engine's attack / garbage / lock machinery).
//! - `eval`: static `Features` / value of a `State` and the reward of an `Outcome`, linear in `Weights`.
//! - `search`: the layered beam search over `Sim` states.
//! - `kill`: the kill check (spike and defence beams), target selection and the emergency-defence trigger.
//! - `bot`: `Bot::suggest` — root state, mode decision, search, difficulty layer, inputs.
//! - `tbp`: the Tetris Bot Protocol session (NOTES.md §3.8) with this project's extensions.
//! - `weights`, `profile`: tunable parameters and difficulty levels (`weights.json`, `profile.json`).
//! - `de`: configuration values from JSON with the path of an error, objects only (the arena's API and the native
//!   tools read `profile.json`, `weights.json` and rules through it).

pub mod bot;
pub mod de;
pub mod driver;
pub mod eval;
mod fmath;
mod kill;
pub mod obs;
pub mod profile;
pub mod search;
pub mod sim;
pub mod tbp;
pub mod weights;

pub use bot::{chance, difficulty, Bot, Chance, Decision, Missed, SearchInfo, Suggestion};
pub use driver::{
    act_due, apply_strategy, bot_seed, frames_after_lock, frames_per_piece, garbage_rows,
    human_floor, run, Driver,
};
pub use eval::{Evaluator, Features};
pub use obs::{Incoming, Observation, OpponentView, Phase, WellMemory, ZenithView};
pub use profile::{Human, Profile, Profiles};
pub use sim::{Outcome, Pending, Sim, State, Wounds};
pub use weights::{WeightSets, Weights};
