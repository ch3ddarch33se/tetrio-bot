//! Shared test helpers: a small deterministic RNG and board builders.
#![allow(dead_code)]

use tb_engine::Board;

/// splitmix64.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, p: f64) -> bool {
        ((self.next() >> 11) as f64 / (1u64 << 53) as f64) < p
    }

    pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Board of the given size with exactly the filled cells of `grid` (rows bottom first, bit x = column x). The cell
/// count must be a multiple of 4 (cells are written four at a time through `Board::place`).
pub fn board_from_rows(width: u8, height: u8, grid: &[u32]) -> Board {
    let mut b = Board::new(width, height);
    let mut cells = Vec::new();
    for (y, &row) in grid.iter().enumerate() {
        for x in 0..width as usize {
            if row >> x & 1 != 0 {
                cells.push((x as i8, y as i8));
            }
        }
    }
    assert_eq!(cells.len() % 4, 0, "cell count must be a multiple of 4");
    for c in cells.chunks(4) {
        b.place(&[c[0], c[1], c[2], c[3]], 0, 0);
    }
    b
}

/// Random rows: column heights up to `max_h`, about 12% holes below the surface, a few floating cells; cells are
/// then removed from the top rows until the count is a multiple of 4. Never fills a row completely.
pub fn random_rows(rng: &mut Rng, width: usize, max_h: usize) -> Vec<u32> {
    let mut grid = vec![0u32; max_h + 2];
    for x in 0..width {
        let h = rng.below(max_h + 1);
        for row in grid.iter_mut().take(h) {
            if !rng.chance(0.12) {
                *row |= 1 << x;
            }
        }
        if h + 1 < grid.len() && rng.chance(0.1) {
            grid[h + 1] |= 1 << x;
        }
    }
    let full = (1u32 << width) - 1;
    for row in grid.iter_mut() {
        if *row == full {
            *row &= !(1 << rng.below(width));
        }
    }
    let mut n: u32 = grid.iter().map(|r| r.count_ones()).sum();
    let mut y = grid.len();
    while !n.is_multiple_of(4) {
        y = if y == 0 { grid.len() - 1 } else { y - 1 };
        if grid[y] != 0 {
            grid[y] &= grid[y] - 1;
            n -= 1;
        }
    }
    grid
}

/// Rows (bottom first) of a random stack about three-quarters full (no row full) up to row `reach − 1`, with a chimney
/// under the cells of `s` down to the floor: the piece drops into rows that lack only its cells.
pub fn chimney_rows(
    rng: &mut Rng,
    rules: &tb_engine::RuleConfig,
    reach: usize,
    s: tb_engine::PieceState,
) -> Vec<u32> {
    let full = (1u32 << rules.board_width) - 1;
    let mut rows: Vec<u32> = (0..reach)
        .map(|_| {
            let mut row = (0..rules.board_width).fold(0, |r, x| r | (rng.chance(0.75) as u32) << x);
            if row == full {
                row &= !(1 << rng.below(rules.board_width as usize));
            }
            row
        })
        .collect();
    for &(dx, dy) in tb_engine::piece::cells(rules.kickset, s.piece, s.rot) {
        let (x, y) = ((s.x + dx) as usize, (s.y + dy) as usize);
        for row in &mut rows[..=y.min(reach - 1)] {
            *row &= !(1 << x);
        }
    }
    rows
}

pub fn mirror_rows(grid: &[u32], width: usize) -> Vec<u32> {
    grid.iter()
        .map(|r| r.reverse_bits() >> (32 - width))
        .collect()
}

use std::sync::Arc;

use tb_bot::Suggestion;
use tb_engine::config::{RuleConfig, ZenithMod};
use tb_engine::game::{Game, LockResult};
use tb_engine::movegen::{generate, GenOpts, Input};
use tb_engine::movement::{drop_to_floor, try_down, try_rotate, try_shift};
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::realtime::{Controller, Handling, InitialMode, Key, KeyEvent, LockRequest};
use tb_engine::zenith::{with_mods, ZenithState};
use tb_engine::{Piece, PieceState, RotDir, Spin};

