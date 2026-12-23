//! T-slot detector soundness (NOTES.md §3.4): every board the detector calls "TSD ready" ("TST ready") has a
//! Full T-spin double (triple) placement according to movegen + `Game::lock`. Also reports the detectors' recall.
mod common;

use std::sync::Arc;

use common::{random_rows, Rng};
use tb_bot::{Evaluator, Observation, Sim, State, Weights};
use tb_engine::config::RuleConfig;
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts};
use tb_engine::presets::preset;
use tb_engine::{Board, Piece, Spin};

fn to_board(grid: &[u32], w: usize) -> Board {
    let rows: Vec<String> = grid
        .iter()
        .rev()
        .map(|r| {
            (0..w)
                .map(|x| if r >> x & 1 != 0 { '#' } else { '.' })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
    Board::from_strings(&refs)
}

/// A TSD setup (left or right overhang) on a random stack, sometimes over an open stem, near-ready or perturbed.
fn tsd_setup(rng: &mut Rng, w: usize) -> Vec<u32> {
    let full = (1u32 << w) - 1;
    let c = 1 + rng.below(w - 2);
    let (side, open) = if rng.chance(0.5) {
        (c - 1, c + 1)
    } else {
        (c + 1, c - 1)
    };
    let y = 1 + rng.below(8);
    let mut g = vec![0u32; y + 6];
    for row in g.iter_mut().take(y - 1) {
        *row = full & !(1 << rng.below(w));
        for x in 0..w {
            if rng.chance(0.1) {
                *row &= !(1 << x);
            }
        }
    }
    if y >= 2 {
        if rng.chance(0.3) {
            // a stem: column `c` stays open below the slot
            let k = 1 + rng.below(y - 1);
            for row in &mut g[y - 1 - k..y - 1] {
                *row &= !(1 << c);
            }
        } else {
            g[y - 2] |= 1 << c;
            if g[y - 2] == full {
                g[y - 2] &= !(1 << [side, open][rng.below(2)]);
            }
        }
    }
    g[y - 1] = full & !(1 << c);
    g[y] = full & !(1 << side | 1 << c | 1 << open);
    for _ in 0..rng.below(3) {
        let r = y - 1 + rng.below(2);
        let x = rng.below(w);
        if x != side && x != open || r == y {
            g[r] &= !(1 << x);
        }
    }
    for (i, row) in g[y + 1..y + 5].iter_mut().enumerate() {
        for x in 0..w {
            if x != c && x != open && rng.chance(if i == 0 { 0.5 } else { 0.3 }) {
                *row |= 1 << x;
            }
        }
    }
    g[y + 1] |= 1 << side;
    if rng.chance(0.15) {
        g[rng.below(y + 4)] ^= 1 << rng.below(w);
    }
    for row in g.iter_mut() {
        if *row == full {
            *row &= !(1 << rng.below(w));
        }
    }
    g
}

/// A TST setup on a random stack: T column `c` empty at `y − 1 ..= y + 2` under a roof at `(c, y + 3)`, nub cell
/// `(n, y)` between filled `(n, y ± 1)`, the wall column filled beside the T, the entry columns open or blocked at
/// random (so some setups cannot be entered), sometimes perturbed. Nub on the left or the right.
fn tst_setup(rng: &mut Rng, w: usize) -> Vec<u32> {
    let full = (1u32 << w) - 1;
    let left = rng.chance(0.5);
    let c = 2 + rng.below(w - 3);
    let y = 1 + rng.below(7);
    let mut g = vec![0u32; y + 8];
    for row in g.iter_mut().take(y - 1) {
        *row = full & !(1 << rng.below(w));
    }
    if y >= 2 {
        g[y - 2] |= 1 << c;
    }
    let n = c - 1; // built with the nub on the left, mirrored below
    g[y - 1] = full & !(1 << c);
    g[y] = full & !(1 << c | 1 << n);
    g[y + 1] = full & !(1 << c);
    // Row y + 2: entry row, open around the nub; the far side random.
    for x in c + 1..w {
        if rng.chance(0.8) {
            g[y + 2] |= 1 << x;
        }
    }
    // The roof and some stack beyond it.
    g[y + 3] |= 1 << c;
    for (i, row) in g[y + 3..y + 7].iter_mut().enumerate() {
        for x in c + 1..w {
            if rng.chance(0.5 - 0.1 * i as f64) {
                *row |= 1 << x;
            }
        }
    }
    // Entry side: the column left of the entry column is open, a step at y + 3, or a pillar.
    let e = c - 2;
    if rng.chance(0.3) {
        g[y + 2] |= 1 << e; // entry column too high
    }
    if e >= 1 {
        match rng.below(3) {
            0 => {}
            1 => g[y + 3] |= 1 << (e - 1),
            _ => {
                for row in &mut g[y + 2..y + 5] {
                    *row |= 1 << (e - 1);
                }
            }
        }
    }
    if rng.chance(0.2) {
        g[y + 4 + rng.below(3)] |= 1 << [n, e][rng.below(2)];
    }
    if rng.chance(0.15) {
        g[rng.below(y + 6)] ^= 1 << rng.below(w);
    }
    for row in g.iter_mut() {
        if *row == full {
            *row &= !(1 << rng.below(w));
        }
    }
    if left {
        g
    } else {
        common::mirror_rows(&g, w)
    }
}

/// A game with a T as the current piece.
fn t_game(rules: &Arc<RuleConfig>) -> Game {
    (1..)
        .map(|s| Game::new(Arc::clone(rules), s))
        .find(|g| g.current().unwrap().piece == Piece::T)
        .unwrap()
}

/// Has a placement that locks as a Full T-spin clearing `lines` lines.
fn has_full_t_spin(game: &Game, board: &Board, lines: u8) -> bool {
    let mut g = game.clone();
    g.set_board(board.clone());
    let mut moves = Vec::new();
    generate(
        board,
        g.rules(),
        g.current().unwrap(),
        GenOpts::default(),
        &mut moves,
    );
    moves.iter().filter(|p| p.spin == Spin::Full).any(|p| {
        let mut t = g.clone();
        let r = t.lock(p.state, p.spin, 0, true);
        r.lines == lines && r.spin == Spin::Full
    })
}

/// `value_and_t_spins` names a slot of `kind` (0 TSD, 1 TST) exactly when the feature calls it ready, and its
/// placement is a movegen placement that locks as a Full T-spin clearing `lines` lines.
fn check_ready_spin(
    game: &Game,
    ev: &Evaluator,
    board: &Board,
    kind: usize,
    lines: u8,
    is_ready: bool,
) {
    let (_, spins) = ev.value_and_t_spins(&Weights::default(), &State::new(board.clone()));
    let show = || board.to_strings().join("\n");
    assert_eq!(spins[kind].is_some(), is_ready, "\n{}", show());
    if let Some(pl) = spins[kind] {
        let mut g = game.clone();
        g.set_board(board.clone());
        let mut moves = Vec::new();
        generate(
            board,
            g.rules(),
            g.current().unwrap(),
            GenOpts::default(),
            &mut moves,
        );
        assert!(moves.contains(&pl), "{pl:?} not generated on\n{}", show());
        let r = g.lock(pl.state, pl.spin, 0, true);
        assert!(
            r.lines == lines && r.spin == Spin::Full,
            "{pl:?} on\n{}",
            show()
        );
    }
}

/// Boards from greedy one-ply play with the seed weights (which like T-slots).
fn playout_boards(rules: &Arc<RuleConfig>, seed: u32, out: &mut Vec<Board>) {
    let mut game = Game::new(Arc::clone(rules), seed);
    let ev = Evaluator::new(rules);
    let w = Weights::default();
    let mut moves = Vec::new();
    for _ in 0..60 {
        let obs = Observation::from_game(&game, 0, vec![]);
        let sim = Sim::new(rules, &obs, 30, 0);
        let st = State::root(&obs);
        generate(
            game.board(),
            rules,
            obs.current,
            GenOpts::default(),
            &mut moves,
        );
        let Some(best) = moves.iter().copied().max_by(|a, b| {
            let score = |p| {
                let (n, o) = sim.advance(&st, p, None);
                ev.reward(&w, &o) + ev.value(&w, &n)
            };
            score(*a).total_cmp(&score(*b))
        }) else {
            return;
        };
        if game.lock(best.state, best.spin, 0, true).topout {
            return;
        }
        out.push(game.board().clone());
    }
}

#[test]
fn tst_ready_implies_a_full_tst_placement() {
    let mut rng = Rng::new(77);
    // [constructed, random + playout]: (boards, ready, has a Full TST, both)
    let mut n = [(0usize, 0usize, 0usize, 0usize); 2];
    for (ri, base) in [RuleConfig::default(), preset("tetra-league-s2").unwrap()]
        .into_iter()
        .enumerate()
    {
        for w in [6usize, 10, 13] {
            let rules = Arc::new(RuleConfig {
                board_width: w as u8,
                ..base.clone()
            });
            let ev = Evaluator::new(&rules);
            let game = t_game(&rules);
            let mut boards = Vec::new();
            for _ in 0..300 {
                boards.push(to_board(&tst_setup(&mut rng, w), w));
            }
            let constructed = boards.len();
            for _ in 0..60 {
                let max_h = 1 + rng.below(12);
                boards.push(to_board(&random_rows(&mut rng, w, max_h), w));
            }
            if w == 10 {
                for seed in 0..6 {
                    playout_boards(&rules, 100 * ri as u32 + seed + 1, &mut boards);
                }
            }
            for (i, b) in boards.iter().enumerate() {
                if b.stack_height() > 14 {
                    continue;
                }
                let is_ready = ev.features(&State::new(b.clone())).tst == 1.0;
                check_ready_spin(&game, &ev, b, 1, 3, is_ready);
                let truth = has_full_t_spin(&game, b, 3);
                assert!(
                    !is_ready || truth,
                    "detector unsound on\n{}",
                    b.to_strings().join("\n")
                );
                let k = &mut n[(i >= constructed) as usize];
                k.0 += 1;
                k.1 += is_ready as usize;
                k.2 += truth as usize;
                k.3 += (is_ready && truth) as usize;
            }
        }
    }
    for (name, (boards, ready, has, both)) in ["constructed", "random + playout"].iter().zip(n) {
        println!(
            "{name}: {boards} boards, {ready} TST-ready (all confirmed), {has} with a Full TST placement, recall {:.1}%",
            100.0 * both as f64 / has.max(1) as f64
        );
    }
    let ready = n[0].1 + n[1].1;
    assert!(ready >= 300, "{n:?}");
}

#[test]
fn tsd_ready_implies_a_full_tsd_placement() {
    let mut rng = Rng::new(2024);
    // [constructed, random + playout]: (boards, ready, has a Full TSD, both)
    let mut n = [(0usize, 0usize, 0usize, 0usize); 2];
    for (ri, base) in [RuleConfig::default(), preset("tetra-league-s2").unwrap()]
        .into_iter()
        .enumerate()
    {
        for w in [6usize, 10, 13] {
            let rules = Arc::new(RuleConfig {
                board_width: w as u8,
                ..base.clone()
            });
            let ev = Evaluator::new(&rules);
            let game = t_game(&rules);
            let mut boards = Vec::new();
            for _ in 0..220 {
                boards.push(to_board(&tsd_setup(&mut rng, w), w));
            }
            for _ in 0..120 {
                let max_h = 1 + rng.below(12);
                boards.push(to_board(&random_rows(&mut rng, w, max_h), w));
            }
            if w == 10 {
                for seed in 0..12 {
                    playout_boards(&rules, 100 * ri as u32 + seed + 1, &mut boards);
                }
            }
            for (i, b) in boards.iter().enumerate() {
                if b.stack_height() > 14 {
                    continue;
                }
                let is_ready = ev.features(&State::new(b.clone())).tsd == 1.0;
                check_ready_spin(&game, &ev, b, 0, 2, is_ready);
                let truth = has_full_t_spin(&game, b, 2);
                assert!(
                    !is_ready || truth,
                    "detector unsound on\n{}",
                    b.to_strings().join("\n")
                );
                let k = &mut n[(i >= 220) as usize];
                k.0 += 1;
                k.1 += is_ready as usize;
                k.2 += truth as usize;
                k.3 += (is_ready && truth) as usize;
            }
        }
    }
    for (name, (boards, ready, has, both)) in ["constructed", "random + playout"].iter().zip(n) {
        println!(
            "{name}: {boards} boards, {ready} TSD-ready (all confirmed), {has} with a Full TSD placement, recall {:.1}%",
            100.0 * both as f64 / has.max(1) as f64
        );
    }
    let (boards, ready) = (n[0].0 + n[1].0, n[0].1 + n[1].1);
    assert!(
        boards >= 2000 && ready >= 300,
        "{boards} boards, {ready} ready"
    );
}
