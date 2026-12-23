//! tb-engine: a TETR.IO-rules Tetris engine (rules ported from triangle.js v4.2.8, MIT).

pub mod attack;
pub mod bag;
pub mod board;
pub mod config;
pub mod game;
pub mod garbage;
pub mod kicks;
#[rustfmt::skip]
pub mod kicks_data;
pub mod movegen;
pub mod movement;
pub mod piece;
pub mod presets;
pub mod realtime;
pub mod rng;
pub mod scoring;
pub mod tetrio;
pub mod versus;
pub mod zenith;
pub mod zobrist;

pub use board::{Board, BUFFER_ROWS, MAX_ROWS, MAX_WIDTH};
pub use config::*;
pub use movement::{RotDir, Rotated};
pub use piece::{Piece, PieceState, Spin};
pub use rng::TetrioRng;