/// A Quick Play game with `mods` at the moment the zenith bag's I5 is the next piece, and its frame: the stale clock
/// raises the cancelling sickness to 40 by frame 14400 (+5 every 1800 frames without a sickness-reducing action),
/// then pieces are dropped on an emptied board until the next refill deals the I5.
pub fn game_before_i5(mods: &[ZenithMod]) -> (Game, u32) {
    let rules = Arc::new(with_mods(preset("quick-play").unwrap(), mods));
    let mut z = ZenithState::new(&rules);
    let mut g = Game::new(Arc::clone(&rules), 7);
    let mut f = 0;
    let mut step = |g: &mut Game, f: &mut u32| {
        *f += 1;
        g.advance_to(*f);
        z.frame(*f, g);
    };
    while f < 14400 {
        step(&mut g, &mut f);
    }
    for _ in 0..20 {
        step(&mut g, &mut f);
        if g.queue()[0] == Piece::I5 {
            return (g, f);
        }
        g.set_board(Board::new(rules.board_width, rules.board_height));
        let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        g.lock(s, Spin::None, f, true);
    }
    panic!("{mods:?}: no I5 within 20 pieces");
}

/// A game on `board` whose current piece and next pieces start with `pieces` (searches seeds).
pub fn game_with(rules: &Arc<RuleConfig>, board: Board, pieces: &[Piece]) -> Game {
    for seed in 1.. {
        let g = Game::new(Arc::clone(rules), seed);
        let mut seq = vec![g.current().unwrap().piece];
        seq.extend_from_slice(g.queue());
        if seq.starts_with(pieces) {
            let mut g = g;
            g.set_board(board);
            return g;
        }
    }
    unreachable!()
}

/// The `GenOpts::twenty_g` of a lock stamped `frame` (`Observation::twenty_g`: the game's gravity at the lock).
pub fn twenty_g(game: &Game, frame: u32) -> bool {
    let rules = game.rules();
    let mut g = game.clone();
    g.advance_to(tb_bot::sim::lock_frame(rules, frame));
    rules.gravity_may_20g && g.gravity() >= rules.board_height as f64
}

/// Replays a gravity-0 `path` (`GenOpts::twenty_g` false) from `start` with the engine's movement functions, as the
/// path contract on `movegen::Input` says (the piece moves only by the inputs), and returns the lock state and spin.
/// Panics on an input that fails or has no effect. 20G paths are played through the realtime Controller instead
/// (`execute_twenty_g`).
pub fn replay(
    b: &Board,
    rules: &RuleConfig,
    start: PieceState,
    path: &[Input],
) -> (PieceState, Spin) {
    let (mut s, mut spin) = (start, Spin::None);
    let (last, keys) = path.split_last().expect("empty path");
    for &k in keys {
        let before = (s, spin);
        match k {
            Input::Left | Input::Right | Input::DasLeft | Input::DasRight => {
                let dx = if matches!(k, Input::Left | Input::DasLeft) {
                    -1
                } else {
                    1
                };
                while let Some(t) = try_shift(b, rules, s, dx) {
                    (s, spin) = (t, Spin::None);
                    if matches!(k, Input::Left | Input::Right) {
                        break;
                    }
                }
            }
            Input::Cw | Input::Ccw | Input::Flip => {
                let dir = match k {
                    Input::Cw => RotDir::Cw,
                    Input::Ccw => RotDir::Ccw,
                    _ => RotDir::Flip,
                };
                let r = try_rotate(b, rules, s, dir).expect("rotation in a path must succeed");
                (s, spin) = (
                    r.state,
                    tb_engine::movement::detect_spin(b, rules, r.state, r.fin_or_tst),
                );
            }
            Input::SoftDrop => {
                s = try_down(b, rules, s).expect("soft drop in a path must succeed");
                spin = Spin::None;
            }
            Input::SonicDrop => {
                s = drop_to_floor(b, rules, s);
                spin = Spin::None;
            }
            Input::HardDrop => panic!("hard drop before the end"),
        }
        assert_ne!((s, spin), before, "input {k:?} had no effect");
    }
    let expected_last = if rules.allow_hard_drop {
        Input::HardDrop
    } else {
        Input::SonicDrop
    };
    assert_eq!(*last, expected_last);
    // the final drop keeps the spin: a piece with a spin is grounded
    (drop_to_floor(b, rules, s), spin)
}

