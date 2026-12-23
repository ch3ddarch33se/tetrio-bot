//! Move generation (NOTES.md §2.10): fast path vs reference, fixed boards, path replay, engine consistency,
//! a brute-force input-sequence check independent of both generators, find_path minimality, and the realtime
//! Controller (the stepper that reproduces real TETR.IO replays) as the oracle for locks and spins.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;
use tb_engine::movegen::{
    find_path, find_path_with_spin, generate, generate_reference, generate_reference_with_spin,
    generate_with_spin, GenOpts, Input, Placement,
};
use tb_engine::movement::{collides, detect_spin, drop_to_floor, try_down, try_rotate, try_shift};
use tb_engine::piece::{cells, spawn_state};

use tb_engine::game::{Game, Initial, LockResult};
use tb_engine::realtime::{self, Controller, InitialMode, Key, KeyEvent, LockRequest};
use tb_engine::versus::Match;
use tb_engine::{
    Board, KickSet, Piece, PieceState, Ramp, RotDir, RuleConfig, Spin, SpinRule, TetrioRng,
};

struct Rng(TetrioRng);

impl Rng {
    fn new(seed: u32) -> Self {
        Rng(TetrioRng::new(seed))
    }
    fn below(&mut self, n: usize) -> usize {
        (self.0.next_float() * n as f64) as usize
    }
    fn chance(&mut self, p: f64) -> bool {
        self.0.next_float() < p
    }
    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// The seven tetrominoes and Quick Play's I5: the pieces the generators are checked with.
const PIECES: [Piece; 8] = [
    Piece::Z,
    Piece::L,
    Piece::O,
    Piece::S,
    Piece::I,
    Piece::J,
    Piece::T,
    Piece::I5,
];

fn srs_cells(p: Piece, r: u8) -> &'static [(i8, i8)] {
    cells(KickSet::Srs, p, r)
}

/// x range in which the piece is horizontally inside the board.
fn x_range(c: &[(i8, i8)], w: usize) -> (i8, i8) {
    let min = c.iter().map(|c| c.0).min().unwrap();
    let max = c.iter().map(|c| c.0).max().unwrap();
    (-min, w as i8 - 1 - max)
}

/// Drops a random SRS piece from the top at a random column onto the stack (if it fits up there).
fn drop_random(rng: &mut Rng, b: &mut Board) {
    let p = rng.pick(&Piece::ALL);
    let c = srs_cells(p, rng.below(4) as u8);
    let (lo, hi) = x_range(c, b.width());
    let x = lo + rng.below((hi - lo + 1) as usize) as i8;
    let mut y = b.total_rows() as i8 - 2;
    if b.collides(c, x, y) {
        return;
    }
    while !b.collides(c, x, y - 1) {
        y -= 1;
    }
    b.place(c, x, y);
}

/// Places a random SRS piece anywhere it fits (floating: overhangs and caves).
fn float_random(rng: &mut Rng, b: &mut Board, max_y: usize) {
    let p = rng.pick(&Piece::ALL);
    let c = srs_cells(p, rng.below(4) as u8);
    let (lo, hi) = x_range(c, b.width());
    let x = lo + rng.below((hi - lo + 1) as usize) as i8;
    let y = 3 + rng.below(max_y.max(1)) as i8;
    if (y as usize) < b.total_rows() && !b.collides(c, x, y) {
        b.place(c, x, y);
    }
}

fn random_board(rng: &mut Rng, w: u8, h: u8) -> Board {
    let mut b = Board::new(w, h);
    let total = b.total_rows();
    let cap = |n: usize| n.min(total) as u8;
    match rng.below(6) {
        0 => {}
        1 => {
            for _ in 0..rng.below(w as usize * 6) {
                drop_random(rng, &mut b);
                if rng.chance(0.5) {
                    b.clear_lines();
                }
            }
        }
        2 => {
            for _ in 0..1 + rng.below(4) {
                let hole = 1 + rng.below(2) as u8;
                b.insert_garbage(
                    rng.below((w - hole + 1) as usize) as u8,
                    hole,
                    cap(1 + rng.below(4)),
                );
            }
            for _ in 0..rng.below(w as usize * 3) {
                drop_random(rng, &mut b);
            }
        }
        3 => {
            let max_y = rng.below(h as usize + 4);
            for _ in 0..rng.below(w as usize * 4) {
                float_random(rng, &mut b, max_y);
            }
        }
        4 => {
            // Near-full: garbage almost to the top.
            let lines = total.saturating_sub(2 + rng.below(8));
            for _ in 0..lines {
                let hole = 1 + rng.below(3).min(w as usize - 1) as u8;
                b.insert_garbage(rng.below((w - hole + 1) as usize) as u8, hole, 1);
            }
        }
        _ => {
            for _ in 0..rng.below(w as usize * 4) {
                drop_random(rng, &mut b);
            }
            let max_y = b.stack_height();
            for _ in 0..rng.below(w as usize) {
                float_random(rng, &mut b, max_y);
            }
        }
    }
    b
}

/// A start state: usually the spawn state, sometimes any free position (inside caves, under overhangs).
fn random_start(rng: &mut Rng, b: &Board, rules: &RuleConfig, piece: Piece) -> PieceState {
    if rng.chance(0.7) {
        return spawn_state(rules, piece);
    }
    for _ in 0..30 {
        let rot = rng.below(4) as u8;
        let c = cells(rules.kickset, piece, rot);
        let (lo, hi) = x_range(c, b.width());
        let s = PieceState {
            piece,
            rot,
            x: lo + rng.below((hi - lo + 1) as usize) as i8,
            y: 3 + rng.below(b.total_rows() - 4) as i8,
        };
        if !collides(b, rules, s) {
            return s;
        }
    }
    spawn_state(rules, piece)
}

struct Case {
    board: Board,
    rules: RuleConfig,
    start: PieceState,
    opts: GenOpts,
}

fn random_case(rng: &mut Rng) -> Case {
    let w = if rng.chance(0.8) {
        rng.pick(&[4u8, 10, 10, 10, 16])
    } else {
        4 + rng.below(21) as u8
    };
    let h = if rng.chance(0.8) {
        20
    } else {
        rng.pick(&[4u8, 8, 15, 30, 44])
    };
    let rules = RuleConfig {
        board_width: w,
        board_height: h,
        kickset: rng.pick(&KickSet::ALL),
        spins: rng.pick(&SpinRule::ALL),
        allow_180: rng.chance(0.5),
        ..RuleConfig::default()
    };
    let board = random_board(rng, w, h);
    let piece = rng.pick(&PIECES);
    let start = random_start(rng, &board, &rules, piece);
    let opts = GenOpts {
        twenty_g: rng.chance(0.15),
        no_soft_drop: rng.chance(0.15),
    };
    Case {
        board,
        rules,
        start,
        opts,
    }
}

fn describe(c: &Case) -> String {
    format!(
        "kickset {:?} spins {:?} 180 {} opts {:?} start {:?} board {}x{}\n{}",
        c.rules.kickset,
        c.rules.spins,
        c.rules.allow_180,
        c.opts,
        c.start,
        c.board.width(),
        c.board.height(),
        c.board.to_strings().join("\n")
    )
}

fn differential(seed: u32, cases: usize) {
    let mut rng = Rng::new(seed);
    let (mut fast, mut slow) = (Vec::new(), Vec::new());
    let mut nonempty = 0;
    let (mut minis, mut fulls, mut spun) = (0, 0, 0);
    for i in 0..cases {
        let c = random_case(&mut rng);
        generate(&c.board, &c.rules, c.start, c.opts, &mut fast);
        generate_reference(&c.board, &c.rules, c.start, c.opts, &mut slow);
        if fast != slow {
            let only_fast: Vec<_> = fast.iter().filter(|p| !slow.contains(p)).collect();
            let only_slow: Vec<_> = slow.iter().filter(|p| !fast.contains(p)).collect();
            panic!(
                "case {i}: fast {} vs reference {} placements\nonly fast: {only_fast:?}\nonly reference: {only_slow:?}\n{}",
                fast.len(),
                slow.len(),
                describe(&c)
            );
        }
        nonempty += !fast.is_empty() as usize;
        minis += fast.iter().filter(|p| p.spin == Spin::Mini).count();
        fulls += fast.iter().filter(|p| p.spin == Spin::Full).count();
        // A quarter of the cases again from the start dropped to the floor, carrying a spin (an initial rotation's,
        // `generate_with_spin`): the start locks with that spin (or a better one) where it is.
        if i % 4 == 0 && !collides(&c.board, &c.rules, c.start) {
            let start = drop_to_floor(&c.board, &c.rules, c.start);
            let spin = [Spin::Mini, Spin::Full][i / 4 % 2];
            generate_with_spin(&c.board, &c.rules, start, spin, c.opts, &mut fast);
            generate_reference_with_spin(&c.board, &c.rules, start, spin, c.opts, &mut slow);
            assert_eq!(
                fast,
                slow,
                "case {i} from {start:?} with {spin:?}\n{}",
                describe(&c)
            );
            let key = cell_set(&c.rules, start);
            assert!(
                fast.iter()
                    .any(|p| p.spin >= spin && cell_set(&c.rules, p.state) == key),
                "case {i}: the start {start:?} {spin:?} is not listed\n{}",
                describe(&c)
            );
            spun += 1;
        }
    }
    // Coverage guard: the random boards must exercise spins, not only plain drops.
    assert!(nonempty > cases / 2, "too few non-empty cases: {nonempty}");
    assert!(
        minis > cases / 50 && fulls > cases / 5,
        "too few spin placements: {minis} mini, {fulls} full"
    );
    assert!(spun > cases / 8, "too few starts with a spin: {spun}");
}

#[test]
fn differential_random_boards() {
    differential(12345, 100_000);
}

#[test]
#[ignore = "long sweep; run with --ignored"]
fn differential_random_boards_sweep() {
    differential(987_654, 1_000_000);
}

// ---------------------------------------------------------------------------------------------------------------
// Replay: an independent step-by-step simulation of an input list with movement::try_*.

fn replay(
    b: &Board,
    rules: &RuleConfig,
    opts: GenOpts,
    start: PieceState,
    path: &[Input],
) -> (PieceState, Spin) {
    // A successful shift or a fall into a lower row (soft drop, SonicDrop) resets the spin under every rule
    // (`stupid` included). src: TETR.IO client (tetrio.js 2026-12) _InternalShift `ClearFlags(N.ROTATION_ALL|
    // N.STATE_WALL)`; Fall row change. Under 20G (the path contract, `Input`): the spawned piece and every shifted
    // one slam to the floor, a rotation leaves the piece where its kick put it, and only SonicDrop lets time pass.
    let slam = |s: PieceState| {
        if opts.twenty_g {
            drop_to_floor(b, rules, s)
        } else {
            s
        }
    };
    let (mut s, mut spin) = (slam(start), Spin::None);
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
                let das = matches!(k, Input::DasLeft | Input::DasRight);
                while let Some(t) = try_shift(b, rules, s, dx) {
                    (s, spin) = (slam(t), Spin::None);
                    if !das {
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
                (s, spin) = (r.state, detect_spin(b, rules, r.state, r.fin_or_tst));
            }
            Input::SoftDrop => {
                assert!(!opts.twenty_g, "a one-row soft drop under 20G");
                let t = try_down(b, rules, s).expect("soft drop in a path must succeed");
                (s, spin) = (t, Spin::None);
            }
            Input::SonicDrop => {
                let t = drop_to_floor(b, rules, s);
                (s, spin) = (t, Spin::None);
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
    // Hard drop keeps the spin (client Harddrop); without it the piece is soft-dropped to the floor (client Fall
    // clears the spin at a row change) and locks by lock delay.
    let f = drop_to_floor(b, rules, s);
    if rules.allow_hard_drop || f == s {
        (f, spin)
    } else {
        (f, Spin::None)
    }
}

fn same_cells(rules: &RuleConfig, a: PieceState, b: PieceState) -> bool {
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

fn board_after(rules: &RuleConfig, b: &Board, s: PieceState) -> Board {
    let mut b = b.clone();
    b.place(cells(rules.kickset, s.piece, s.rot), s.x, s.y);
    b.clear_lines();
    b
}

/// Test 3: on random boards, every placement has a path; replaying it with movement::try_* ends at that
/// placement's cells with its spin, and Game::lock of the replayed state produces the expected board and spin.
#[test]
fn every_placement_replays_through_find_path_and_game_lock() {
    let mut rng = Rng::new(777);
    let mut out = Vec::new();
    let (mut cases, mut paths) = (0, 0);
    while cases < 2_000 {
        let mut c = random_case(&mut rng);
        c.rules.allow_hard_drop = rng.chance(0.8);
        let mut game = Game::new(Arc::new(c.rules.clone()), 1 + rng.below(1000) as u32);
        game.set_board(c.board.clone());
        // (No current piece if it could not spawn on the empty board, e.g. an offset kickset on a narrow board.)
        let Some(current) = game.current() else {
            continue;
        };
        c.start = random_start(&mut rng, &c.board, &c.rules, current.piece);
        generate(&c.board, &c.rules, c.start, c.opts, &mut out);
        if out.is_empty() {
            continue;
        }
        cases += 1;
        for &p in &out {
            let path = find_path(&c.board, &c.rules, c.start, p, c.opts)
                .unwrap_or_else(|| panic!("no path to {p:?}\n{}", describe(&c)));
            let (s, spin) = replay(&c.board, &c.rules, c.opts, c.start, &path);
            assert!(
                same_cells(&c.rules, s, p.state) && spin == p.spin,
                "path {path:?} to {p:?} ends at {s:?} {spin:?}\n{}",
                describe(&c)
            );
            let mut g = game.clone();
            let res = g.lock(s, spin, 0, true);
            assert_eq!(res.spin, p.spin);
            assert_eq!(
                g.board().rows(),
                board_after(&c.rules, &c.board, p.state).rows()
            );
            paths += 1;
        }
    }
    assert!(paths > 20 * cases, "{paths} paths for {cases} cases");
}

/// Test 4: in random games, the spin movegen reports equals detect_spin after replaying the path with real
/// moves (`replay` evaluates detect_spin at every rotation), and Game::lock agrees.
#[test]
fn movegen_spin_matches_engine_in_random_games() {
    let mut rng = Rng::new(4242);
    let mut out = Vec::new();
    let mut spins_seen = 0;
    for game_no in 0..120 {
        let rules = RuleConfig {
            kickset: KickSet::ALL[game_no % KickSet::ALL.len()],
            spins: SpinRule::ALL[game_no % SpinRule::ALL.len()],
            allow_180: game_no % 3 != 0,
            ..RuleConfig::default()
        };
        let opts = GenOpts {
            twenty_g: game_no % 7 == 3,
            no_soft_drop: game_no % 11 == 5,
        };
        let mut game = Game::new(Arc::new(rules.clone()), game_no as u32 + 1);
        for _ in 0..80 {
            let Some(start) = game.current() else { break };
            let board = game.board().clone();
            generate(&board, &rules, start, opts, &mut out);
            if out.is_empty() {
                break;
            }
            // Prefer spin placements half of the time so spins actually get locked.
            let spinny: Vec<Placement> = out
                .iter()
                .filter(|p| p.spin != Spin::None)
                .copied()
                .collect();
            let p = if !spinny.is_empty() && rng.chance(0.5) {
                spinny[rng.below(spinny.len())]
            } else {
                out[rng.below(out.len())]
            };
            let path = find_path(&board, &rules, start, p, opts).expect("no path");
            let (s, spin) = replay(&board, &rules, opts, start, &path);
            assert!(same_cells(&rules, s, p.state), "{p:?} replayed to {s:?}");
            assert_eq!(spin, p.spin, "{p:?} path {path:?} rules {:?}", rules.spins);
            spins_seen += (spin != Spin::None) as usize;
            let res = game.lock(s, spin, 0, true);
            assert_eq!(res.spin, p.spin);
            if res.topout {
                break;
            }
        }
    }
    assert!(spins_seen > 200, "only {spins_seen} spin locks");
}

// ---------------------------------------------------------------------------------------------------------------
// Test 2: fixed boards.

fn srs_plus(spins: SpinRule) -> RuleConfig {
    RuleConfig {
        kickset: KickSet::SrsPlus,
        spins,
        allow_180: true,
        ..RuleConfig::default()
    }
}

fn gen(b: &Board, rules: &RuleConfig, piece: Piece, opts: GenOpts) -> Vec<Placement> {
    let mut out = Vec::new();
    generate(b, rules, spawn_state(rules, piece), opts, &mut out);
    let mut slow = Vec::new();
    generate_reference(b, rules, spawn_state(rules, piece), opts, &mut slow);
    assert_eq!(out, slow);
    out
}

/// Placements clearing `lines` lines with `spin`, and whether the same cells also lock without a spin.
fn clears(
    b: &Board,
    rules: &RuleConfig,
    ps: &[Placement],
    lines: u8,
    spin: Spin,
) -> Vec<(Placement, bool)> {
    ps.iter()
        .filter(|p| {
            p.spin == spin && {
                let mut t = b.clone();
                t.place(
                    cells(rules.kickset, p.state.piece, p.state.rot),
                    p.state.x,
                    p.state.y,
                );
                t.clear_lines().0 == lines
            }
        })
        .map(|&p| {
            (
                p,
                ps.iter()
                    .any(|q| q.state == p.state && q.spin == Spin::None),
            )
        })
        .collect()
}

#[test]
fn empty_board_counts() {
    let rules = srs_plus(SpinRule::TSpins);
    let b = Board::new(10, 20);
    for (piece, n) in [
        (Piece::T, 34),
        (Piece::I, 17),
        (Piece::O, 9),
        (Piece::S, 17),
        (Piece::Z, 17),
        (Piece::L, 34),
        (Piece::J, 34),
    ] {
        let ps = gen(&b, &rules, piece, GenOpts::default());
        assert_eq!(ps.len(), n, "{piece:?}");
        assert!(ps.iter().all(|p| p.spin == Spin::None));
        // Without soft drop or under 20G the empty board offers the same placements.
        for opts in [
            GenOpts {
                twenty_g: false,
                no_soft_drop: true,
            },
            GenOpts {
                twenty_g: true,
                no_soft_drop: false,
            },
        ] {
            assert_eq!(gen(&b, &rules, piece, opts), ps, "{piece:?} {opts:?}");
        }
    }
}

#[test]
fn tsd_has_exactly_one_full_double_reachable_only_by_rotation() {
    let rules = srs_plus(SpinRule::TSpins);
    let b = Board::from_strings(&["####......", "###...####", "####.#####"]);
    let ps = gen(&b, &rules, Piece::T, GenOpts::default());
    let tsd = clears(&b, &rules, &ps, 2, Spin::Full);
    assert_eq!(tsd.len(), 1, "{tsd:?}");
    let (p, also_plain) = tsd[0];
    assert_eq!(
        p.state,
        PieceState {
            piece: Piece::T,
            rot: 2,
            x: 3,
            y: 2
        }
    );
    assert!(
        !also_plain,
        "the TSD slot must not be reachable without a final rotation"
    );
    assert!(clears(&b, &rules, &ps, 2, Spin::None).is_empty());
    let path = find_path(
        &b,
        &rules,
        spawn_state(&rules, Piece::T),
        p,
        GenOpts::default(),
    )
    .unwrap();
    assert!(
        matches!(path[path.len() - 2], Input::Cw | Input::Ccw | Input::Flip),
        "{path:?}"
    );
}

#[test]
fn tst_twist_uses_the_fourth_kick() {
    let rules = srs_plus(SpinRule::TSpins);
    let b = Board::from_strings(&[
        "..########",
        "...#######",
        "##.#######",
        "#..#######",
        "##.#######",
    ]);
    let ps = gen(&b, &rules, Piece::T, GenOpts::default());
    let tst = clears(&b, &rules, &ps, 3, Spin::Full);
    assert_eq!(tst.len(), 1, "{tst:?}");
    assert_eq!(
        tst[0].0.state,
        PieceState {
            piece: Piece::T,
            rot: 3,
            x: 1,
            y: 2
        }
    );
    assert!(!tst[0].1);
    // The twist itself: 0→3 from (0, 4) uses the 4th entry (+1, +2) of the kick list.
    let r = try_rotate(
        &b,
        &rules,
        PieceState {
            piece: Piece::T,
            rot: 0,
            x: 0,
            y: 4,
        },
        RotDir::Ccw,
    )
    .unwrap();
    assert_eq!((r.state, r.kick_index), (tst[0].0.state, 4));
}

#[test]
fn s_spin_in_an_immobile_cave() {
    let b = Board::from_strings(&["####..####", "###..#####"]);
    let target = PieceState {
        piece: Piece::S,
        rot: 0,
        x: 3,
        y: 1,
    };
    for (spins, expected) in [
        (SpinRule::All, Some(Spin::Full)),
        (SpinRule::AllMini, Some(Spin::Mini)),
        (SpinRule::AllMiniPlus, Some(Spin::Mini)),
        (SpinRule::TSpins, None),
    ] {
        let rules = srs_plus(spins);
        let ps = gen(&b, &rules, Piece::S, GenOpts::default());
        let at: Vec<Spin> = ps
            .iter()
            .filter(|p| p.state == target)
            .map(|p| p.spin)
            .collect();
        // Only a rotation reaches the cave, so there is no plain-drop entry unless spins are off for S.
        assert_eq!(at, vec![expected.unwrap_or(Spin::None)], "{spins:?}");
    }
}

#[test]
fn tuck_under_an_overhang_needs_soft_drop() {
    let rules = srs_plus(SpinRule::TSpins);
    let b = Board::from_strings(&["######....", "..........", ".........."]);
    let target = Placement {
        state: PieceState {
            piece: Piece::O,
            rot: 0,
            x: 0,
            y: 1,
        },
        spin: Spin::None,
    };
    assert!(gen(&b, &rules, Piece::O, GenOpts::default()).contains(&target));
    let no_sd = GenOpts {
        twenty_g: false,
        no_soft_drop: true,
    };
    assert!(!gen(&b, &rules, Piece::O, no_sd).contains(&target));
    let path = find_path(
        &b,
        &rules,
        spawn_state(&rules, Piece::O),
        target,
        GenOpts::default(),
    )
    .unwrap();
    assert_eq!(
        path,
        [
            Input::DasRight,
            Input::SonicDrop,
            Input::DasLeft,
            Input::HardDrop
        ]
    );
    assert_eq!(
        find_path(&b, &rules, spawn_state(&rules, Piece::O), target, no_sd),
        None
    );
}

/// The topmost row of the matrix is a wall for the falling piece. The client's IsOccupied tests `s<0` before
/// rounding the cell's top-down y up (`n<0||n>=e.W||(s<0||s>=e.T||(s=Math.ceil(s),…))`), and a falling y always has
/// a fraction (spawn `this.B-2.04+r`, kicks `Math.floor(n)+.1+r+u`, in-place rotations `n+u`, falls
/// `a%1==0&&(a+=1e-6)`, push-ups `y-=1`), so a cell in top-down row 0 sits at y in (−1, 0) and is refused; the
/// corner test and IsLegalAtPos read it the same way. 4×44 board (64 rows): rows 0..=60 full, rows 61 and 62 open in
/// columns 1 and 2, row 63 empty. The O filling the notch cannot move up into row 63, so it is immobile: an in-place
/// rotation scores a spin under `all`. The O one row higher (a cell in row 63) is not a legal state.
#[test]
fn the_top_row_is_a_wall_for_the_falling_piece() {
    let mut b = Board::new(4, 44);
    b.insert_garbage(1, 2, 2);
    b.insert_garbage(0, 0, 61);
    let rules = RuleConfig {
        board_width: 4,
        board_height: 44,
        ..srs_plus(SpinRule::All)
    };
    let state = PieceState {
        piece: Piece::O,
        rot: 0,
        x: 1,
        y: 62,
    };
    assert!(collides(&b, &rules, PieceState { y: 63, ..state }));
    assert!(tb_engine::movement::is_immobile(&b, &rules, state));
    let mut fast = Vec::new();
    generate(&b, &rules, state, GenOpts::default(), &mut fast);
    let mut slow = Vec::new();
    generate_reference(&b, &rules, state, GenOpts::default(), &mut slow);
    assert_eq!(fast, slow);
    assert_eq!(
        fast,
        [
            Placement {
                state,
                spin: Spin::None
            },
            Placement {
                state,
                spin: Spin::Full
            }
        ]
    );
    check_against_brute(&b, &rules, state, GenOpts::default());
}

// The official client's finesse table (TETR.IO client tetrio.js 2026-12, `finesse:{z:…}`): key presses without
// the hard drop, per piece and rotation, indexed by the client's centre column x + 1 = our top-left x + dx + 1
// (dx = 1 except O, NOTES.md §2.1); 9 = unreachable. It counts a 180 as two rotations.
#[rustfmt::skip]
const FINESSE: [(Piece, [[u8; 11]; 4]); 7] = [
    (Piece::Z, [[9,9,1,2,1,0,1,2,2,1,9],[9,2,2,2,1,1,2,3,2,2,9],[9,9,1,2,1,0,1,2,2,1,9],[9,9,2,2,2,1,1,2,3,2,2]]),
    (Piece::L, [[9,9,1,2,1,0,1,2,2,1,9],[9,2,2,3,2,1,2,3,3,2,9],[9,9,3,4,3,2,3,4,4,3,9],[9,9,2,3,2,1,2,3,3,2,2]]),
    (Piece::O, [[9,1,2,2,1,0,1,2,2,1,9],[9,1,2,2,1,0,1,2,2,1,9],[9,1,2,2,1,0,1,2,2,1,9],[9,1,2,2,1,0,1,2,2,1,9]]),
    (Piece::S, [[9,9,1,2,1,0,1,2,2,1,9],[9,2,2,2,1,1,2,3,2,2,9],[9,9,1,2,1,0,1,2,2,1,9],[9,9,2,2,2,1,1,2,3,2,2]]),
    (Piece::I, [[9,9,1,2,1,0,1,2,1,9,9],[2,2,2,2,1,1,2,2,2,2,9],[9,9,1,2,1,0,1,2,1,9,9],[9,2,2,2,2,1,1,2,2,2,2]]),
    (Piece::J, [[9,9,1,2,1,0,1,2,2,1,9],[9,2,2,3,2,1,2,3,3,2,9],[9,9,3,4,3,2,3,4,4,3,9],[9,9,2,3,2,1,2,3,3,2,2]]),
    (Piece::T, [[9,9,1,2,1,0,1,2,2,1,9],[9,2,2,3,2,1,2,3,3,2,9],[9,9,3,4,3,2,3,4,4,3,9],[9,9,2,3,2,1,2,3,3,2,2]]),
];

#[test]
fn find_path_is_at_most_the_official_finesse() {
    let b = Board::new(10, 20);
    for allow_180 in [false, true] {
        let rules = RuleConfig {
            allow_180,
            ..srs_plus(SpinRule::TSpins)
        };
        for (piece, table) in FINESSE {
            let start = spawn_state(&rules, piece);
            for p in gen(&b, &rules, piece, GenOpts::default()) {
                let dx = if piece == Piece::O { 0 } else { 1 };
                let limit = table[p.state.rot as usize][(p.state.x + dx + 1) as usize];
                assert_ne!(limit, 9, "{p:?} is unreachable in the finesse table");
                let path = find_path(&b, &rules, start, p, GenOpts::default()).unwrap();
                assert!(
                    path.len() - 1 <= limit as usize,
                    "{p:?}: {path:?} vs finesse {limit}"
                );
            }
        }
    }
}

/// J tucked under the left overhang: after the soft drop only a 180 kick turns it into the slot.
#[test]
fn placement_reachable_only_through_a_180_kick() {
    let b = Board::from_strings(&["#..##....#", "......#..."]);
    let target = Placement {
        state: PieceState {
            piece: Piece::J,
            rot: 3,
            x: 4,
            y: 2,
        },
        spin: Spin::None,
    };
    let with = srs_plus(SpinRule::TSpins);
    let without = RuleConfig {
        allow_180: false,
        ..with.clone()
    };
    assert!(gen(&b, &with, Piece::J, GenOpts::default()).contains(&target));
    assert!(!gen(&b, &without, Piece::J, GenOpts::default()).contains(&target));
    let path = find_path(
        &b,
        &with,
        spawn_state(&with, Piece::J),
        target,
        GenOpts::default(),
    )
    .unwrap();
    assert_eq!(
        path,
        [
            Input::Right,
            Input::Cw,
            Input::SonicDrop,
            Input::Flip,
            Input::HardDrop
        ]
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Test 5: an independent third check. A brute force over atomic input sequences (left, right, soft drop of one
// cell, cw, ccw, 180) with its own spin bookkeeping, using only movement::try_* and detect_spin, compared with
// generate() on small boards with caves and overhangs. It shares no code with either generator.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Act {
    Left,
    Right,
    Down,
    Cw,
    Ccw,
    Flip,
}

/// (final state, spin) of a hard drop.
type Lock = (PieceState, Spin);

/// Sequences of at most this many atomic actions form the "shallow" part of the brute force.
const SHALLOW: usize = 6;

/// A spin lock found within SHALLOW actions: a rotation that left the piece grounded with a spin.
#[derive(Clone, Copy, Debug)]
struct SpinLock {
    piece: Piece,
    act: Act,
    kick: u8,
    spin: Spin,
    /// Full only because the 4th kick entry was used (NOTES.md §2.2); the corner rule alone gives Mini.
    upgraded: bool,
    lines: u8,
}

struct Brute {
    /// Locks after at most SHALLOW actions, and after any number of actions (the search runs to closure).
    shallow: HashSet<Lock>,
    all: HashSet<Lock>,
    spins: Vec<SpinLock>,
}

fn lines_cleared(rules: &RuleConfig, b: &Board, s: PieceState) -> u8 {
    let mut t = b.clone();
    t.place(cells(rules.kickset, s.piece, s.rot), s.x, s.y);
    t.clear_lines().0
}

/// Breadth-first by sequence length, so layer d holds exactly the nodes first reached by d actions; every node is
/// hard-dropped. Failed actions change nothing and are skipped.
fn brute(b: &Board, rules: &RuleConfig, start: PieceState, opts: GenOpts) -> Brute {
    // A successful shift or a fall into a lower row resets the tag, under every rule (`stupid` included; src:
    // TETR.IO client (tetrio.js 2026-12) _InternalShift / Fall clear ROTATION_ALL); the hard drop keeps it (client
    // Harddrop). Under 20G the spawned and every shifted piece slam to the floor (client Next / _InternalShift
    // `Is20G()&&SlamToFloor()`), a rotation leaves the piece where its kick put it, and `Down` is time passing:
    // the piece comes down to the floor (no one-row step exists there).
    let slam = |s: PieceState| {
        if opts.twenty_g {
            drop_to_floor(b, rules, s)
        } else {
            s
        }
    };
    let mut acts = vec![Act::Left, Act::Right, Act::Cw, Act::Ccw];
    if rules.allow_180 {
        acts.push(Act::Flip);
    }
    if opts.twenty_g || !opts.no_soft_drop {
        acts.push(Act::Down);
    }
    let mut r = Brute {
        shallow: HashSet::new(),
        all: HashSet::new(),
        spins: Vec::new(),
    };
    if collides(b, rules, start) {
        return r;
    }
    let first = (slam(start), Spin::None);
    let mut seen = HashSet::from([first]);
    let mut layer = vec![first];
    let mut depth = 0;
    while !layer.is_empty() {
        let mut next = Vec::new();
        for &(s, spin) in &layer {
            let lock = (drop_to_floor(b, rules, s), spin);
            r.all.insert(lock);
            if depth <= SHALLOW {
                r.shallow.insert(lock);
            }
            for &a in &acts {
                let moved = match a {
                    Act::Left => try_shift(b, rules, s, -1).map(|t| (slam(t), Spin::None)),
                    Act::Right => try_shift(b, rules, s, 1).map(|t| (slam(t), Spin::None)),
                    Act::Down if opts.twenty_g => {
                        let f = drop_to_floor(b, rules, s);
                        (f != s).then_some((f, Spin::None))
                    }
                    Act::Down => try_down(b, rules, s).map(|t| (t, Spin::None)),
                    Act::Cw | Act::Ccw | Act::Flip => {
                        let dir = match a {
                            Act::Cw => RotDir::Cw,
                            Act::Ccw => RotDir::Ccw,
                            _ => RotDir::Flip,
                        };
                        try_rotate(b, rules, s, dir).map(|rot| {
                            // NOTES.md §2.10: the mini→full upgrade flag means exactly "the 4th kick entry was used".
                            assert_eq!(rot.fin_or_tst, rot.kick_index == 4, "{rot:?}");
                            let t = rot.state;
                            let tag = detect_spin(b, rules, t, rot.fin_or_tst);
                            if depth < SHALLOW
                                && tag != Spin::None
                                && try_down(b, rules, t).is_none()
                            {
                                r.spins.push(SpinLock {
                                    piece: s.piece,
                                    act: a,
                                    kick: rot.kick_index,
                                    spin: tag,
                                    upgraded: tag == Spin::Full
                                        && detect_spin(b, rules, t, false) == Spin::Mini,
                                    lines: lines_cleared(rules, b, t),
                                });
                            }
                            (t, tag)
                        })
                    }
                };
                if let Some(m) = moved {
                    if seen.insert(m) {
                        next.push(m);
                    }
                }
            }
        }
        layer = next;
        depth += 1;
    }
    r
}

fn cell_set(rules: &RuleConfig, s: PieceState) -> Vec<(i8, i8)> {
    let mut c: Vec<_> = cells(rules.kickset, s.piece, s.rot)
        .iter()
        .map(|&(dx, dy)| (s.x + dx, s.y + dy))
        .collect();
    c.sort();
    c
}

/// generate() vs the brute force, stated as properties of the contract (NOTES.md §2.10) rather than rebuilt:
/// (a) every brute-force lock (cells, spin) is offered — a None lock by a None entry, a spin lock by the entry with
/// the best spin of its cell set; (b) every offered entry is a brute-force lock whose state is the smallest
/// rotation of its cell set; plus at most one None and one spin entry per cell set, sorted by (rot, x, y, spin).
/// The reference generator must return the same list.
fn check_against_brute(b: &Board, rules: &RuleConfig, start: PieceState, opts: GenOpts) -> Brute {
    let (mut out, mut reference) = (Vec::new(), Vec::new());
    generate(b, rules, start, opts, &mut out);
    generate_reference(b, rules, start, opts, &mut reference);
    let bf = brute(b, rules, start, opts);
    let ctx = || {
        format!(
            "{:?} {:?} 180 {} {opts:?} start {start:?}\n{}",
            rules.kickset,
            rules.spins,
            rules.allow_180,
            b.to_strings().join("\n")
        )
    };
    let mut groups: HashMap<Vec<(i8, i8)>, Vec<Lock>> = HashMap::new();
    for &l in &bf.all {
        groups.entry(cell_set(rules, l.0)).or_default().push(l);
    }
    let best = |g: &[Lock]| g.iter().map(|l| l.1).max().unwrap();
    for &(s, spin) in &bf.all {
        let cs = cell_set(rules, s);
        let want = if spin == Spin::None {
            Spin::None
        } else {
            best(&groups[&cs])
        };
        assert!(
            out.iter()
                .any(|p| p.spin == want && cell_set(rules, p.state) == cs),
            "(a) lock {s:?} {spin:?} (entry {want:?}) missing from generate: {out:?}\n{}",
            ctx()
        );
    }
    let mut entries = 0;
    for g in groups.values() {
        entries += g.iter().any(|l| l.1 == Spin::None) as usize;
        entries += g.iter().any(|l| l.1 != Spin::None) as usize;
    }
    for (i, p) in out.iter().enumerate() {
        let g = groups
            .get(&cell_set(rules, p.state))
            .unwrap_or_else(|| panic!("(b) {p:?} is not reachable\n{}", ctx()));
        let min_rot = g.iter().map(|l| l.0.rot).min().unwrap();
        assert!(
            p.state.rot == min_rot && g.iter().any(|l| l.0 == p.state),
            "(b) {p:?} is not the canonical state of {g:?}\n{}",
            ctx()
        );
        let ok = if p.spin == Spin::None {
            g.iter().any(|l| l.1 == Spin::None)
        } else {
            p.spin == best(g)
        };
        assert!(ok, "(b) {p:?} has the wrong spin for {g:?}\n{}", ctx());
        if i > 0 {
            let key = |q: &Placement| (q.state.rot, q.state.x, q.state.y, q.spin);
            assert!(
                key(&out[i - 1]) < key(p),
                "unsorted or duplicate {p:?}\n{}",
                ctx()
            );
        }
    }
    assert_eq!(out.len(), entries, "duplicate entries\n{}", ctx());
    assert_eq!(out, reference, "generate_reference differs\n{}", ctx());
    bf
}

/// Rows 0..k (k in 2..=5) filled except: a cavity shaped like `piece` in a random rotation, an opening dug down
/// from the top in 1–2 columns next to or over it, and a few random holes; nothing above. `w` columns.
fn cavity_board(rng: &mut Rng, w: usize, piece: Piece) -> Board {
    let k = 2 + rng.below(4);
    let mut grid = vec![vec![true; w]; k];
    let c = srs_cells(piece, rng.below(4) as u8);
    let (lo, hi) = x_range(c, w);
    let x = lo + rng.below((hi - lo + 1) as usize) as i8;
    let min_dy = c.iter().map(|c| c.1).min().unwrap();
    let y = -min_dy + rng.below(k - 1) as i8;
    let mut cave_top = 0;
    for &(dx, dy) in c {
        let (cx, cy) = ((x + dx) as usize, (y + dy) as usize);
        if cy < k {
            grid[cy][cx] = false;
            cave_top = cave_top.max(cy);
        }
    }
    for _ in 0..1 + rng.below(2) {
        let col = (x + rng.below(5) as i8 - 1).clamp(0, w as i8 - 1) as usize;
        let depth = cave_top + rng.below(2);
        for row in grid.iter_mut().take(k).skip(depth.min(k)) {
            row[col] = false;
        }
    }
    for _ in 0..rng.below(4) {
        grid[rng.below(k)][rng.below(w)] = false;
    }
    let rows: Vec<String> = grid
        .iter()
        .rev()
        .map(|r| r.iter().map(|&f| if f { '#' } else { '.' }).collect())
        .collect();
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    Board::from_strings(&refs)
}

/// 4–6 rows of random cells (density 0.55): many small caves.
fn noise_board(rng: &mut Rng, w: usize) -> Board {
    let rows: Vec<String> = (0..4 + rng.below(3))
        .map(|_| {
            (0..w)
                .map(|_| if rng.chance(0.55) { '#' } else { '.' })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    Board::from_strings(&refs)
}

/// A random free position inside or just above the stack (caves included).
fn free_position_in_stack(
    rng: &mut Rng,
    b: &Board,
    rules: &RuleConfig,
    piece: Piece,
) -> Option<PieceState> {
    (0..40).find_map(|_| {
        let rot = rng.below(4) as u8;
        let c = cells(rules.kickset, piece, rot);
        let (lo, hi) = x_range(c, b.width());
        let s = PieceState {
            piece,
            rot,
            x: lo + rng.below((hi - lo + 1) as usize) as i8,
            y: rng.below(b.stack_height() + 4) as i8,
        };
        (!collides(b, rules, s)).then_some(s)
    })
}

/// Every legal start with the piece's lowest cell `lift` rows above the stack.
fn starts_above_stack(b: &Board, rules: &RuleConfig, piece: Piece, lift: i8) -> Vec<PieceState> {
    let mut v = Vec::new();
    for rot in 0..4 {
        let c = cells(rules.kickset, piece, rot);
        let (lo, hi) = x_range(c, b.width());
        let min_dy = c.iter().map(|c| c.1).min().unwrap();
        for x in lo..=hi {
            let s = PieceState {
                piece,
                rot,
                x,
                y: b.stack_height() as i8 - min_dy + lift,
            };
            if !collides(b, rules, s) {
                v.push(s);
            }
        }
    }
    v
}

/// Runs the check from every start 0 and 1 rows above the stack; returns the shallow spin locks.
fn check_all_starts(b: &Board, rules: &RuleConfig, piece: Piece, opts: GenOpts) -> Vec<SpinLock> {
    let mut spins = Vec::new();
    for lift in 0..2 {
        for s in starts_above_stack(b, rules, piece, lift) {
            spins.extend(check_against_brute(b, rules, s, opts).spins);
        }
    }
    spins
}

fn small_rules(w: usize, spins: SpinRule) -> RuleConfig {
    RuleConfig {
        board_width: w as u8,
        ..srs_plus(spins)
    }
}

#[test]
fn brute_force_tsd_and_tst() {
    let opts = GenOpts::default();
    let tsd = Board::from_strings(&["###.....", "##...###", "###.####"]);
    for spins in [SpinRule::TSpins, SpinRule::AllMiniPlus, SpinRule::All] {
        let found = check_all_starts(&tsd, &small_rules(8, spins), Piece::T, opts);
        assert!(
            found.iter().any(|s| s.spin == Spin::Full && s.lines == 2),
            "{spins:?}: no TSD within {SHALLOW} actions: {found:?}"
        );
    }
    // TST twist: 0→3 with the 4th kick (+1, +2).
    let tst = Board::from_strings(&["..######", "...#####", "##.#####", "#..#####", "##.#####"]);
    let rules = small_rules(8, SpinRule::AllMiniPlus);
    let found = check_all_starts(&tst, &rules, Piece::T, opts);
    assert!(
        found
            .iter()
            .any(|s| s.spin == Spin::Full && s.lines == 3 && s.kick == 4 && s.act == Act::Ccw),
        "no TST: {found:?}"
    );
    // The same boards under 20G from spawn and without soft drop: still consistent with the brute force.
    for b in [&tsd, &tst] {
        for opts in [
            GenOpts {
                twenty_g: true,
                no_soft_drop: false,
            },
            GenOpts {
                twenty_g: false,
                no_soft_drop: true,
            },
        ] {
            check_against_brute(b, &rules, spawn_state(&rules, Piece::T), opts);
            check_all_starts(b, &rules, Piece::T, opts);
        }
    }
}

/// The NOTES.md §2.2 mini→full upgrade by the 4th kick entry on a fin (cw, kick (−1, +2)) and on an upward 180 kick
/// (0, −2): the corner rule alone gives Mini (only one front corner), the kick makes it Full. Boards found by a
/// seeded random search.
#[test]
fn brute_force_fourth_kick_upgrades() {
    let fin = Board::from_strings(&[".##..#", "#.....", ".#.###", ".#...#", ".#....", "#.####"]);
    let flip = Board::from_strings(&["####..", "#..#..", "##.#.#", "#....#", "##...."]);
    for (b, start, act, end) in [
        (&fin, (0, 2, 5), Act::Cw, (1, 1, 3)),
        (&flip, (3, 3, 2), Act::Flip, (1, 3, 4)),
    ] {
        let state = |(rot, x, y): (u8, i8, i8)| PieceState {
            piece: Piece::T,
            rot,
            x,
            y,
        };
        for spins in [SpinRule::TSpins, SpinRule::AllMiniPlus, SpinRule::Handheld] {
            let rules = small_rules(6, spins);
            let bf = check_against_brute(b, &rules, state(start), GenOpts::default());
            assert!(
                bf.spins
                    .iter()
                    .any(|s| s.upgraded && s.act == act && s.kick == 4),
                "{spins:?}: {:?}",
                bf.spins
            );
            assert!(bf.all.contains(&(state(end), Spin::Full)));
            // Under mini-only the same T-spin is a Mini (NOTES.md §2.2).
            let mini_only = small_rules(6, SpinRule::MiniOnly);
            let bf = check_against_brute(b, &mini_only, state(start), GenOpts::default());
            assert!(bf.all.contains(&(state(end), Spin::Mini)));
        }
    }
}

#[test]
fn brute_force_tuck_needs_soft_drop() {
    let b = Board::from_strings(&["....####", "........", "........"]);
    let rules = small_rules(8, SpinRule::AllMiniPlus);
    // Two soft drops and four shifts right.
    let start = PieceState {
        piece: Piece::O,
        rot: 0,
        x: 2,
        y: 3,
    };
    let tucked = (
        PieceState {
            piece: Piece::O,
            rot: 0,
            x: 6,
            y: 1,
        },
        Spin::None,
    );
    let with = check_against_brute(&b, &rules, start, GenOpts::default());
    assert!(with.shallow.contains(&tucked));
    let no_sd = GenOpts {
        twenty_g: false,
        no_soft_drop: true,
    };
    assert!(!check_against_brute(&b, &rules, start, no_sd)
        .all
        .contains(&tucked));
}

/// Immobile spins of S, Z, L, J, I: Mini under all-mini+, Full under all+, found within SHALLOW actions in cave
/// boards shaped like the piece (searched with a fixed seed), and generate() agrees on every board tried.
#[test]
fn brute_force_immobile_spins_of_every_piece() {
    for piece in [Piece::S, Piece::Z, Piece::L, Piece::J, Piece::I] {
        for (spins, want) in [
            (SpinRule::AllMiniPlus, Spin::Mini),
            (SpinRule::AllPlus, Spin::Full),
        ] {
            let mut rng = Rng::new(1 + piece as u32);
            let w = 6 + piece as usize % 3;
            let rules = RuleConfig {
                allow_180: (piece as usize).is_multiple_of(2),
                ..small_rules(w, spins)
            };
            let found = (0..300).any(|_| {
                let b = cavity_board(&mut rng, w, piece);
                check_all_starts(&b, &rules, piece, GenOpts::default())
                    .iter()
                    .any(|s| s.piece == piece && s.spin == want)
            });
            assert!(found, "{piece:?} {spins:?}: no immobile spin found");
        }
    }
}

/// Random small boards (6–8 wide; piece-shaped caves or the general random boards), every kickset, spin rule,
/// 180 on/off, 20G and no soft drop; starts above the stack, inside caves, or at spawn. Coverage guards make sure
/// the boards exercise TSDs, minis, non-T spins and kicked 180 spins within SHALLOW actions (TSTs and 4th-kick
/// upgrades are rare on random boards; the crafted tests above cover them).
#[test]
fn brute_force_agrees_with_generate_on_small_boards() {
    let mut rng = Rng::new(31337);
    let mut spins = Vec::new();
    let mut nonempty = 0;
    const CASES: usize = 10_000;
    for _ in 0..CASES {
        let w = 6 + rng.below(3);
        let piece = rng.pick(&PIECES);
        let board = match rng.below(3) {
            0 => {
                let cave = rng.pick(&Piece::ALL);
                cavity_board(&mut rng, w, cave)
            }
            1 => noise_board(&mut rng, w),
            _ => random_board(&mut rng, w as u8, 20),
        };
        let rules = RuleConfig {
            board_width: w as u8,
            kickset: rng.pick(&KickSet::ALL),
            spins: rng.pick(&SpinRule::ALL),
            allow_180: rng.chance(0.7),
            ..RuleConfig::default()
        };
        let opts = GenOpts {
            twenty_g: rng.chance(0.15),
            no_soft_drop: rng.chance(0.15),
        };
        let starts = starts_above_stack(&board, &rules, piece, rng.below(2) as i8);
        let start = if starts.is_empty() || (opts.twenty_g && rng.chance(0.3)) {
            spawn_state(&rules, piece)
        } else if rng.chance(0.5) {
            starts[rng.below(starts.len())]
        } else {
            free_position_in_stack(&mut rng, &board, &rules, piece).unwrap_or(starts[0])
        };
        let bf = check_against_brute(&board, &rules, start, opts);
        nonempty += !bf.all.is_empty() as usize;
        spins.extend(bf.spins);
    }
    let count = |f: &dyn Fn(&SpinLock) -> bool| spins.iter().filter(|s| f(s)).count();
    let tsd = count(&|s| s.piece == Piece::T && s.spin == Spin::Full && s.lines == 2);
    let flips = count(&|s| s.act == Act::Flip && s.kick > 0);
    let minis = count(&|s| s.spin == Spin::Mini);
    let others = count(&|s| s.piece != Piece::T);
    let i5 = count(&|s| s.piece == Piece::I5);
    println!(
        "nonempty {nonempty} tsd {tsd} kicked 180 spins {flips} minis {minis} non-T {others} I5 {i5}"
    );
    assert!(nonempty > 9 * CASES / 10);
    assert!(tsd > 0 && flips > 0 && minis > 0 && others > 0 && i5 > 0);
}

// ---------------------------------------------------------------------------------------------------------------
// Test 6: find_path is minimal (vs an independent Dijkstra over the same input alphabet), replays to exactly the
// target with exactly its spin, and uses only inputs the rules and options allow.

const ALPHABET: [Input; 9] = [
    Input::Left,
    Input::Right,
    Input::DasLeft,
    Input::DasRight,
    Input::Cw,
    Input::Ccw,
    Input::Flip,
    Input::SoftDrop,
    Input::SonicDrop,
];

/// Minimum number of inputs (including the final drop) that lock `target`, by Dijkstra with unit costs.
fn dijkstra_min_inputs(
    b: &Board,
    rules: &RuleConfig,
    start: PieceState,
    target: Placement,
    opts: GenOpts,
) -> Option<usize> {
    let fall = |(s, spin): Lock| {
        let f = drop_to_floor(b, rules, s);
        if f == s {
            (s, spin)
        } else {
            (f, Spin::None)
        }
    };
    // Under 20G a shift slams (client _InternalShift `Is20G()&&SlamToFloor()`), a rotation stays where it is
    // kicked, SonicDrop lets time pass and there is no one-row SoftDrop.
    let slam = |n: Lock| if opts.twenty_g { fall(n) } else { n };
    let shift = |(s, _): Lock, dx: i8| try_shift(b, rules, s, dx).map(|t| slam((t, Spin::None)));
    let step = |n: Lock, input: Input| -> Option<Lock> {
        let (s, _) = n;
        match input {
            Input::Left => shift(n, -1),
            Input::Right => shift(n, 1),
            Input::DasLeft | Input::DasRight => {
                let dx = if input == Input::DasLeft { -1 } else { 1 };
                let mut cur = shift(n, dx)?;
                while let Some(m) = shift(cur, dx) {
                    cur = m;
                }
                Some(cur)
            }
            Input::Cw | Input::Ccw | Input::Flip => {
                let dir = match input {
                    Input::Cw => RotDir::Cw,
                    Input::Ccw => RotDir::Ccw,
                    _ => RotDir::Flip,
                };
                let r = try_rotate(b, rules, s, dir)?;
                Some((r.state, detect_spin(b, rules, r.state, r.fin_or_tst)))
            }
            Input::SoftDrop if opts.twenty_g => None,
            Input::SoftDrop => try_down(b, rules, s).map(|t| (t, Spin::None)),
            Input::SonicDrop => try_down(b, rules, s).map(|_| fall(n)),
            Input::HardDrop => None,
        }
    };
    let allowed: Vec<Input> = ALPHABET
        .into_iter()
        .filter(|&i| match i {
            Input::SoftDrop => !opts.no_soft_drop,
            Input::SonicDrop => !opts.no_soft_drop || opts.twenty_g,
            _ => true,
        })
        .collect();
    if collides(b, rules, start) {
        return None;
    }
    let mut ids: HashMap<Lock, usize> = HashMap::new();
    let mut nodes: Vec<Lock> = Vec::new();
    let mut dist: Vec<usize> = Vec::new();
    let mut heap = BinaryHeap::new();
    let first = slam((start, Spin::None));
    ids.insert(first, 0);
    nodes.push(first);
    dist.push(0);
    heap.push(Reverse((0usize, 0usize)));
    let goal = cell_set(rules, target.state);
    while let Some(Reverse((d, i))) = heap.pop() {
        if d > dist[i] {
            continue;
        }
        let n = nodes[i];
        let (s, spin) = fall(n);
        if spin == target.spin && cell_set(rules, s) == goal {
            return Some(d + 1);
        }
        for &input in &allowed {
            let Some(m) = step(n, input) else { continue };
            let j = *ids.entry(m).or_insert_with(|| {
                nodes.push(m);
                dist.push(usize::MAX);
                nodes.len() - 1
            });
            if d + 1 < dist[j] {
                dist[j] = d + 1;
                heap.push(Reverse((d + 1, j)));
            }
        }
    }
    None
}

#[test]
fn find_path_is_minimal_exact_and_legal() {
    let mut rng = Rng::new(2026);
    let mut out = Vec::new();
    let mut targets = 0;
    while targets < 600 {
        let mut c = random_case(&mut rng);
        c.rules.allow_hard_drop = rng.chance(0.8);
        generate(&c.board, &c.rules, c.start, c.opts, &mut out);
        for _ in 0..out.len().min(3) {
            let p = out[rng.below(out.len())];
            let path = find_path(&c.board, &c.rules, c.start, p, c.opts)
                .unwrap_or_else(|| panic!("no path to {p:?}\n{}", describe(&c)));
            let (s, spin) = replay(&c.board, &c.rules, c.opts, c.start, &path);
            assert!(
                same_cells(&c.rules, s, p.state) && spin == p.spin,
                "path {path:?} to {p:?} ends at {s:?} {spin:?}\n{}",
                describe(&c)
            );
            let (last, body) = path.split_last().unwrap();
            let drop = if c.rules.allow_hard_drop {
                Input::HardDrop
            } else {
                Input::SonicDrop
            };
            assert_eq!(*last, drop);
            for &k in body {
                assert!(k != Input::HardDrop, "{path:?}");
                assert!(k != Input::Flip || c.rules.allow_180, "{path:?}");
                // Under 20G there is no one-row soft drop, and SonicDrop (time passing) stays available
                assert!(
                    k != Input::SoftDrop || !(c.opts.no_soft_drop || c.opts.twenty_g),
                    "{path:?}"
                );
                assert!(
                    k != Input::SonicDrop || !c.opts.no_soft_drop || c.opts.twenty_g,
                    "{path:?}"
                );
            }
            let min = dijkstra_min_inputs(&c.board, &c.rules, c.start, p, c.opts);
            assert_eq!(Some(path.len()), min, "{p:?} {path:?}\n{}", describe(&c));
            targets += 1;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The I5 (Quick Play's five-cell I): fixed boards, each also checked against the brute force.

/// On the empty board the I5 has 6 flat and 10 upright placements; rotations 2 and 3 have the cells of 0 and 1.
#[test]
fn i5_empty_board_counts() {
    let b = Board::new(10, 20);
    for spins in [SpinRule::TSpins, SpinRule::AllMiniPlus] {
        let rules = srs_plus(spins);
        let ps = gen(&b, &rules, Piece::I5, GenOpts::default());
        assert_eq!(ps.len(), 16, "{spins:?}");
        assert_eq!(ps.iter().filter(|p| p.state.rot == 0).count(), 6);
        assert_eq!(ps.iter().filter(|p| p.state.rot == 1).count(), 10);
        assert!(ps.iter().all(|p| p.spin == Spin::None));
        for opts in [
            GenOpts {
                twenty_g: false,
                no_soft_drop: true,
            },
            GenOpts {
                twenty_g: true,
                no_soft_drop: false,
            },
        ] {
            assert_eq!(gen(&b, &rules, Piece::I5, opts), ps, "{opts:?}");
        }
        check_against_brute(
            &b,
            &rules,
            spawn_state(&rules, Piece::I5),
            GenOpts::default(),
        );
    }
}

/// An I5 spin: dropped upright down a one-wide shaft, it turns flat in place into a five-wide tunnel where it cannot
/// move (all+: full, all-mini+: mini, T-spins: none) and clears the tunnel's row. The flat slot is reachable only by
/// that rotation.
#[test]
fn i5_spin_into_a_tunnel() {
    let b = Board::from_strings(&[
        "####.#####",
        "####.#####",
        "##.....###",
        "####.#####",
        "####.#####",
    ]);
    let slot = PieceState {
        piece: Piece::I5,
        rot: 0,
        x: 2,
        y: 4,
    };
    for (spins, want) in [
        (SpinRule::AllPlus, Spin::Full),
        (SpinRule::AllMiniPlus, Spin::Mini),
        (SpinRule::TSpins, Spin::None),
    ] {
        let rules = srs_plus(spins);
        let ps = gen(&b, &rules, Piece::I5, GenOpts::default());
        let flat: Vec<_> = ps.iter().filter(|p| p.state == slot).collect();
        assert_eq!(flat.len(), 1, "{spins:?}: {ps:?}");
        assert_eq!(flat[0].spin, want, "{spins:?}");
        assert_eq!(lines_cleared(&rules, &b, slot), 1);
        let path = find_path(
            &b,
            &rules,
            spawn_state(&rules, Piece::I5),
            *flat[0],
            GenOpts::default(),
        )
        .unwrap();
        assert!(
            matches!(path[path.len() - 2], Input::Cw | Input::Ccw | Input::Flip),
            "{path:?}"
        );
        let bf = check_against_brute(
            &b,
            &rules,
            spawn_state(&rules, Piece::I5),
            GenOpts::default(),
        );
        assert!(
            bf.all.contains(&(slot, want))
                || bf
                    .all
                    .iter()
                    .any(|l| l.1 == want && same_cells(&rules, l.0, slot))
        );
        // the upright piece down the shaft is offered too
        assert!(ps
            .iter()
            .any(|p| p.state.rot == 1 && p.state.x == 2 && p.state.y == 4));
    }
}

/// An I5 kick: from upright in a two-deep pit, a quarter turn is blocked in place and takes the second kick entry
/// (+2, 0) onto the ledge to the right (SRS+ `i5_kicks` 1→0: (2, 0), (−2, 0), …; the first entry (2, 0)).
#[test]
fn i5_kicks_onto_a_ledge() {
    let b = Board::from_strings(&["##........", "##.#######", "##.#######"]);
    let rules = srs_plus(SpinRule::AllMiniPlus);
    let upright = PieceState {
        piece: Piece::I5,
        rot: 1,
        x: 0,
        y: 4,
    };
    let r = try_rotate(&b, &rules, upright, RotDir::Ccw).unwrap();
    assert_eq!((r.kick_index, r.dx, r.dy), (1, 2, 0));
    assert_eq!((r.state.rot, r.state.x, r.state.y), (0, 2, 4));
    check_against_brute(&b, &rules, upright, GenOpts::default());
    check_against_brute(
        &b,
        &rules,
        spawn_state(&rules, Piece::I5),
        GenOpts::default(),
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Tall boards: the fast path keeps a state as bit y (its box top) of a u64, which cannot hold a box top at y >= 64.

/// movegen's TOP_GAP: every rotation of every piece has a cell at most two rows below its box top, so with the
/// topmost row a wall a state's box top is at most `total_rows()` and the u64 masks hold every state up to 63
/// matrix rows.
#[test]
fn box_top_is_at_most_two_rows_above_a_cell() {
    for k in KickSet::ALL {
        for p in PIECES {
            for r in 0..4 {
                let top = cells(k, p, r).iter().map(|c| c.1).max().unwrap();
                assert!(top >= -2, "{k:?} {p:?} rot {r}: top cell dy {top}");
            }
        }
    }
}

/// The tallest matrices. A state's box top can reach `total_rows()` (an I5 flat on the row below the topmost
/// row, which is a wall: its cells in box row 2), so on height 44 (64 rows) it reaches y = 64, beyond the u64 masks,
/// and `generate` takes the reference search; on height 43 it reaches 63 and the flood fill keeps it. Rebuilt from
/// sweep case 53238 (10×44, SRS, all+; it found the masks' old limit): its top four garbage rows with full rows
/// but for column 0 below them and two empty rows above. The same board one row lower (height 43) must give the
/// same lists one row lower, pitting the flood fill against the reference search, and both are checked against
/// the brute force, which shares no code with either generator.
#[test]
fn tallest_boards_list_states_up_to_the_top() {
    let top = ["GG..GGGGGG", "GGGGG.GGGG", "G.GGGGGGGG", "GGGGGG...G"];
    let case = |h: u8| {
        let rules = RuleConfig {
            board_height: h,
            kickset: KickSet::Srs,
            spins: SpinRule::AllPlus,
            ..RuleConfig::default()
        };
        let mut b = Board::new(10, h);
        let filled = b.total_rows() - 2;
        for y in 0..filled {
            let row = top.get((y + 4).wrapping_sub(filled)).map_or(0x3fe, |r| {
                r.chars()
                    .enumerate()
                    .fold(0, |m, (x, c)| m | ((c == 'G') as u32) << x)
            });
            b.set_row(y, row, true);
        }
        (rules, b, filled as i8)
    };
    let mut lists = Vec::new();
    for h in [44, 43] {
        let (rules, b, filled) = case(h);
        let starts = [
            // the T in the notch of the top garbage row
            PieceState {
                piece: Piece::T,
                rot: 0,
                x: 6,
                y: filled,
            },
            // the I5 flat on it, its cells in the row below the topmost
            PieceState {
                piece: Piece::I5,
                rot: 0,
                x: 0,
                y: filled + 2,
            },
        ];
        for start in starts {
            for opts in [
                GenOpts::default(),
                GenOpts {
                    twenty_g: true,
                    no_soft_drop: false,
                },
            ] {
                check_against_brute(&b, &rules, start, opts);
                let mut out = Vec::new();
                generate(&b, &rules, start, opts, &mut out);
                assert!(!out.is_empty());
                assert!(
                    out.iter().all(|p| !collides(&b, &rules, p.state)),
                    "{out:?}"
                );
                for p in &mut out {
                    p.state.y += 44 - h as i8;
                }
                lists.push(out);
            }
        }
    }
    let (h44, h43) = lists.split_at(4);
    assert_eq!(h44, h43);
    assert!(h44[2].iter().any(|p| p.state.y == 64), "{:?}", h44[2]);
}

// ---------------------------------------------------------------------------------------------------------------
// Test 7: the realtime Controller as the oracle. find_path's inputs are fed to a Controller key by key and the lock
// it requests, scored by Game::lock, must be the placement: same cells, same spin. A bounded search over Controller
// key sequences must not lock anything generate does not list. Handling das 1 / arr 0 / sdf 41 makes DasLeft /
// DasRight / SonicDrop single presses (a SoftDrop is a 1/400-frame press: one row). Gravity 0, or 20G for
// `GenOpts::twenty_g`. Infinite movement, so that neither the lock-reset budget nor lock delay ends the piece while
// the keys are fed (movegen models neither); a piece without hard drop locks by lock delay under a held soft drop.

/// The Controller's rules for a movegen case.
fn controller_rules(rules: &RuleConfig, twenty_g: bool) -> RuleConfig {
    RuleConfig {
        // 20G: client Is20G `GetEffectiveGravity()>=boardheight&&gravitymay20g`; 100 rows per frame land a piece
        // that a rotation lifted over the deepest well within that frame.
        gravity: Ramp::constant(if twenty_g { 100.0 } else { 0.0 }),
        gravity_may_20g: true,
        infinite_movement: true,
        hold: true,
        ..rules.clone()
    }
}

fn oracle_handling() -> realtime::Handling {
    realtime::Handling {
        das: 1.0,
        arr: 0.0,
        sdf: 41.0,
        dcd: 0.0,
        safelock: false,
        cancel: false,
        may20g: true,
        irs: InitialMode::Off,
        ihs: InitialMode::Off,
    }
}

fn key_event(key: Key, down: bool, subframe: f64) -> KeyEvent {
    KeyEvent {
        key,
        down,
        subframe,
        hoisted: false,
    }
}

/// A game and the Controller playing it. `release`: a DAS key still down, released at the start of the next frame.
/// `seed`: the game's, for a `Match` set up the same way (`match_score`).
#[derive(Clone)]
struct Driven {
    game: Game,
    ctl: Controller,
    release: Option<Key>,
    seed: u32,
}

/// What a `Driven` lock comes to: the Controller's request, Game::lock's result, the board after it and the score
/// (drops credited as the request carries them, `Game::credit_drops`).
struct Played {
    req: LockRequest,
    res: LockResult,
    board: Board,
    score: u64,
}

/// `piece` on `board` as `Driven::new` deals it with `seed`, in a one-seat `Match`.
fn seated(board: &Board, rules: &RuleConfig, seed: u32) -> Match {
    let mut m = Match::new(Arc::new(rules.clone()), 1, seed);
    m.game_mut(0).set_board(board.clone());
    m.game_mut(0).hold();
    m
}

/// The seat's score after `Match::lock` of `p`, a placement of the piece `Driven::new` dealt with `seed`.
fn match_score(board: &Board, rules: &RuleConfig, seed: u32, p: Placement) -> u64 {
    let mut m = seated(board, rules, seed);
    m.lock(0, p, rules.allow_hard_drop)
        .unwrap_or_else(|e| panic!("Match::lock {p:?}: {e:?}"));
    m.game(0).score()
}

impl Driven {
    /// `piece` freshly spawned on `board` (under 20G slammed to its floor) and picked up by the Controller; None if
    /// it cannot spawn there. Game has no setter for its piece: a seed that deals `piece` second, then a hold
    /// spawns it on `board`. (No seed below 1000 deals a Z second.)
    fn new(board: &Board, rules: &RuleConfig, piece: Piece) -> Option<Driven> {
        let rules = Arc::new(rules.clone());
        let (seed, mut game) = (1..100_000)
            .map(|seed| (seed, Game::new(Arc::clone(&rules), seed)))
            .find(|(_, g)| g.current().is_some() && g.queue()[0] == piece)?;
        game.set_board(board.clone());
        game.hold();
        game.current()?;
        let mut d = Driven {
            game,
            ctl: Controller::new(&rules, oracle_handling()),
            release: None,
            seed,
        };
        assert!(d.tick(Vec::new()).is_none());
        Some(d)
    }

    /// `piece` spawned on `board` at the end of ARE with the initial rotation `irs` tapped during that ARE (client
    /// tap IRS: `Rotate(e,t=!1){if(this.IsSleep())return void("tap"===this.S.handling.irs&&(this.piece.irs=…))`).
    /// The piece before it is locked on an empty board (`clear`: on a bottom row it completes, so that the ARE is
    /// the line-clear ARE and the clutch is armed), `board` is set during the ARE. None if the rules have no ARE or
    /// the piece does not spawn.
    fn after_are(
        board: &Board,
        rules: &RuleConfig,
        piece: Piece,
        irs: Key,
        clear: bool,
    ) -> Option<Driven> {
        let rules = Arc::new(rules.clone());
        let (seed, mut game) = (1..100_000)
            .map(|seed| (seed, Game::new(Arc::clone(&rules), seed)))
            .find(|(_, g)| g.current().is_some() && g.queue()[0] == piece)?;
        lock_the_first_piece(&mut game, board, clear);
        if game.current().is_some() {
            return None;
        }
        let tap_irs = realtime::Handling {
            irs: InitialMode::Tap,
            ..oracle_handling()
        };
        let mut d = Driven {
            game,
            ctl: Controller::new(&rules, tap_irs),
            release: None,
            seed,
        };
        if d.tick(vec![key_event(irs, true, 0.0), key_event(irs, false, 0.0)])
            .is_some()
        {
            return None;
        }
        for _ in 0..60 {
            if d.ctl.piece().is_some() {
                return Some(d);
            }
            if d.tick(Vec::new()).is_some() {
                return None;
            }
        }
        None
    }

    /// Where a path starts: the game's current piece and the spin it carries (its initial rotation's, `Game::entry`).
    fn start(&self) -> (PieceState, Spin) {
        let spin = self.game.entry().rotation.map_or(Spin::None, |r| r.1);
        (self.game.current().expect("a current piece"), spin)
    }

    fn tick(&mut self, mut events: Vec<KeyEvent>) -> Option<LockRequest> {
        if let Some(k) = self.release.take() {
            events.insert(0, key_event(k, false, 0.0));
        }
        self.ctl.tick(&mut self.game, &events)
    }

    /// One movegen input as one frame of key events; Some if the piece locked.
    fn press(&mut self, input: Input) -> Option<LockRequest> {
        let tap = |key| vec![key_event(key, true, 0.0), key_event(key, false, 0.0)];
        // sdf 41: the client's Fall moves 400 rows per frame while soft drop is held
        let soft = |frames| {
            vec![
                key_event(Key::SoftDrop, true, 0.0),
                key_event(Key::SoftDrop, false, frames),
            ]
        };
        match input {
            Input::Left => self.tick(tap(Key::Left)),
            Input::Right => self.tick(tap(Key::Right)),
            // The key-down shifts once; the end-of-frame ProcessAllShift charges das 1 and arr 0 slides to the wall.
            Input::DasLeft | Input::DasRight => {
                let key = if input == Input::DasLeft {
                    Key::Left
                } else {
                    Key::Right
                };
                let lock = self.tick(vec![key_event(key, true, 0.0)]);
                self.release = Some(key);
                lock
            }
            Input::Cw => self.tick(tap(Key::RotateCw)),
            Input::Ccw => self.tick(tap(Key::RotateCcw)),
            Input::Flip => self.tick(tap(Key::Rotate180)),
            Input::SoftDrop => self.tick(soft(1.0 / 400.0)),
            Input::SonicDrop => self.tick(soft(0.5)),
            Input::HardDrop => self.tick(vec![key_event(Key::HardDrop, true, 0.0)]),
        }
    }

    /// Feeds find_path's `path` (generated with `twenty_g`) and locks. At gravity 0 one input per frame. Under 20G
    /// the path contract (`Input`): the inputs act at subframe 0 of one frame, so that no time passes between them
    /// (DasLeft / DasRight as taps until blocked); SonicDrop presses soft drop and lets the frame end (the piece
    /// comes down), releasing the key at the next frame's start, before the next input.
    fn play(mut self, path: &[Input], twenty_g: bool) -> Played {
        let req = self.send(path, twenty_g);
        self.game.credit_drops(req.soft_rows, req.hard_rows);
        let res = self.game.lock(req.state, req.spin, req.frame, req.hard);
        Played {
            req,
            res,
            board: self.game.board().clone(),
            score: self.game.score(),
        }
    }

    /// Sends `path` as `play` does and returns the Controller's lock (not yet applied to the game). Without hard
    /// drop the final SonicDrop holds soft drop until the piece has landed and lock delay locks it; under 20G the
    /// key is released once the piece has landed (gravity keeps lock delay running), at gravity 0 it stays down
    /// (nothing else runs it).
    fn send(&mut self, path: &[Input], twenty_g: bool) -> LockRequest {
        let (last, keys) = path.split_last().expect("empty path");
        let mut events = Vec::new();
        if twenty_g {
            let tap = |key| [key_event(key, true, 0.0), key_event(key, false, 0.0)];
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
                        for _ in 0..self.game.board().width() {
                            events.extend(tap(key));
                        }
                    }
                    Input::Cw => events.extend(tap(Key::RotateCw)),
                    Input::Ccw => events.extend(tap(Key::RotateCcw)),
                    Input::Flip => events.extend(tap(Key::Rotate180)),
                    Input::SonicDrop => {
                        events.push(key_event(Key::SoftDrop, true, 0.0));
                        let lock = self.tick(std::mem::take(&mut events));
                        assert!(lock.is_none(), "locked in a SonicDrop of {path:?}");
                        events.push(key_event(Key::SoftDrop, false, 0.0));
                    }
                    Input::SoftDrop | Input::HardDrop => panic!("{k:?} inside a 20G path {path:?}"),
                }
            }
        } else {
            for (i, &k) in keys.iter().enumerate() {
                assert!(self.press(k).is_none(), "locked at input {i} of {path:?}");
            }
        }
        if *last == Input::HardDrop {
            events.push(key_event(Key::HardDrop, true, 0.0));
            return self.tick(events).expect("a hard drop locks");
        }
        // without hard drop: soft drop down to the floor, then lock delay
        assert_eq!(*last, Input::SonicDrop);
        events.push(key_event(Key::SoftDrop, true, 0.0));
        let mut lock = self.tick(events);
        if twenty_g && lock.is_none() {
            assert!(self.ctl.falling().is_some_and(|s| try_down(
                self.game.board(),
                self.game.rules(),
                s
            )
            .is_none()));
            lock = self.tick(vec![key_event(Key::SoftDrop, false, 0.0)]);
        }
        for _ in 0..1000 {
            if lock.is_some() {
                break;
            }
            lock = self.tick(Vec::new());
        }
        lock.expect("lock delay locks a grounded piece")
    }

    /// The falling piece as the search tells nodes apart: state, spin and the fractional y.
    fn key(&self) -> (PieceState, Spin, u64) {
        let f = self.ctl.piece().expect("falling piece");
        (f.state, f.spin, f.y.to_bits())
    }
}

/// Plays every placement generate lists along find_path's inputs through the Controller (`Driven::play`): it must
/// lock exactly there with exactly its spin, Game::lock must score that spin and leave the expected board, and with
/// the options `Match::lock` uses (no `no_soft_drop`) the Controller's score (drop rows included) must equal the
/// score `Match::lock` credits for the placement. Returns (locks, spin locks, placements whose path chords keys
/// under 20G: a shift or rotation right after a rotation that left the piece in the air).
fn locks_through_the_controller(
    board: &Board,
    rules: &RuleConfig,
    piece: Piece,
    opts: GenOpts,
    out: &mut Vec<Placement>,
) -> Option<(usize, usize, usize)> {
    let d = Driven::new(board, rules, piece)?;
    Some(plays_every_listed_placement(
        &d,
        board,
        rules,
        opts,
        out,
        &|p| match_score(board, rules, d.seed, p),
    ))
}

/// `locks_through_the_controller` from the piece `d` has (`Driven::start`, its spin included); `match_score` gives
/// the score after `Match::lock` of a placement on the same spawn.
fn plays_every_listed_placement(
    d: &Driven,
    board: &Board,
    rules: &RuleConfig,
    opts: GenOpts,
    out: &mut Vec<Placement>,
    match_score: &dyn Fn(Placement) -> u64,
) -> (usize, usize, usize) {
    let (start, start_spin) = d.start();
    let ctx = || {
        format!(
            "{:?} {:?} 180 {} hard drop {} {opts:?} {start:?} {start_spin:?}\n{}",
            rules.kickset,
            rules.spins,
            rules.allow_180,
            rules.allow_hard_drop,
            board.to_strings().join("\n")
        )
    };
    generate_with_spin(board, rules, start, start_spin, opts, out);
    let (mut locks, mut spins, mut chords) = (0, 0, 0);
    for &p in out.iter() {
        let path = find_path_with_spin(board, rules, start, start_spin, p, opts)
            .unwrap_or_else(|| panic!("no path to {p:?}\n{}", ctx()));
        let played = d.clone().play(&path, opts.twenty_g);
        let req = played.req;
        assert!(
            same_cells(rules, req.state, p.state) && req.spin == p.spin,
            "{p:?} via {path:?}: the Controller locks {:?} {:?}\n{}",
            req.state,
            req.spin,
            ctx()
        );
        assert_eq!(played.res.spin, p.spin, "Game::lock of {p:?}");
        if !played.res.topout {
            assert_eq!(
                played.board.rows(),
                board_after(rules, board, p.state).rows()
            );
        }
        if !opts.no_soft_drop {
            assert_eq!(
                played.score,
                match_score(p),
                "score of {p:?} via {path:?} ({req:?})\n{}",
                ctx()
            );
        }
        locks += 1;
        spins += (p.spin != Spin::None) as usize;
        chords += (opts.twenty_g && twenty_g_chord(board, rules, start, &path)) as usize;
    }
    (locks, spins, chords)
}

/// Whether, under 20G, some input of `path` other than SonicDrop / HardDrop acts on the piece where a rotation left
/// it in the air (no time passes in between: the path contract).
fn twenty_g_chord(b: &Board, rules: &RuleConfig, start: PieceState, path: &[Input]) -> bool {
    let mut s = drop_to_floor(b, rules, start);
    let mut airborne = false;
    for &k in path {
        if airborne && !matches!(k, Input::SonicDrop | Input::HardDrop) {
            return true;
        }
        airborne = false;
        match k {
            Input::Left | Input::Right | Input::DasLeft | Input::DasRight => {
                let dx = if matches!(k, Input::Left | Input::DasLeft) {
                    -1
                } else {
                    1
                };
                while let Some(t) = try_shift(b, rules, s, dx) {
                    s = drop_to_floor(b, rules, t);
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
                s = try_rotate(b, rules, s, dir).unwrap().state;
                airborne = try_down(b, rules, s).is_some();
            }
            _ => s = drop_to_floor(b, rules, s),
        }
    }
    false
}

/// Every placement generate lists locks through the Controller along find_path's inputs, scored as Match::lock
/// scores it (`locks_through_the_controller`); random boards, rules and options.
#[test]
fn every_placement_locks_through_the_controller() {
    let mut rng = Rng::new(8080);
    let mut out = Vec::new();
    let (mut cases, mut locks, mut spins) = (0, 0, 0);
    while cases < 600 {
        let c = random_case(&mut rng);
        // the I5 is dealt only by Quick Play's bags
        let piece = rng.pick(&Piece::ALL);
        let mut rules = controller_rules(&c.rules, c.opts.twenty_g);
        rules.allow_hard_drop = rng.chance(0.85);
        let Some((l, s, _)) =
            locks_through_the_controller(&c.board, &rules, piece, c.opts, &mut out)
        else {
            continue;
        };
        cases += 1;
        locks += l;
        spins += s;
    }
    assert!(
        locks > 20 * cases && spins > cases / 2,
        "{locks} locks ({spins} spins) in {cases} cases"
    );
}

/// Soundness under 20G on small boards with ledges, overhangs and cavities (where rotations kick the piece up and
/// the next key acts on it in the air): every listed placement locks through the Controller along find_path's
/// inputs sent under the path contract, with its spin and with Match::lock's score. Every kick set, 180 on and
/// off, hard drop on and off.
#[test]
fn every_twenty_g_placement_locks_through_the_controller() {
    let mut rng = Rng::new(2020);
    let mut out = Vec::new();
    let (mut cases, mut locks, mut spins, mut chords) = (0, 0, 0, 0);
    while cases < 800 {
        let w = 4 + rng.below(4);
        let board = match rng.below(3) {
            0 => {
                let cave = rng.pick(&Piece::ALL);
                cavity_board(&mut rng, w, cave)
            }
            1 => noise_board(&mut rng, w),
            _ => random_board(&mut rng, w as u8, 20),
        };
        let base = RuleConfig {
            board_width: w as u8,
            kickset: KickSet::ALL[cases % KickSet::ALL.len()],
            spins: rng.pick(&SpinRule::ALL),
            allow_180: rng.chance(0.7),
            allow_hard_drop: rng.chance(0.85),
            ..RuleConfig::default()
        };
        let rules = controller_rules(&base, true);
        let opts = GenOpts {
            twenty_g: true,
            no_soft_drop: rng.chance(0.15),
        };
        let piece = rng.pick(&Piece::ALL);
        let Some((l, s, c)) = locks_through_the_controller(&board, &rules, piece, opts, &mut out)
        else {
            continue;
        };
        cases += 1;
        locks += l;
        spins += s;
        chords += c;
    }
    println!("{locks} locks, {spins} spins, {chords} chorded paths in {cases} cases");
    assert!(
        locks > 5 * cases && spins > cases / 4 && chords > cases / 4,
        "{locks} locks, {spins} spins, {chords} chorded paths in {cases} cases"
    );
}

/// Completeness: on small boards, a breadth-first search over Controller key sequences (every movegen input but the
/// hard drop, up to DEPTH of them, each followed by a hard drop) finds no lock that generate does not list. A lock
/// without a spin needs its cells' None entry, a spin lock an entry of its cells with at least that spin (generate
/// keeps the best spin per cell set).
#[test]
fn controller_key_sequences_lock_only_listed_placements() {
    const DEPTH: usize = 6;
    let mut rng = Rng::new(9090);
    let mut out = Vec::new();
    let (mut cases, mut nodes, mut spin_locks) = (0, 0, 0);
    while cases < 120 {
        let w = 4 + rng.below(3);
        let piece = rng.pick(&Piece::ALL);
        let board = if rng.chance(0.5) {
            let cave = rng.pick(&Piece::ALL);
            cavity_board(&mut rng, w, cave)
        } else {
            noise_board(&mut rng, w)
        };
        let base = RuleConfig {
            board_width: w as u8,
            kickset: rng.pick(&KickSet::ALL),
            spins: rng.pick(&SpinRule::ALL),
            allow_180: rng.chance(0.7),
            ..RuleConfig::default()
        };
        let opts = GenOpts {
            twenty_g: rng.chance(0.2),
            no_soft_drop: false,
        };
        let rules = controller_rules(&base, opts.twenty_g);
        let Some(d) = Driven::new(&board, &rules, piece) else {
            continue;
        };
        generate(&board, &rules, spawn_state(&rules, piece), opts, &mut out);
        cases += 1;
        let (n, s) = key_sequence_closure(d, &rules, &out, DEPTH, &|| {
            format!(
                "{:?} {:?} 180 {} {opts:?} {piece:?}\n{}",
                rules.kickset,
                rules.spins,
                rules.allow_180,
                board.to_strings().join("\n")
            )
        });
        nodes += n;
        spin_locks += s;
    }
    assert!(
        nodes > 50 * cases && spin_locks > cases,
        "{nodes} nodes, {spin_locks} spin locks in {cases} cases"
    );
}

/// The breadth-first search of `controller_key_sequences_lock_only_listed_placements` from `d`: every movegen input
/// but the hard drop as one frame, up to `depth` of them, each node hard-dropped; every lock must be offered by
/// `out`. Returns (nodes, spin locks).
fn key_sequence_closure(
    d: Driven,
    rules: &RuleConfig,
    out: &[Placement],
    depth: usize,
    ctx: &dyn Fn() -> String,
) -> (usize, usize) {
    let (mut nodes, mut spin_locks) = (0, 0);
    let inputs: Vec<Input> = ALPHABET
        .into_iter()
        .filter(|&i| i != Input::Flip || rules.allow_180)
        .collect();
    let mut seen = HashSet::from([d.key()]);
    let mut layer = vec![d];
    for level in 0..=depth {
        let mut next = Vec::new();
        for d in &layer {
            let req = d.clone().press(Input::HardDrop).expect("a hard drop locks");
            assert!(
                offers(rules, out, &req),
                "the Controller locks {:?} {:?}, not listed: {out:?}\n{}",
                req.state,
                req.spin,
                ctx()
            );
            nodes += 1;
            spin_locks += (req.spin != Spin::None) as usize;
            if level == depth {
                continue;
            }
            for &input in &inputs {
                let mut e = d.clone();
                assert!(e.press(input).is_none(), "{input:?} locked");
                if seen.insert(e.key()) {
                    next.push(e);
                }
            }
        }
        layer = next;
    }
    (nodes, spin_locks)
}

/// Whether `out` offers the Controller's lock: a lock without a spin needs its cells' None entry, a spin lock an
/// entry of its cells with at least that spin (generate keeps the best spin per cell set).
fn offers(rules: &RuleConfig, out: &[Placement], req: &LockRequest) -> bool {
    let cs = cell_set(rules, req.state);
    out.iter().any(|p| {
        cell_set(rules, p.state) == cs
            && if req.spin == Spin::None {
                p.spin == Spin::None
            } else {
                p.spin >= req.spin
            }
    })
}

/// A Controller between two key events of a frame: the Driven at the frame's start, the events sent so far in that
/// frame (all at subframe 0, so no time has passed since the first of them), and the shift key held down, if any.
#[derive(Clone)]
struct Chord {
    start: Driven,
    events: Vec<KeyEvent>,
    held: Option<Key>,
}

impl Chord {
    /// The Controller after the frame's events so far, before the frame's end.
    fn now(&self) -> Driven {
        let mut d = self.start.clone();
        let lock = d.ctl.tick_events(&mut d.game, &self.events);
        assert!(lock.is_none(), "{:?} locked", self.events);
        d
    }

    fn then(&self, more: &[KeyEvent], held: Option<Key>) -> Chord {
        let mut events = self.events.clone();
        events.extend_from_slice(more);
        Chord {
            start: self.start.clone(),
            events,
            held,
        }
    }

    /// The falling piece as the search tells nodes apart (state, spin, fractional y) and the held shift key.
    fn key(&self) -> ((PieceState, Spin, u64), Option<Key>) {
        (self.now().key(), self.held)
    }

    /// A hard drop now, in the same subframe.
    fn hard_drop(&self) -> LockRequest {
        let mut events = self.events.clone();
        events.push(key_event(Key::HardDrop, true, 0.0));
        self.start.clone().tick(events).expect("a hard drop locks")
    }

    /// The rest of the frame: time passes (the held shift first, then the fall: client `_ProcessSubframe`
    /// `this.ProcessAllShift(t),this.self.fm.Fall(t)`). Err: lock delay ended the piece.
    fn end_frame(&self) -> Result<Chord, LockRequest> {
        let mut d = self.start.clone();
        match d.tick(self.events.clone()) {
            Some(lock) => Err(lock),
            None => Ok(Chord {
                start: d,
                events: Vec::new(),
                held: self.held,
            }),
        }
    }
}

/// The breadth-first search of `controller_chords_lock_only_listed_placements_at_twenty_g` from `d`, to closure
/// within `steps` steps; every lock must be offered by `out`. Returns (nodes, spin locks).
fn chord_closure(
    d: Driven,
    rules: &RuleConfig,
    out: &[Placement],
    steps: usize,
    ctx: &dyn Fn() -> String,
) -> (usize, usize) {
    let check = |req: &LockRequest| {
        assert!(
            offers(rules, out, req),
            "the Controller locks {:?} {:?}, not listed: {out:?}\n{}",
            req.state,
            req.spin,
            ctx()
        );
    };
    let (mut nodes, mut spin_locks) = (0, 0);
    let mut taps = vec![Key::Left, Key::Right, Key::RotateCw, Key::RotateCcw];
    if rules.allow_180 {
        taps.push(Key::Rotate180);
    }
    let first = Chord {
        start: d,
        events: Vec::new(),
        held: None,
    };
    let mut seen = HashSet::from([first.key()]);
    let mut layer = vec![first];
    for _ in 0..=steps {
        let mut next = Vec::new();
        for c in &layer {
            let req = c.hard_drop();
            check(&req);
            nodes += 1;
            spin_locks += (req.spin != Spin::None) as usize;
            let mut children = Vec::new();
            for &k in &taps {
                if Some(k) != c.held {
                    children
                        .push(c.then(&[key_event(k, true, 0.0), key_event(k, false, 0.0)], c.held));
                }
            }
            match c.held {
                None => {
                    for k in [Key::Left, Key::Right] {
                        children.push(c.then(&[key_event(k, true, 0.0)], Some(k)));
                    }
                }
                Some(k) => children.push(c.then(&[key_event(k, false, 0.0)], None)),
            }
            match c.end_frame() {
                Ok(e) => children.push(e),
                Err(lock) => check(&lock),
            }
            for e in children {
                if seen.insert(e.key()) {
                    next.push(e);
                }
            }
        }
        layer = next;
    }
    assert!(
        layer.is_empty(),
        "no closure within {steps} steps\n{}",
        ctx()
    );
    (nodes, spin_locks)
}

/// The two hand-found boards on which 20G chords were first reproduced: an SRS+ T that a Cw + Left,
/// Ccw + Ccw, Ccw + Ccw sequence of same-subframe pairs locks at cells (0, 1) (0, 2) (0, 3) (1, 2) with a T-spin
/// mini, and an SRS I that Cw, then Cw + Ccw in one frame, stands in column 3 on the block at (3, 2).
fn hand_found_chord_boards() -> [(Board, Piece, RuleConfig); 2] {
    [
        (
            Board::from_strings(&["..###.", "......", ".#..#.", "...#.#", "......", "#.#.##"]),
            Piece::T,
            small_rules(6, SpinRule::TSpins),
        ),
        (
            Board::from_strings(&["...#.#", ".#....", "#.####"]),
            Piece::I,
            RuleConfig {
                board_width: 6,
                kickset: KickSet::Srs,
                spins: SpinRule::TSpins,
                ..RuleConfig::default()
            },
        ),
    ]
}

/// Completeness under 20G with keys that share a subframe. A breadth-first search over Controller key events, run
/// to closure (at most STEPS steps): in the current subframe a tap (shift or rotation, every key event at subframe
/// 0 of the frame, so no gravity acts between them), a shift key pressed and held (with das 1 / arr 0 it slides at
/// the next subframe step, before the fall: client `_ProcessSubframe` `this.ProcessAllShift(t),this.self.fm.Fall(t)`)
/// or released, or the end of the frame (time passes: the held shift, then 100 rows of gravity land the piece). Every
/// node is hard-dropped in its subframe and every lock (lock delay included) must be offered by generate. The
/// hand-found boards first, then small cavity / noise boards with ledges and overhangs, every kick set, every spin
/// rule, 180 on and off.
#[test]
fn controller_chords_lock_only_listed_placements_at_twenty_g() {
    const STEPS: usize = 40;
    let mut rng = Rng::new(4040);
    let mut out = Vec::new();
    let fixed = hand_found_chord_boards();
    let (mut cases, mut nodes, mut spin_locks) = (0, 0, 0);
    while cases < 500 {
        let (board, piece, base) = match fixed.get(cases) {
            Some(f) => f.clone(),
            None => {
                let w = 4 + rng.below(3);
                let board = if rng.chance(0.5) {
                    let cave = rng.pick(&Piece::ALL);
                    cavity_board(&mut rng, w, cave)
                } else {
                    noise_board(&mut rng, w)
                };
                let base = RuleConfig {
                    board_width: w as u8,
                    kickset: KickSet::ALL[cases % KickSet::ALL.len()],
                    spins: rng.pick(&SpinRule::ALL),
                    allow_180: rng.chance(0.7),
                    ..RuleConfig::default()
                };
                (board, rng.pick(&Piece::ALL), base)
            }
        };
        let rules = controller_rules(&base, true);
        let opts = GenOpts {
            twenty_g: true,
            no_soft_drop: false,
        };
        let Some(d) = Driven::new(&board, &rules, piece) else {
            assert!(
                cases >= fixed.len(),
                "hand-found board {cases} cannot spawn"
            );
            continue;
        };
        generate(&board, &rules, spawn_state(&rules, piece), opts, &mut out);
        cases += 1;
        let (n, s) = chord_closure(d, &rules, &out, STEPS, &|| {
            format!(
                "{:?} {:?} 180 {} {piece:?}\n{}",
                rules.kickset,
                rules.spins,
                rules.allow_180,
                board.to_strings().join("\n")
            )
        });
        nodes += n;
        spin_locks += s;
    }
    println!("{nodes} nodes, {spin_locks} spin locks in {cases} cases");
    assert!(
        nodes > 50 * cases && spin_locks > cases,
        "{nodes} nodes, {spin_locks} spin locks in {cases} cases"
    );
}

/// What every spin rule's detection says where the piece can still fall after a rotation: no spin. The client's
/// IsTSpin starts its corner test with the row below (`if(e.bm.IsLegalAtPos(t.falling.type,t.falling.x,
/// t.falling.y+1,t.falling.r))return!1`, y down), its immobility test includes `t.falling.y+1` and `stupid` is
/// `!e.bm.IsLegalAtPos(…,t.falling.y+1,…)` alone, so three or four filled corners make no spin in the air, the
/// 4th-kick flag included. Hence a spin never meets a fall, and keeping it through the hard drop (client Harddrop)
/// or clearing it on a fall (client Fall) give the same lock. Random rotations on random boards, every piece,
/// kickset and rule.
#[test]
fn no_spin_rule_scores_a_rotation_that_can_still_fall() {
    let mut rng = Rng::new(5150);
    let (mut airborne, mut three_corners) = (0, 0);
    for _ in 0..10_000 {
        let w = rng.pick(&[4u8, 6, 10]);
        let board = if rng.chance(0.5) {
            noise_board(&mut rng, w as usize)
        } else {
            random_board(&mut rng, w, 20)
        };
        let mut rules = RuleConfig {
            board_width: w,
            kickset: rng.pick(&KickSet::ALL),
            allow_180: true,
            ..RuleConfig::default()
        };
        // the T half of the time: its corner test is the one that can count three corners in the air
        let piece = if rng.chance(0.5) {
            Piece::T
        } else {
            rng.pick(&PIECES)
        };
        // every free position in and just above the stack
        for rot in 0..4 {
            let c = cells(rules.kickset, piece, rot);
            let (lo, hi) = x_range(c, board.width());
            for x in lo..=hi {
                for y in 0..board.stack_height() as i8 + 4 {
                    let s = PieceState { piece, rot, x, y };
                    if collides(&board, &rules, s) {
                        continue;
                    }
                    for dir in [RotDir::Cw, RotDir::Ccw, RotDir::Flip] {
                        let Some(r) = try_rotate(&board, &rules, s, dir) else {
                            continue;
                        };
                        let t = r.state;
                        if try_down(&board, &rules, t).is_none() {
                            continue;
                        }
                        airborne += 1;
                        // corners of the T's 3×3 box (SRS / SRS+: no additional offsets)
                        if piece == Piece::T
                            && matches!(rules.kickset, KickSet::Srs | KickSet::SrsPlus)
                        {
                            let (x, y) = (t.x as i32, t.y as i32);
                            let filled = [(x, y), (x + 2, y), (x, y - 2), (x + 2, y - 2)]
                                .iter()
                                .filter(|&&(cx, cy)| board.occupied(cx, cy))
                                .count();
                            three_corners += (filled >= 3) as usize;
                        }
                        for spins in SpinRule::ALL {
                            rules.spins = spins;
                            for fin in [false, true] {
                                assert_eq!(
                                    detect_spin(&board, &rules, t, fin),
                                    Spin::None,
                                    "{spins:?} fin {fin} {t:?} after {dir:?} from {s:?}\n{}",
                                    board.to_strings().join("\n")
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        airborne > 1_000_000 && three_corners > 200,
        "{airborne} airborne rotations, {three_corners} T with three corners"
    );
}

/// Rows 4..0 of the hand-built boards: a ceiling with a one-cell gap in column 4 and a block at (3, 2). Under the
/// ceiling the T turns from rot 2 at (3, 4) CCW in place into rot 1 at (3, 4): cells (4,4) (4,3) (5,3) (4,2),
/// corners (3,4) (5,4) (3,2) filled, (5,2) free (front corners (5,4) (5,2): one filled, so the corner rule says
/// mini). On AIR the cell under its stem, (4,1), is free and the T can still fall; on GROUNDED it is filled.
const AIR: [&str; 5] = [
    "####.#....",
    "..........",
    "...#......",
    "..........",
    "..........",
];
const GROUNDED: [&str; 5] = [
    "####.#....",
    "..........",
    "...#......",
    "....#.....",
    "..........",
];

/// From the spawn (rot 0 at (3, 22)) to rot 2 at (3, 4) under the ceiling: Flip, three Rights to x 6 (column 6-8
/// are open), 18 one-row soft drops, three Lefts.
fn under_the_ceiling() -> Vec<Input> {
    let mut path = vec![Input::Flip];
    path.extend([Input::Right; 3]);
    path.extend([Input::SoftDrop; 18]);
    path.extend([Input::Left; 3]);
    path
}

/// A T rotated where three corners are filled while it can still fall scores nothing, under every spin rule, and
/// locks without a spin whether it is then hard-dropped (client Harddrop keeps the flags, but none were set) or
/// soft-dropped first; the same rotation with the T grounded scores the rule's spin, which the hard drop keeps.
/// Controller, movegen (generate, find_path) and Game::lock agree on every case.
#[test]
fn rotation_with_three_corners_scores_only_when_grounded() {
    let air_rot = PieceState {
        piece: Piece::T,
        rot: 1,
        x: 3,
        y: 4,
    };
    let landed = PieceState { y: 2, ..air_rot };
    for spins in SpinRule::ALL {
        let rules = controller_rules(&srs_plus(spins), false);
        let grounded_spin = match spins {
            SpinRule::None => Spin::None,
            SpinRule::Stupid => Spin::Full,
            // three corners, one front corner, in place (no 4th kick): mini; immobile, so the "+" rules agree
            _ => Spin::Mini,
        };
        for (rows, at, endings) in [
            (
                AIR,
                landed,
                vec![
                    vec![Input::HardDrop],
                    vec![Input::SoftDrop, Input::HardDrop],
                ],
            ),
            (GROUNDED, air_rot, vec![vec![Input::HardDrop]]),
        ] {
            let b = Board::from_strings(&rows);
            let grounded = rows == GROUNDED;
            let expected = if grounded { grounded_spin } else { Spin::None };
            assert_eq!(
                detect_spin(&b, &rules, air_rot, false),
                expected,
                "{spins:?}"
            );
            if !grounded {
                // not even the 4th-kick upgrade scores in the air
                assert_eq!(
                    detect_spin(&b, &rules, air_rot, true),
                    Spin::None,
                    "{spins:?}"
                );
            }
            let d = Driven::new(&b, &rules, Piece::T).unwrap();
            let mut ps = Vec::new();
            generate(
                &b,
                &rules,
                spawn_state(&rules, Piece::T),
                GenOpts::default(),
                &mut ps,
            );
            let target = Placement {
                state: at,
                spin: expected,
            };
            assert!(
                ps.contains(&target),
                "{spins:?} grounded {grounded}: {ps:?}"
            );
            if grounded && expected != Spin::None {
                // the spin is the only way into the pocket: no None entry for these cells
                assert!(!ps.iter().any(|p| p.state == at && p.spin == Spin::None));
            }
            for ending in endings {
                let mut path = under_the_ceiling();
                path.push(Input::Ccw);
                path.extend(ending);
                let mut probe = d.clone();
                for &k in &path[..path.len() - 1] {
                    assert!(probe.press(k).is_none());
                }
                if path[path.len() - 2] == Input::Ccw {
                    let f = probe.ctl.piece().unwrap();
                    assert_eq!((f.state, f.spin), (air_rot, expected), "{spins:?}");
                }
                let Played { req, res, .. } = d.clone().play(&path, false);
                assert_eq!(
                    (req.state, req.spin, res.spin),
                    (at, expected, expected),
                    "{spins:?} grounded {grounded} {path:?}"
                );
            }
            let path = find_path(
                &b,
                &rules,
                spawn_state(&rules, Piece::T),
                target,
                GenOpts::default(),
            )
            .unwrap();
            let Played { req, res, .. } = d.clone().play(&path, false);
            assert!(
                same_cells(&rules, req.state, at) && req.spin == expected && res.spin == expected,
                "{spins:?} {path:?}: {req:?}"
            );
        }
    }
}

/// The 4th-kick upgrade through the Controller: a T whose last rotation used the 4th kick entry ends where the corner
/// rule alone says mini (one front corner); generate lists only the full entry for these cells (no other way in),
/// and the Controller locks it full along find_path's inputs.
#[test]
fn fourth_kick_upgrade_survives_the_hard_drop_in_the_controller() {
    let rules = controller_rules(&small_rules(6, SpinRule::TSpins), false);
    let b = Board::from_strings(&["...#.#", "#..##.", "#...##", "..#.##", "##..#.", "#...#."]);
    let at = PieceState {
        piece: Piece::T,
        rot: 3,
        x: 2,
        y: 2,
    };
    assert_eq!(detect_spin(&b, &rules, at, false), Spin::Mini);
    let ps = gen(&b, &rules, Piece::T, GenOpts::default());
    let listed: Vec<Spin> = ps
        .iter()
        .filter(|p| p.state == at)
        .map(|p| p.spin)
        .collect();
    assert_eq!(listed, [Spin::Full]);
    let target = Placement {
        state: at,
        spin: Spin::Full,
    };
    let start = spawn_state(&rules, Piece::T);
    let path = find_path(&b, &rules, start, target, GenOpts::default()).unwrap();
    let d = Driven::new(&b, &rules, Piece::T).unwrap();
    let Played { req, res, .. } = d.play(&path, false);
    assert_eq!(
        (req.state, req.spin, res.spin),
        (at, Spin::Full, Spin::Full)
    );
}

/// The hand-found 20G chords are listed. The keys that reproduced them (same-subframe pairs: no Fall
/// between them, client `_ProcessSubframe(e){if(e<=this.S.subframe)return; … this.self.fm.Fall(t)`; a rotation is
/// not followed by SlamToFloor, whose callers are Next and _InternalShift) lock (cells, spin) pairs that generate now
/// offers; find_path's path to them chords keys after a rotation that left the piece in the air, and the Controller
/// locks the same cells and spin along it, sent under the path contract. The same keys one per frame (gravity
/// lands the piece between them) lock a listed placement as well.
#[test]
fn the_hand_found_twenty_g_chords_are_listed() {
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    let tap = |k| [key_event(k, true, 0.0), key_event(k, false, 0.0)];
    let frames_t: [&[Key]; 3] = [
        &[Key::RotateCw, Key::Left],
        &[Key::RotateCcw, Key::RotateCcw],
        &[Key::RotateCcw, Key::RotateCcw],
    ];
    let frames_i: [&[Key]; 2] = [&[Key::RotateCw], &[Key::RotateCw, Key::RotateCcw]];
    let expected = [
        (vec![(0, 1), (0, 2), (0, 3), (1, 2)], Spin::Mini),
        (vec![(3, 3), (3, 4), (3, 5), (3, 6)], Spin::None),
    ];
    for (((b, piece, base), frames), (cells_at, spin)) in hand_found_chord_boards()
        .into_iter()
        .zip([&frames_t[..], &frames_i[..]])
        .zip(expected)
    {
        let rules = controller_rules(&base, true);
        let listed = gen(&b, &rules, piece, opts);
        let lock = |same_subframe: bool| {
            let mut d = Driven::new(&b, &rules, piece).unwrap();
            for keys in frames {
                if same_subframe {
                    let events = keys.iter().flat_map(|&k| tap(k)).collect();
                    assert!(d.tick(events).is_none());
                } else {
                    for &k in keys.iter() {
                        assert!(d.tick(tap(k).to_vec()).is_none());
                    }
                }
            }
            d.press(Input::HardDrop).expect("a hard drop locks")
        };
        let chord = lock(true);
        assert_eq!(
            (cell_set(&rules, chord.state), chord.spin),
            (cells_at, spin),
            "{piece:?}"
        );
        let target = *listed
            .iter()
            .find(|p| same_cells(&rules, p.state, chord.state) && p.spin == chord.spin)
            .unwrap_or_else(|| panic!("{chord:?} not listed: {listed:?}"));
        let start = spawn_state(&rules, piece);
        let path = find_path(&b, &rules, start, target, opts).unwrap();
        assert!(twenty_g_chord(&b, &rules, start, &path), "{path:?}");
        let d = Driven::new(&b, &rules, piece).unwrap();
        let played = d.play(&path, true);
        assert!(
            same_cells(&rules, played.req.state, target.state) && played.req.spin == spin,
            "{path:?}: {:?}",
            played.req
        );
        assert!(offers(&rules, &listed, &lock(false)));
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The 20G rules one by one, each on a board found by search and checked through the Controller: under 20G the
// inputs of a path act without time passing between them (one subframe), a shift slams, a rotation leaves the
// piece where its kick put it, and SonicDrop lets time pass. The boards are given top-down to row 0.

/// A 20G case: `target` is listed (fast path and reference agree), find_path's path to it is exactly `path`, and the
/// Controller, sent `path` under the path contract, locks its cells with its spin, scored as Match::lock scores it.
fn twenty_g_case(
    rows: &[&str],
    base: RuleConfig,
    piece: Piece,
    target: Placement,
    path: &[Input],
) -> (Board, RuleConfig, LockRequest) {
    let b = Board::from_strings(rows);
    let rules = controller_rules(
        &RuleConfig {
            board_width: b.width() as u8,
            ..base
        },
        true,
    );
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    let listed = gen(&b, &rules, piece, opts);
    assert!(listed.contains(&target), "{target:?} not in {listed:?}");
    let start = spawn_state(&rules, piece);
    assert_eq!(
        find_path(&b, &rules, start, target, opts).as_deref(),
        Some(path)
    );
    let d = Driven::new(&b, &rules, piece).unwrap();
    let played = d.clone().play(path, true);
    assert!(
        same_cells(&rules, played.req.state, target.state) && played.req.spin == target.spin,
        "{:?}",
        played.req
    );
    assert_eq!(played.score, match_score(&b, &rules, d.seed, target));
    (b, rules, played.req)
}

/// The Controller's lock when the keys of `path` (its final drop aside) go one per frame, so that gravity lands
/// the piece after each of them.
fn one_per_frame(b: &Board, rules: &RuleConfig, piece: Piece, path: &[Input]) -> LockRequest {
    let mut d = Driven::new(b, rules, piece).unwrap();
    for &k in &path[..path.len() - 1] {
        assert!(d.press(k).is_none());
    }
    d.press(Input::HardDrop).expect("a hard drop locks")
}

/// Whether `req` locks `target`: the same cells and spin.
fn locks(rules: &RuleConfig, req: &LockRequest, target: Placement) -> bool {
    same_cells(rules, req.state, target.state) && req.spin == target.spin
}

/// A rotation leaves the piece where its kick put it, and the next rotation is tried from there with its own kicks:
/// the SRS-X I turned Cw is kicked into column 1 with a free row under it, and the 180 from that height kicks it
/// onto the block at (0, 2) (`stupid`: grounded after a rotation, so a spin). With a frame between the two (gravity
/// lands the I after the first) it locks elsewhere. A hard drop from the kicked position lands the piece and scores the rows it fell.
#[test]
fn twenty_g_rotation_stays_where_its_kick_put_it() {
    let base = RuleConfig {
        kickset: KickSet::SrsX,
        spins: SpinRule::Stupid,
        ..RuleConfig::default()
    };
    let target = Placement {
        state: PieceState {
            piece: Piece::I,
            rot: 1,
            x: -2,
            y: 6,
        },
        spin: Spin::Full,
    };
    let path = [Input::Cw, Input::Flip, Input::HardDrop];
    let rows = ["#...#", "..##.", "..#.#"];
    let (b, rules, _) = twenty_g_case(&rows, base, Piece::I, target, &path);
    let spaced = one_per_frame(&b, &rules, Piece::I, &path);
    assert!(!locks(&rules, &spaced, target), "{spaced:?}");
    // Cw alone: the I is in the air, and the hard drop scores its fall
    let mut d = Driven::new(&b, &rules, Piece::I).unwrap();
    let mut events = vec![
        key_event(Key::RotateCw, true, 0.0),
        key_event(Key::RotateCw, false, 0.0),
    ];
    let kicked = {
        let mut probe = d.clone();
        assert!(probe.ctl.tick_events(&mut probe.game, &events).is_none());
        probe.ctl.falling().unwrap()
    };
    let landed = drop_to_floor(&b, &rules, kicked);
    assert!(landed.y < kicked.y, "{kicked:?}");
    events.push(key_event(Key::HardDrop, true, 0.0));
    let req = d.tick(events).unwrap();
    assert_eq!(
        (req.state, req.spin, req.hard_rows),
        (landed, Spin::None, (kicked.y - landed.y) as u32)
    );
}

/// A tap shift from where a rotation left the piece moves one cell at that height (if legal) and then slams (client
/// _InternalShift `…Is20G()&&this.self.fm.SlamToFloor()`): with no kick table (KickSet::None) the T turns Cw in place,
/// its stem over the free cell (2, 5), and Right at that height sets it on the block at (3, 4); a frame between the
/// two keys lets it fall first and lock elsewhere.
#[test]
fn twenty_g_shift_from_the_air_moves_at_that_height_then_slams() {
    let base = RuleConfig {
        kickset: KickSet::None,
        spins: SpinRule::Stupid,
        allow_180: false,
        ..RuleConfig::default()
    };
    let target = Placement {
        state: PieceState {
            piece: Piece::T,
            rot: 1,
            x: 2,
            y: 7,
        },
        spin: Spin::None,
    };
    let path = [Input::Cw, Input::Right, Input::HardDrop];
    let rows = [".#..#", "...#.", ".....", ".#...", "#...#", "...#."];
    let (b, rules, _) = twenty_g_case(&rows, base, Piece::T, target, &path);
    let spaced = one_per_frame(&b, &rules, Piece::T, &path);
    assert!(!locks(&rules, &spaced, target), "{spaced:?}");
}

/// DasLeft from where a rotation's kick left the piece: shift and slam, repeated until blocked (the first shift at
/// the kicked height, the rest on the floor): the NRS J turned Ccw in place is in the air, DasLeft moves it one
/// column at that height, slams it and slides it one more column on the floor; a frame between the keys locks it
/// elsewhere.
#[test]
fn twenty_g_das_from_the_air_shifts_and_slams_until_blocked() {
    let base = RuleConfig {
        kickset: KickSet::Nrs,
        spins: SpinRule::AllMiniPlus,
        allow_180: false,
        ..RuleConfig::default()
    };
    let target = Placement {
        state: PieceState {
            piece: Piece::J,
            rot: 1,
            x: -2,
            y: 6,
        },
        spin: Spin::None,
    };
    let path = [Input::Ccw, Input::DasLeft, Input::HardDrop];
    let rows = ["...#", ".#..", "##..", "#.#.", ".###", "####"];
    let (b, rules, _) = twenty_g_case(&rows, base, Piece::J, target, &path);
    let spaced = one_per_frame(&b, &rules, Piece::J, &path);
    assert!(!locks(&rules, &spaced, target), "{spaced:?}");
}

/// SonicDrop is time passing: the old 20G meaning "rotate, land, rotate" is written Ccw, SonicDrop, Cw. On the board
/// of the shift test the L reaches rot 0 at (1, 2) only that way (the same two rotations in one subframe end
/// elsewhere), and SonicDrop scores its rows as the soft-drop key does.
#[test]
fn twenty_g_sonic_drop_lets_time_pass() {
    let target = Placement {
        state: PieceState {
            piece: Piece::L,
            rot: 0,
            x: 1,
            y: 2,
        },
        spin: Spin::None,
    };
    let path = [Input::Ccw, Input::SonicDrop, Input::Cw, Input::HardDrop];
    let rows = ["#.#...", "....##", "..#..#"];
    let (b, rules, req) = twenty_g_case(&rows, srs_plus(SpinRule::TSpins), Piece::L, target, &path);
    assert!(req.soft_rows > 0, "{req:?}");
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    let chord = Driven::new(&b, &rules, Piece::L)
        .unwrap()
        .play(&[Input::Ccw, Input::Cw, Input::HardDrop], true)
        .req;
    assert!(!same_cells(&rules, chord.state, target.state), "{chord:?}");
    // no_soft_drop changes nothing under 20G: time passes whether or not the key is pressed
    let mut no_soft = Vec::new();
    let start = spawn_state(&rules, Piece::L);
    generate(
        &b,
        &rules,
        start,
        GenOpts {
            no_soft_drop: true,
            ..opts
        },
        &mut no_soft,
    );
    assert_eq!(no_soft, gen(&b, &rules, Piece::L, opts));
}

/// The 4th-kick flag (client IsTSpin `3===falling.kick`, the mini→full upgrade) belongs to the last rotation, and a
/// rotation in the air scores nothing. ASC T: Cw kicks it into the air, and Ccw from that height takes the 4th kick
/// into the pocket: full. SRS-X T: the 180 takes the 4th kick but leaves the T in the air; Cw from there kicks it into a
/// pocket with one front corner: mini, not full.
#[test]
fn twenty_g_fourth_kick_flag_belongs_to_the_last_rotation() {
    let t = |rot, x, y, spin| Placement {
        state: PieceState {
            piece: Piece::T,
            rot,
            x,
            y,
        },
        spin,
    };
    let base = |kickset| RuleConfig {
        kickset,
        spins: SpinRule::TSpins,
        ..RuleConfig::default()
    };
    let full = t(0, 1, 1, Spin::Full);
    let path = [Input::Cw, Input::Ccw, Input::HardDrop];
    let rows = ["...#", "##..", "##..", "#..."];
    let (b, rules, _) = twenty_g_case(&rows, base(KickSet::Asc), Piece::T, full, &path);
    let r = try_rotate(
        &b,
        &rules,
        drop_to_floor(&b, &rules, spawn_state(&rules, Piece::T)),
        RotDir::Cw,
    )
    .unwrap();
    assert!(
        try_down(&b, &rules, r.state).is_some(),
        "Cw leaves the T in the air"
    );
    assert!(
        try_rotate(&b, &rules, r.state, RotDir::Ccw)
            .unwrap()
            .fin_or_tst
    );
    let mini = t(3, 4, 3, Spin::Mini);
    let path = [Input::Flip, Input::Cw, Input::HardDrop];
    let rows = ["....#.", "#.#...", "......", "#....#"];
    let (b, rules, _) = twenty_g_case(&rows, base(KickSet::SrsX), Piece::T, mini, &path);
    let first = try_rotate(
        &b,
        &rules,
        drop_to_floor(&b, &rules, spawn_state(&rules, Piece::T)),
        RotDir::Flip,
    )
    .unwrap();
    assert!(first.fin_or_tst && try_down(&b, &rules, first.state).is_some());
    assert_eq!(detect_spin(&b, &rules, first.state, true), Spin::None);
    assert!(
        !try_rotate(&b, &rules, first.state, RotDir::Cw)
            .unwrap()
            .fin_or_tst
    );
}

/// Without hard drop a chorded placement ends with SonicDrop: the piece comes down (here it is already grounded)
/// and locks by lock delay with the spin of the last rotation; the hand-found T board.
#[test]
fn twenty_g_chord_without_hard_drop_locks_by_lock_delay() {
    let [(rows_board, piece, base), _] = hand_found_chord_boards();
    let rows = rows_board.to_strings();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let base = RuleConfig {
        allow_hard_drop: false,
        ..base
    };
    let rules = controller_rules(&base, true);
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    let listed = gen(&rows_board, &rules, piece, opts);
    let target = *listed
        .iter()
        .find(|p| {
            cell_set(&rules, p.state) == [(0, 1), (0, 2), (0, 3), (1, 2)] && p.spin == Spin::Mini
        })
        .expect("the chord placement is listed");
    let path = find_path(
        &rows_board,
        &rules,
        spawn_state(&rules, piece),
        target,
        opts,
    )
    .unwrap();
    assert_eq!(path.last(), Some(&Input::SonicDrop));
    let (_, _, req) = twenty_g_case(&rows, base, piece, target, &path);
    assert!(!req.hard);
}

/// The topmost matrix row stays closed with the airborne layer: on boards stacked to two to four rows under the top
/// (every piece, kick set and 180 setting, from every start resting on the stack or one row above it: no piece
/// spawns there), no 20G placement has a cell in that row, and the fast path, the reference and the brute force
/// agree.
#[test]
fn the_top_row_stays_closed_under_twenty_g() {
    let mut rng = Rng::new(6464);
    let mut out = Vec::new();
    let (mut listed, mut kicked_up) = (0, 0);
    for case in 0..64 {
        let w = 4 + rng.below(3);
        let mut b = Board::new(w as u8, 20);
        let top = b.total_rows() - 1;
        for _ in 0..top - 2 - rng.below(3) {
            let hole = 1 + rng.below(2) as u8;
            b.insert_garbage(rng.below(w + 1 - hole as usize) as u8, hole, 1);
        }
        let rules = RuleConfig {
            board_width: w as u8,
            kickset: KickSet::ALL[case % KickSet::ALL.len()],
            spins: rng.pick(&SpinRule::ALL),
            allow_180: case % 2 == 0,
            ..RuleConfig::default()
        };
        let opts = GenOpts {
            twenty_g: true,
            no_soft_drop: false,
        };
        for piece in PIECES {
            for lift in 0..2 {
                for start in starts_above_stack(&b, &rules, piece, lift) {
                    let bf = check_against_brute(&b, &rules, start, opts);
                    generate(&b, &rules, start, opts, &mut out);
                    for p in &out {
                        assert!(
                            cell_set(&rules, p.state)
                                .iter()
                                .all(|c| (c.1 as usize) < top),
                            "{p:?}"
                        );
                    }
                    listed += out.len();
                    kicked_up += bf.all.iter().filter(|l| l.0.y > start.y).count();
                }
            }
        }
    }
    assert!(
        listed > 1000 && kicked_up > 10,
        "{listed} placements, {kicked_up} above the start"
    );
}

/// The initial rotation (IRS) is not a path input: it is pressed before the piece exists (tap mode: while the
/// piece sleeps, i.e. during ARE, client `Rotate(e,t=!1){if(this.IsSleep())return void("tap"===this.S.handling.irs&&
/// (this.piece.irs=…))`; hold mode: held as Next runs), and Next applies it with its kicks at the spawn height
/// before the 20G slam (`0!==i.irs&&(this.Rotate(i.irs,!0),i.irs=0), … this.Is20G()&&this.SlamToFloor()`). So the
/// piece a path starts from, the game's current piece, is already rotated and slammed: here the T, tapped Cw during
/// ARE, comes out turned at the spawn height and slammed in that column (not slammed and then turned on the floor),
/// and generate / find_path from that start list and reach the Controller's lock.
#[test]
fn twenty_g_initial_rotation_is_part_of_the_start() {
    let base = RuleConfig {
        are: 6,
        ..srs_plus(SpinRule::TSpins)
    };
    let rules = Arc::new(controller_rules(&base, true));
    let board = Board::from_strings(&["....##....", "....##....", "....#.....", "#...#....#"]);
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    // a seed that deals the T third: a hold spawns the second piece on the board, which is hard-dropped
    let (mut game, seed) = (1..100_000)
        .map(|seed| (Game::new(Arc::clone(&rules), seed), seed))
        .find(|(g, _)| g.queue()[1] == Piece::T)
        .unwrap();
    game.set_board(board);
    game.hold();
    let tap_mode = realtime::Handling {
        irs: InitialMode::Tap,
        ..oracle_handling()
    };
    let mut ctl = Controller::new(&rules, tap_mode);
    let lock = |game: &mut Game, ctl: &mut Controller, req: LockRequest| {
        let res = game.lock(req.state, req.spin, req.frame, req.hard);
        ctl.after_lock(game, &res);
        assert!(ctl.resume(game).is_none());
    };
    // the piece before the T: hard drop, then Cw tapped during ARE
    let req = ctl
        .tick(&mut game, &[key_event(Key::HardDrop, true, 0.0)])
        .unwrap();
    lock(&mut game, &mut ctl, req);
    assert!(game.current().is_none(), "ARE (seed {seed})");
    let tap = [
        key_event(Key::RotateCw, true, 0.0),
        key_event(Key::RotateCw, false, 0.0),
    ];
    assert!(ctl.tick(&mut game, &tap).is_none());
    while game.current().is_none() {
        assert!(ctl.tick(&mut game, &[]).is_none());
    }
    let b = game.board().clone();
    let spawn = spawn_state(&rules, Piece::T);
    let irs = drop_to_floor(
        &b,
        &rules,
        try_rotate(&b, &rules, spawn, RotDir::Cw).unwrap().state,
    );
    let on_floor = try_rotate(&b, &rules, drop_to_floor(&b, &rules, spawn), RotDir::Cw).unwrap();
    let start = game.current().unwrap();
    assert_eq!((start, ctl.falling()), (irs, Some(irs)));
    assert!(!same_cells(
        &rules,
        drop_to_floor(&b, &rules, on_floor.state),
        irs
    ));
    let req = ctl
        .tick(&mut game, &[key_event(Key::HardDrop, true, 0.0)])
        .unwrap();
    let mut listed = Vec::new();
    generate(&b, &rules, start, opts, &mut listed);
    assert!(offers(&rules, &listed, &req), "{req:?}: {listed:?}");
    let target = Placement {
        state: req.state,
        spin: req.spin,
    };
    assert_eq!(
        find_path(&b, &rules, start, target, opts),
        Some(vec![Input::HardDrop])
    );
}

// ---------------------------------------------------------------------------------------------------------------
// The start's own spin: the initial rotation (IRS) can leave the new piece with a spin, which a hard drop keeps.

/// The piece before the spawn that `Driven::after_are` and `match_score_after_are` make: hard-dropped on an empty
/// board (with `clear`, on a bottom row it completes: the ARE is then the line-clear ARE and the clutch is armed),
/// then `board` is set during the ARE.
fn lock_the_first_piece(game: &mut Game, board: &Board, clear: bool) {
    let rules = game.rules().clone();
    let first = game.current().expect("a first piece");
    let mut pre = game.board().clone();
    let floor = drop_to_floor(&pre, &rules, first);
    if clear {
        let row0 = cell_set(&rules, floor)
            .iter()
            .filter(|c| c.1 == 0)
            .fold(0, |r, c| r | 1 << c.0);
        pre.set_row(0, pre.full_row() & !row0, true);
        game.set_board(pre);
    }
    let res = game.lock(floor, Spin::None, 0, true);
    // without `clear` a piece that fills the bottom row alone (an I on a 4-wide board) clears it too
    assert!(res.lines > 0 || !clear);
    game.set_board(board.clone());
}

/// The seat's score after `Match::lock` of `p` on the spawn `d` = `Driven::after_are(board, rules, _, irs, clear)`
/// came to: a one-seat Match with the same seed, first piece, board and initial rotation, run to the same frame.
fn match_score_after_are(
    board: &Board,
    rules: &RuleConfig,
    d: &Driven,
    irs: Key,
    clear: bool,
    p: Placement,
) -> u64 {
    let mut m = Match::new(Arc::new(rules.clone()), 1, d.seed);
    let g = m.game_mut(0);
    lock_the_first_piece(g, board, clear);
    // the client ignores the 180 key when 180 is off, for the initial rotation too
    let rotation = match irs {
        Key::RotateCw => 1,
        Key::Rotate180 if rules.allow_180 => 2,
        Key::Rotate180 => 0,
        _ => 3,
    };
    g.set_initial(Initial {
        rotation,
        ..g.initial()
    });
    m.advance_to(d.game.frame());
    assert_eq!(
        (m.game(0).current(), m.game(0).entry()),
        (d.game.current(), d.game.entry())
    );
    m.lock(0, p, rules.allow_hard_drop)
        .unwrap_or_else(|e| panic!("Match::lock {p:?}: {e:?}"));
    m.game(0).score()
}

/// Rows given top to bottom, ending at row 0, on a board of the given height.
fn board_of(height: u8, rows_top_to_bottom: &[&str]) -> Board {
    let mut b = Board::new(rows_top_to_bottom[0].len() as u8, height);
    for (y, row) in rows_top_to_bottom.iter().rev().enumerate() {
        let bits = row
            .chars()
            .enumerate()
            .filter(|c| c.1 != '.')
            .fold(0, |r, (x, _)| r | 1 << x);
        b.set_row(y, bits, true);
    }
    b
}

/// A stack reaching the spawn rows (height − 3 to height + 2 rows with one or two holes each, a few cells above).
fn high_board(rng: &mut Rng, w: usize, h: usize) -> Board {
    let mut b = Board::new(w as u8, h as u8);
    let top = h - 3 + rng.below(6);
    let full = b.full_row();
    for y in 0..top {
        let mut r = full & !(1 << rng.below(w));
        if rng.chance(0.3) {
            r &= !(1 << rng.below(w));
        }
        b.set_row(y, r, true);
    }
    for _ in 0..rng.below(4) {
        let y = top + rng.below(3);
        let r = b.row(y) | 1 << rng.below(w);
        if r != full {
            b.set_row(y, r, true);
        }
    }
    b
}

/// Hand-found spawns where a tapped initial rotation leaves the T with a spin at the spawn
/// height (height 8, ARE 5): SRS-X T-spins 20G Cw, rot 1 (0, 11) mini, which generate listed only as a spin-less
/// [HardDrop]; SRS-X T-spins 20G Ccw, rot 3 (0, 10) full, not listed; SRS T-spins gravity 0 Cw, rot 1 (−1, 11) full,
/// not listed. (board, rules, 20G, key, clear)
fn hand_found_irs_spawns() -> [(Board, RuleConfig, bool, Key, bool); 3] {
    let rules = |w: usize, kickset| RuleConfig {
        board_width: w as u8,
        board_height: 8,
        kickset,
        spins: SpinRule::TSpins,
        are: 5,
        line_clear_are: 5,
        ..RuleConfig::default()
    };
    [
        (
            board_of(
                8,
                &[
                    "..G..", "G....", ".....", "G.GGG", "GGG.G", "GGG.G", "G.GGG", "GG.GG",
                    "G.GGG", "G.GGG", ".GGGG", ".GGGG", "G.GGG",
                ],
            ),
            rules(5, KickSet::SrsX),
            true,
            Key::RotateCw,
            false,
        ),
        (
            board_of(
                8,
                &[
                    "..G.", "G...", "..G.", "G.GG", ".GGG", "GG.G", "G.GG", ".GG.", "GG..", ".GGG",
                    "GG..", "GGG.",
                ],
            ),
            rules(4, KickSet::SrsX),
            true,
            Key::RotateCcw,
            false,
        ),
        (
            board_of(
                8,
                &[
                    ".G..", "..G.", ".GGG", "GG.G", ".GGG", "GG.G", ".GG.", ".G.G", ".GGG", ".GGG",
                    "G.GG", "GG.G",
                ],
            ),
            rules(4, KickSet::Srs),
            false,
            Key::RotateCw,
            false,
        ),
    ]
}

/// The initial rotation's spin is the start's: Next applies the initial rotation through Rotate, and
/// _InternalRotate sets the spin from IsTSpin for it too (`0!==i.irs&&(this.Rotate(i.irs,!0),i.irs=0)`; `const
/// c=this.self.rbm.IsTSpin();if(c?l.flags|=N.ROTATION_SPIN|…`); a spin needs a grounded piece, so the 20G slam does
/// not move it, and neither SlamToFloor nor Harddrop clears the flags. From `Game::current` with the spin
/// `Game::entry` records, generate_with_spin lists exactly what the Controller can lock: every listed placement
/// locks along find_path_with_spin's inputs with its spin and with Match::lock's score (soundness), and the
/// Controller's closure from that spawn (chords under 20G, key sequences at gravity 0) locks nothing unlisted
/// (completeness). Tap IRS during ARE (the line-clear ARE, clutch armed, in half the cases) on stacks reaching the
/// spawn rows: the hand-found spawns first, then random ones, every kick set, every spin rule, gravity 0 and 20G.
#[test]
fn the_initial_rotations_spin_is_carried_by_the_start() {
    let fixed = hand_found_irs_spawns();
    let mut rng = Rng::new(7171);
    let (mut out, mut reference) = (Vec::new(), Vec::new());
    let (mut spawns, mut spun, mut clutched, mut locks, mut nodes) = (0, 0, 0, 0, 0);
    for case in 0.. {
        if spun >= 40 {
            break;
        }
        assert!(
            case < 20_000,
            "{spun} spins at the spawn in {spawns} spawns"
        );
        let (board, base, twenty_g, irs, clear) = match fixed.get(case) {
            Some(c) => c.clone(),
            None => {
                let w = 4 + rng.below(3);
                let base = RuleConfig {
                    board_width: w as u8,
                    board_height: 8,
                    kickset: KickSet::ALL[case % KickSet::ALL.len()],
                    spins: rng.pick(&SpinRule::ALL),
                    allow_180: rng.chance(0.7),
                    allow_hard_drop: rng.chance(0.85),
                    are: 5,
                    line_clear_are: 5,
                    ..RuleConfig::default()
                };
                let board = high_board(&mut rng, w, 8);
                let key = rng.pick(&[Key::RotateCw, Key::RotateCcw, Key::Rotate180]);
                (board, base, rng.chance(0.5), key, rng.chance(0.5))
            }
        };
        let piece = if case < fixed.len() || rng.chance(0.6) {
            Piece::T
        } else {
            rng.pick(&Piece::ALL)
        };
        let rules = controller_rules(&base, twenty_g);
        let Some(d) = Driven::after_are(&board, &rules, piece, irs, clear) else {
            assert!(case >= fixed.len(), "hand-found spawn {case} failed");
            continue;
        };
        let (start, spin) = d.start();
        assert_eq!(
            d.ctl.spin(),
            spin,
            "the Controller's piece carries the entry's spin"
        );
        assert!(
            case >= fixed.len() || spin != Spin::None,
            "hand-found spawn {case}"
        );
        spawns += 1;
        spun += (spin != Spin::None) as usize;
        clutched += (d.game.entry().clutch > 0) as usize;
        let opts = GenOpts {
            twenty_g,
            no_soft_drop: false,
        };
        let (l, _, _) = plays_every_listed_placement(&d, &board, &rules, opts, &mut out, &|p| {
            match_score_after_are(&board, &rules, &d, irs, clear, p)
        });
        locks += l;
        generate_reference_with_spin(&board, &rules, start, spin, opts, &mut reference);
        assert_eq!(out, reference, "{start:?} {spin:?}");
        if rules.allow_hard_drop && (spin != Spin::None || spawns % 8 == 0) {
            let ctx = || {
                format!(
                    "{:?} {:?} 180 {} {opts:?} {start:?} {spin:?}\n{}",
                    rules.kickset,
                    rules.spins,
                    rules.allow_180,
                    board.to_strings().join("\n")
                )
            };
            nodes += if twenty_g {
                chord_closure(d, &rules, &out, 40, &ctx).0
            } else {
                key_sequence_closure(d, &rules, &out, 6, &ctx).0
            };
        }
    }
    println!("{spawns} spawns ({spun} with a spin, {clutched} clutched), {locks} locks, {nodes} closure nodes");
    assert!(
        locks > 2 * spawns && nodes > 20 * spun,
        "{locks} locks, {nodes} nodes"
    );
}

/// Without hard drop a path ends in SonicDrop, and under 20G the executor releases soft drop once the piece has
/// landed: gravity keeps lock delay running (client Fall: `let r=this.GetEffectiveGravity()*e` is positive, so the
/// loop reaches `if(!this._InternalFall(Math.min(1,t)))return void(this._InternalLocking(e)&&(…this.Lock()))`), and
/// the next piece (ARE 0: Lock calls Next at once) spawns with the key up, so its slam scores nothing (SlamToFloor
/// `this.S.inputSoftdrop&&(this.S.stats.score+=…SOFTDROP…)`). Three pieces in a row on an empty board (the regress
/// hand-found setup): after each lock the Controller has no soft-drop rows pending, and the game's board and score
/// equal the Match's after the same Match::locks.
#[test]
fn twenty_g_soft_drop_released_on_landing_keeps_the_next_spawn_unscored() {
    let base = RuleConfig {
        allow_hard_drop: false,
        ..RuleConfig::default()
    };
    let rules = controller_rules(&base, true);
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    let seed = 1;
    let mut m = Match::new(Arc::new(rules.clone()), 1, seed);
    let mut d = Driven {
        game: Game::new(Arc::new(rules.clone()), seed),
        ctl: Controller::new(&rules, oracle_handling()),
        release: None,
        seed,
    };
    assert!(d.tick(Vec::new()).is_none());
    // Holding the key until lock delay locks the piece instead (the round-3 contract) carries it into the next
    // spawn, whose slam then scores soft-drop rows that Match::lock does not credit (found by a regression check).
    let mut held = d.clone();
    let mut lock = held.tick(vec![key_event(Key::SoftDrop, true, 0.0)]);
    for _ in 0..1000 {
        if lock.is_some() {
            break;
        }
        lock = held.tick(Vec::new());
    }
    let req = lock.expect("lock delay locks a grounded piece");
    let res = held.game.lock(req.state, req.spin, req.frame, req.hard);
    held.ctl.after_lock(&held.game, &res);
    assert!(held.ctl.resume(&mut held.game).is_none());
    assert!(held.ctl.pending_soft_rows() > 0);
    let mut out = Vec::new();
    for n in 0..3 {
        let (start, _) = d.start();
        assert_eq!(Some(start), m.game(0).current());
        let board = d.game.board().clone();
        generate(&board, &rules, start, opts, &mut out);
        let p = out[n];
        let path = find_path(&board, &rules, start, p, opts).unwrap();
        let req = d.send(&path, true);
        d.game.credit_drops(req.soft_rows, req.hard_rows);
        let res = d.game.lock(req.state, req.spin, req.frame, req.hard);
        d.ctl.after_lock(&d.game, &res);
        assert!(d.ctl.resume(&mut d.game).is_none());
        assert_eq!(d.ctl.pending_soft_rows(), 0, "piece {n}");
        m.lock(0, p, false).unwrap();
        assert_eq!(d.game.board().rows(), m.game(0).board().rows());
        assert_eq!(d.game.score(), m.game(0).score(), "piece {n}");
    }
}

/// At gravity 0 without hard drop the soft-drop key must stay down until lock delay locks the piece: with no
/// gravity and the key up the client's Fall moves nothing and never locks (`let r=this.GetEffectiveGravity()*e` is
/// 0, so `for(let t=r;t>0;…)`, which reaches `_InternalLocking`, does not run). With ARE 0 Lock calls Next while the
/// key is down, so with SDF 41 and may20g handling the next piece spawns slammed (Is20G's soft-drop variant, Game's
/// `Initial::twenty_g`) and that slam scores SOFTDROP per row (SlamToFloor): not part of any path's score (`Input`).
#[test]
fn soft_drop_held_to_a_gravity_0_lock_carries_into_the_next_spawn() {
    let base = RuleConfig {
        allow_hard_drop: false,
        ..RuleConfig::default()
    };
    let rules = controller_rules(&base, false);
    let empty = Board::new(10, 20);
    let mut d = Driven::new(&empty, &rules, Piece::T).unwrap();
    let mut released = d.clone();
    assert!(released.press(Input::SonicDrop).is_none());
    for _ in 0..300 {
        assert!(
            released.tick(Vec::new()).is_none(),
            "locked with the key up"
        );
    }
    let req = d.send(&[Input::SonicDrop], false);
    d.game.credit_drops(req.soft_rows, req.hard_rows);
    let res = d.game.lock(req.state, req.spin, req.frame, req.hard);
    d.ctl.after_lock(&d.game, &res);
    assert!(d.ctl.resume(&mut d.game).is_none());
    let next = d.game.current().unwrap();
    let spawn = spawn_state(&rules, next.piece);
    assert_eq!(next, drop_to_floor(d.game.board(), &rules, spawn));
    assert_eq!(d.ctl.pending_soft_rows(), (spawn.y - next.y) as u32);
}

/// Match::lock credits a path's final HardDrop as the executor makes it: with `hard` +2 per row (client Harddrop
/// `this.S.stats.score+=…HARDDROP` per row), without it the executor holds soft drop to the floor and lock delay
/// locks the piece, +1 per row (Fall `…this.S.inputSoftdrop&&(this.S.stats.score+=…SOFTDROP…)`), as the Controller
/// sent that way credits.
#[test]
fn match_lock_scores_the_final_drop_as_the_executor_drops() {
    let rules = controller_rules(&RuleConfig::default(), false);
    let empty = Board::new(10, 20);
    let d = Driven::new(&empty, &rules, Piece::T).unwrap();
    let (start, _) = d.start();
    let floor = drop_to_floor(&empty, &rules, start);
    let p = Placement {
        state: floor,
        spin: Spin::None,
    };
    let opts = GenOpts::default();
    assert_eq!(
        find_path(&empty, &rules, start, p, opts),
        Some(vec![Input::HardDrop])
    );
    let rows = (start.y - floor.y) as u32;
    for hard in [true, false] {
        let mut m = seated(&empty, &rules, d.seed);
        m.lock(0, p, hard).unwrap();
        assert_eq!(
            m.game(0).score(),
            u64::from(if hard { 2 * rows } else { rows })
        );
    }
    let req = d.clone().send(&[Input::SonicDrop], false);
    assert_eq!((req.soft_rows, req.hard_rows), (rows, 0));
}