fn key_event(key: Key, down: bool) -> KeyEvent {
    KeyEvent {
        key,
        down,
        subframe: 0.0,
        hoisted: false,
    }
}

/// Executes a 20G suggestion (`hold`, then `inputs` from `movegen::find_path` with `GenOpts::twenty_g`) on a copy
/// of `game` through the realtime Controller, as the path contract on `movegen::Input` tells an executor to: the
/// start on the floor (a piece still in the air falls first), every key on subframe 0 of one frame (no time passes
/// between them), `DasLeft` / `DasRight` tapped until blocked,
/// `SonicDrop` = soft drop held until the piece has landed and released before the next key, the final `HardDrop`
/// pressed, or without hard drop the final `SonicDrop` held until the piece has landed, then released while lock
/// delay locks it. The game's own rules and room handling apply (player handling: das 1, arr 0, sdf 41). Returns the
/// Controller's lock and the game as it was when the piece spawned (after the hold).
pub fn execute_twenty_g(game: &Game, hold: bool, inputs: &[Input]) -> (LockRequest, Game) {
    let mut g = game.clone();
    let handling = Handling {
        das: 1.0,
        arr: 0.0,
        sdf: 41.0,
        dcd: 0.0,
        safelock: false,
        cancel: false,
        may20g: true,
        irs: InitialMode::Off,
        ihs: InitialMode::Off,
    };
    let mut ctl = Controller::new(g.rules(), handling);
    let tap = |key| [key_event(key, true), key_event(key, false)];
    let mut spawned = game.clone();
    if hold {
        assert!(spawned.hold(), "the game refuses the hold");
    }
    let mut events: Vec<KeyEvent> = Vec::new();
    let tick = |ctl: &mut Controller, g: &mut Game, events: &mut Vec<KeyEvent>| {
        let lock = ctl.tick(g, events);
        events.clear();
        lock
    };
    // (before its first tick the Controller has not picked the game's piece up yet)
    let grounded = |ctl: &Controller, g: &Game| {
        ctl.falling()
            .or(g.current())
            .is_some_and(|s| try_down(g.board(), g.rules(), s).is_none())
    };
    // A piece that spawned before the gravity reached 20G (Quick Play's gravity grace) is still in the air: the
    // path starts from it slammed to the floor, so let time pass until it has landed.
    for _ in 0..60 {
        if grounded(&ctl, &g) {
            break;
        }
        assert!(
            tick(&mut ctl, &mut g, &mut events).is_none(),
            "locked while falling"
        );
    }
    if hold {
        events.extend(tap(Key::Hold));
    }
    let (last, keys) = inputs.split_last().expect("empty path");
    for &k in keys {
        match k {
            Input::Left => events.extend(tap(Key::Left)),
            Input::Right => events.extend(tap(Key::Right)),
            Input::DasLeft | Input::DasRight => {
                let key = if k == Input::DasLeft {
                    Key::Left
                } else {
                    Key::Right
                };
                for _ in 0..g.board().width() {
                    events.extend(tap(key));
                }
            }
            Input::Cw => events.extend(tap(Key::RotateCw)),
            Input::Ccw => events.extend(tap(Key::RotateCcw)),
            Input::Flip => events.extend(tap(Key::Rotate180)),
            Input::SonicDrop => {
                events.push(key_event(Key::SoftDrop, true));
                loop {
                    let lock = tick(&mut ctl, &mut g, &mut events);
                    assert!(lock.is_none(), "locked in a SonicDrop of {inputs:?}");
                    if grounded(&ctl, &g) {
                        break;
                    }
                }
                events.push(key_event(Key::SoftDrop, false));
            }
            Input::SoftDrop | Input::HardDrop => panic!("{k:?} inside a 20G path {inputs:?}"),
        }
    }
    let lock = if *last == Input::HardDrop {
        events.push(key_event(Key::HardDrop, true));
        tick(&mut ctl, &mut g, &mut events).expect("a hard drop locks")
    } else {
        assert_eq!(*last, Input::SonicDrop, "{inputs:?}");
        events.push(key_event(Key::SoftDrop, true));
        let mut lock = tick(&mut ctl, &mut g, &mut events);
        while lock.is_none() && !grounded(&ctl, &g) {
            lock = tick(&mut ctl, &mut g, &mut events);
        }
        if lock.is_none() {
            events.push(key_event(Key::SoftDrop, false));
        }
        for _ in 0..1000 {
            if lock.is_some() {
                break;
            }
            lock = tick(&mut ctl, &mut g, &mut events);
        }
        lock.expect("lock delay locks a grounded piece")
    };
    (lock, spawned)
}

pub fn same_cells(rules: &RuleConfig, a: PieceState, b: PieceState) -> bool {
    let key = |s: PieceState| {
        let mut c: Vec<_> = cells(rules.kickset, s.piece, s.rot)
            .iter()
            .map(|&(dx, dy)| (s.x + dx, s.y + dy))
            .collect();
        c.sort();
        c
    };
    a.piece == b.piece && key(a) == key(b)
}

/// Plays `s` on `game` at `frame` after checking it: the hold is allowed, the placement is a movegen placement of
/// the piece in play, and the inputs lock exactly that placement and spin (20G: through the realtime Controller,
/// `execute_twenty_g`; else `replay`).
pub fn play(game: &mut Game, s: &Suggestion, frame: u32) -> LockResult {
    let rules = game.rules().clone();
    let twenty_g = twenty_g(game, frame);
    let executed = twenty_g.then(|| execute_twenty_g(game, s.hold, &s.inputs).0);
    if s.hold {
        assert!(game.hold(), "suggested a hold that the game refuses");
    }
    let start = game.current().expect("alive");
    let opts = GenOpts {
        twenty_g,
        no_soft_drop: false,
    };
    let mut all = Vec::new();
    generate(game.board(), &rules, start, opts, &mut all);
    assert!(
        all.contains(&s.placement),
        "placement {:?} is not a movegen placement of {start:?}",
        s.placement
    );
    let (state, spin) = match executed {
        Some(req) => (req.state, req.spin),
        None => replay(game.board(), &rules, start, &s.inputs),
    };
    assert!(
        same_cells(&rules, state, s.placement.state) && spin == s.placement.spin,
        "inputs {:?} lock {state:?} {spin:?}, suggestion {:?}",
        s.inputs,
        s.placement
    );
    game.lock(state, spin, frame, rules.allow_hard_drop)
}

/// Two 20G rulesets: custom-room defaults with gravity equal to the board height (client Is20G `>=`), and Quick Play
/// with Gravity reversed (gravity 20 from the first floor on, held off by the gravity grace for the first 241
/// frames).
pub fn twenty_g_rulesets() -> [(&'static str, RuleConfig); 2] {
    let custom = RuleConfig {
        gravity: tb_engine::config::Ramp::constant(20.0),
        name: "custom 20G".to_string(),
        ..RuleConfig::default()
    };
    assert_eq!(custom.board_height, 20);
    let reversed = with_mods(preset("quick-play").unwrap(), &[ZenithMod::GravityReversed]);
    [
        ("custom, gravity 20", custom),
        ("quick-play, Gravity reversed", reversed),
    ]
}
