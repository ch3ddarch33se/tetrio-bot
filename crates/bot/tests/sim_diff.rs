//! Differential test: `Sim::advance` against a `Game` locking the same placements and running the frames up to the
//! next lock (NOTES.md §3.3), for hand-made variations, every preset, Quick Play with each implemented mod
//! (the reversed ones alone) and Quick Play with starting maps; stacks reaching the topmost matrix rows on short boards;
//! and every placement of the I5 on prepared boards. "rng" rounding is replaced by "down" in both (the Sim rounds to
//! nearest: the engine's draw is hidden).
mod common;

use std::sync::Arc;

use common::{chimney_rows, game_before_i5, twenty_g_rulesets, Rng};
use tb_bot::sim::lock_frame;
use tb_bot::{Evaluator, Observation, Outcome, Sim, State, Weights};
use tb_engine::config::*;
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts, Placement};
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::cells;
use tb_engine::presets::{preset, preset_names};
use tb_engine::zenith::{garbage_params, with_mods};
use tb_engine::{Board, Piece, Spin};

const FPP: u32 = 25;
/// A starting map (`RuleConfig::map`, top row first): garbage rows apart from each other, coloured cells.
const MAP: &str =
    "__________\n____tt____\n#_####_###\nZZLL_OOSS_\n####_#####\n_IIIIJJJ__\n###_######";

/// (name, rules, players targeting us, earliest start frame).
fn configs() -> Vec<(String, RuleConfig, u8, u32)> {
    let base = RuleConfig::default();
    let mut tspins_chain = base.clone();
    tspins_chain.spins = SpinRule::TSpins;
    tspins_chain.b2b_chaining = true;
    tspins_chain.garbage.opener_phase = 0;

    let s2 = preset("tetra-league-s2").unwrap();

    let mut all_limited = base.clone();
    all_limited.spins = SpinRule::All;
    all_limited.combo_table = ComboTable::ClassicGuideline;
    all_limited.garbage.blocking = GarbageBlocking::LimitedBlocking;
    all_limited.garbage.target_bonus = TargetBonus::Defensive;
    all_limited.garbage.hole_size = 2;
    all_limited.garbage.messiness_nosame = true;
    all_limited.garbage.messiness_center = true;
    all_limited.b2b_charging = Some(B2bCharging { at: 0, base: 1 });

    let mut no_blocking = base.clone();
    no_blocking.spins = SpinRule::TSpinsPlus;
    no_blocking.combo_table = ComboTable::ModernGuideline;
    no_blocking.garbage.blocking = GarbageBlocking::None;
    no_blocking.garbage.opener_phase = 14;
    no_blocking.garbage.target_bonus = TargetBonus::Offensive;

    let mut four_wide = base.clone();
    four_wide.board_width = 4;
    four_wide.spins = SpinRule::AllMini;
    four_wide.garbage.messiness_inner = 0.5;
    four_wide.garbage.cap = Ramp::constant(3.0);
    four_wide.garbage.opener_phase = 10;
    four_wide.b2b_charging = Some(B2bCharging { at: 0, base: 2 });
    four_wide.all_clear = Some(AllClear {
        garbage: 4.0,
        b2b: 2,
        ..AllClear::default()
    });

    let mut sixteen_wide = base.clone();
    sixteen_wide.board_width = 16;
    sixteen_wide.board_height = 24;
    sixteen_wide.spins = SpinRule::AllPlus;
    sixteen_wide.garbage.enabled = false;

    let enforced = preset("enforced-delays").unwrap();

    let mut lockout = s2.clone();
    lockout.board_height = 8;
    lockout.lockout = true;
    lockout.clutch = false;
    lockout.garbage.special_bonus = true;

    // Ramps active from the first lock: the multiplier after its 3-minute margin, the 4wide preset's per-lock cap.
    let mut late_soft = base.clone();
    late_soft.allow_hard_drop = false;
    let four_wide_preset = preset("4wide").unwrap();

    let mut v = vec![
        ("custom".to_string(), base.clone(), 0, 100),
        ("custom, multiplier ramping".to_string(), base, 0, 11_000),
        (
            "custom, multiplier ramping, no hard drop".to_string(),
            late_soft,
            0,
            11_000,
        ),
        (
            "4wide preset (cap ramp)".to_string(),
            four_wide_preset,
            0,
            100,
        ),
        (
            "t-spins chaining, no opener".to_string(),
            tspins_chain,
            0,
            100,
        ),
        (
            "tetra-league-s2 (all-mini+, opener 14, charging)".to_string(),
            s2,
            0,
            100,
        ),
        (
            "all, limited blocking, defensive bonus, hole 2, charging at 0".to_string(),
            all_limited,
            3,
            100,
        ),
        (
            "t-spins+, blocking none, offensive bonus".to_string(),
            no_blocking,
            4,
            100,
        ),
        ("4-wide all-mini".to_string(), four_wide, 0, 100),
        (
            "16-wide all+, garbage off".to_string(),
            sixteen_wide,
            0,
            100,
        ),
        ("enforced-delays".to_string(), enforced, 0, 100),
        ("height 8, lockout, no clutch".to_string(), lockout, 0, 100),
    ];
    for name in preset_names() {
        v.push((format!("preset {name}"), preset(name).unwrap(), 2, 100));
    }
    for m in ZenithMod::IMPLEMENTED {
        let qp = with_mods(preset("quick-play").unwrap(), &[m]);
        v.push((format!("quick-play + {m:?}"), qp, 2, 100));
    }
    // Starting maps: garbage rows between other rows, coloured cells, the two-bag start (the server sends maps with
    // Messy reversed and Double Hole reversed)
    for m in [
        None,
        Some(ZenithMod::MessyReversed),
        Some(ZenithMod::DoubleHoleReversed),
    ] {
        let mut qp = with_mods(preset("quick-play").unwrap(), m.as_slice());
        qp.map = MAP.to_string();
        v.push((format!("quick-play + {m:?} + map"), qp, 2, 100));
    }
    for (_, r, _, _) in &mut v {
        r.garbage.rounding = Rounding::Down;
    }
    v
}

/// The state a fresh observation of `g` yields must equal the chained one (hold position bookkeeping excluded;
/// ready frames that passed compare as `now`). `sim`: the chained state's.
fn assert_state_matches(sim: &Sim, st: &State, g: &Game, frame: u32, ctx: &str) {
    let obs = Observation::from_game(g, frame, vec![]);
    let root = State::root(&obs);
    let root_sim = Sim::new(g.rules(), &obs, FPP, 0);
    assert_eq!(st.board, root.board, "{ctx}: board");
    assert_eq!(st.hold, root.hold, "{ctx}: hold");
    assert_eq!(
        (st.b2b, st.combo),
        (root.b2b, root.combo),
        "{ctx}: b2b/combo"
    );
    if g.rules().zen.is_none() {
        // (a Zen level-up restarts the piece count; Zen has no garbage)
        assert_eq!(st.pieces, root.pieces, "{ctx}: pieces");
    }
    assert_eq!(st.sent, root.sent, "{ctx}: sent");
    assert_eq!(st.garbage_bonus, root.garbage_bonus, "{ctx}: garbage bonus");
    let now = g.frame();
    let items = |s: &State| -> Vec<(u16, u32)> {
        s.garbage.items().map(|(a, r)| (a, r.max(now))).collect()
    };
    assert_eq!(items(st), items(&root), "{ctx}: pending garbage");
    assert_eq!(
        st.garbage.entering(),
        root.garbage.entering(),
        "{ctx}: entering lines"
    );
    assert_eq!(
        st.wounds.last_clear, root.wounds.last_clear,
        "{ctx}: last clear"
    );
    assert_eq!(
        sim.wound_lines(&st.wounds).collect::<Vec<_>>(),
        root_sim.wound_lines(&root.wounds).collect::<Vec<_>>(),
        "{ctx}: wounds"
    );
    assert_eq!(
        (st.wounds.clutch_lost(), st.wounds.blighted()),
        (root.wounds.clutch_lost(), root.wounds.blighted()),
        "{ctx}: clutch lost, blighted"
    );
}

/// Greedy one-ply play (top-3 at random 30% of the time), so that T-spins, B2B chains, surges, combos and cancels
/// happen.
fn choose(
    rng: &mut Rng,
    sim: &Sim,
    ev: &Evaluator,
    w: &Weights,
    st: &State,
    moves: &[Placement],
    held: Option<Piece>,
) -> Placement {
    let mut scored: Vec<(f32, Placement)> = moves
        .iter()
        .map(|&p| {
            let (n, o) = sim.advance(st, p, held);
            (ev.reward(w, &o) + ev.value(w, &n), p)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let k = if rng.chance(0.3) {
        scored.len().min(3)
    } else {
        1
    };
    scored[rng.below(k)].1
}

/// Hole masks of the `n` lines that entered `g`'s board last (they sit above the highest unclearable row, newest
/// lowest), oldest first.
fn newest_lines(g: &Game, n: usize) -> Vec<u32> {
    let b = g.board();
    let at = (64 - b.unclearable_rows().leading_zeros()) as usize;
    (0..n)
        .map(|j| b.full_row() & !b.row(at + n - 1 - j))
        .collect()
}

/// Placement policy of a playout: (rng, sim, chained state, the game's placements, held piece) → the placement.
type Policy<'p> =
    &'p mut dyn FnMut(&mut Rng, &Sim, &State, &[Placement], Option<Piece>) -> Placement;

/// Counters over playouts.
#[derive(Debug, Default)]
struct Stats {
    playouts: usize,
    placements: usize,
    clears: usize,
    spin_clears: usize,
    b2b: usize,
    surges: usize,
    pcs: usize,
    cancels: usize,
    tanks: usize,
    wounds: usize,
    are: usize,
    /// Scored line count != cleared line count.
    rescored: usize,
    blighted: usize,
    /// Locks after which more lines entered than were tanked (refills, rising lines).
    refilled: usize,
    /// Next pieces the clutch raised.
    clutched: usize,
    /// Next pieces garbage pushed up after their spawn.
    pushed: usize,
    /// Placements with a cell in the highest row the falling piece may use (just below the topmost matrix row).
    at_top: usize,
    /// Playouts that ended in a top-out (the Sim predicted each).
    topouts: usize,
    /// Placements made under 20G.
    twenty_g: usize,
}

/// One playout of up to `plies` locks of `policy`'s placements on a `Game`, checked lock by lock against the Sim's
/// chained state: the outcome, the top-out of the next spawn, and the state a fresh observation of the game yields.
/// `prepare` may change the game before the first lock (its board, its frame: the stamp of that lock). Garbage arrives before a lock with probability
/// `garbage.0`, 1 to `garbage.1` lines while the meter holds fewer than 30 (the Sim is re-rooted then). `seed` drives
/// the game, the garbage and the policy; `sim_seed` the Sim's own holes.
#[allow(clippy::too_many_arguments)]
fn playout(
    ctx: &str,
    rules: &Arc<RuleConfig>,
    enemies: u8,
    start: u32,
    (seed, sim_seed): (u64, u64),
    plies: u64,
    prepare: fn(&mut Game, &mut Rng, &mut u32),
    garbage: (f64, usize),
    policy: Policy,
    stats: &mut Stats,
) {
    let g = &rules.garbage;
    let speed = g.speed as u32;
    let hard = rules.allow_hard_drop;
    let top = rules.board_height as i32 + tb_engine::BUFFER_ROWS as i32 - 1;
    stats.playouts += 1;
    let mut rng = Rng::new(seed);
    let mut game = Game::new(Arc::clone(rules), 1 + rng.below(1 << 30) as u32);
    game.set_targeted_by(enemies);
    let mut frame = start + rng.below(1000) as u32;
    game.advance_to(lock_frame(rules, frame));
    prepare(&mut game, &mut rng, &mut frame);
    let observe = |game: &Game, frame: u32| {
        let mut obs = Observation::from_game(game, frame, vec![]);
        obs.targeted_by = enemies;
        obs
    };
    let mut obs = observe(&game, frame);
    let mut sim = Sim::new(rules, &obs, FPP, sim_seed);
    let mut st = State::root(&obs);
    // wound lines pushed since the root (`Sim::wound_holes` index)
    let mut made = 0;
    let mut moves = Vec::new();
    for ply in 0..plies {
        let ctx = format!("{ctx}, ply {ply}");
        // New garbage: re-root (the chained state was just checked against the game).
        if g.enabled && game.pending_garbage() < 30 && rng.chance(garbage.0) {
            let amount = 1 + rng.below(garbage.1) as u16;
            if rules.mode == Mode::QuickPlay {
                // the phase of the run's floor (the game alone keeps the rules' phase)
                let phase = garbage_params(rules, 1 + rng.below(10) as u8, 0).phase;
                game.receive_active(amount, 1, game.frame(), phase);
            } else {
                let confirm =
                    (frame + 2 * speed).saturating_sub(rng.below(4 * speed as usize + 1) as u32);
                game.receive_garbage(amount, 1, confirm);
            }
            obs = observe(&game, frame);
            sim = Sim::new(rules, &obs, FPP, sim_seed * 7 + ply);
            st = State::root(&obs);
            made = 0;
        }
        let cur = game.current().unwrap().piece;
        let held = if rules.hold && rng.chance(0.15) && game.hold() {
            Some(cur)
        } else {
            None
        };
        let Some(start) = game.current() else {
            break; // the held-in piece could not spawn
        };
        let opts = GenOpts {
            twenty_g: obs.twenty_g,
            no_soft_drop: false,
        };
        generate(game.board(), rules, start, opts, &mut moves);
        if moves.is_empty() {
            break;
        }
        let p = policy(&mut rng, &sim, &st, &moves, held);
        stats.twenty_g += opts.twenty_g as usize;
        let next = game.queue()[0];
        let (tanked0, wounds0) = (game.tanked(), game.zenith().map_or(0, |z| z.wounds().len()));
        let blighted0 = game.combo_state().blighted;
        let res = game.lock(p.state, p.spin, st.frame, hard);
        // Feed the holes the game drew: instant lines from the lock result, the others (and Double Hole reversed's
        // refill, pushed after the tank) from the board once they are in; new wound lines' holes from the game's
        // wound list (a dupe opens none, so the new lines are its bottom ones, newest lowest).
        let wounds = game.zenith().map_or(&[][..], |z| z.wounds());
        let new = wounds.len().saturating_sub(wounds0);
        for j in 0..new {
            let k = (made + j).min(sim.wound_holes.len() - 1);
            sim.wound_holes[k] = wounds[new - 1 - j].holes;
        }
        made += new;
        let first = st.garbage.entered() as usize;
        let (probe, po) = sim.advance(&st, p, held);
        if !res.topout {
            game.advance_to(lock_frame(rules, probe.frame));
        }
        let instant_now = g.entry == GarbageEntry::Instant && res.spawn_delay == 0;
        let masks: Vec<u32> = if instant_now {
            let mut m: Vec<u32> = res.tanked.iter().map(|t| t.holes).collect();
            m.extend(newest_lines(
                &game,
                (po.entered as usize).saturating_sub(m.len()),
            ));
            m
        } else {
            newest_lines(&game, po.entered as usize)
        };
        for (j, m) in masks.into_iter().enumerate() {
            sim.holes[(first + j).min(sim.holes.len() - 1)] = m;
        }
        let (next_st, o) = sim.advance(&st, p, held);
        // The search's transition: the same lock, except that garbage it lets in stays on the meter unless it tops
        // us out (these observations have no opponent views: a duel, but for a royale ruleset or two or more players
        // targeting us).
        let (kept, k) = sim.advance_search(&st, p, held);
        let ffa = rules.mode == Mode::Royale || enemies >= 2;
        if o.tanked == 0 || (ffa && rules.mode != Mode::QuickPlay) {
            assert_eq!((&kept, &k), (&next_st, &o), "{ctx}: search transition");
        } else {
            assert_eq!(k.tanked, 0, "{ctx}: search transition tanks");
            let attack = |o: &Outcome| (o.lines, o.raw, o.sent, o.cancelled, o.b2b_after, o.combo);
            assert_eq!(attack(&k), attack(&o), "{ctx}: search transition attack");
            assert_eq!(
                k.dies_if_next(next),
                o.dies_if_next(next),
                "{ctx}: search top-out"
            );
            assert!(
                kept.garbage.total() > 0,
                "{ctx}: the garbage stays on the meter"
            );
        }
        assert_eq!(o.lines, res.scored_lines, "{ctx}: scored lines");
        assert_eq!(o.pc, res.pc, "{ctx}: pc");
        assert_eq!(
            o.garbage_cleared, res.garbage_cleared,
            "{ctx}: garbage cleared"
        );
        assert_eq!(o.raw, res.raw_attack, "{ctx}: raw attack");
        assert_eq!(o.sent, res.sent, "{ctx}: sent chunks");
        assert_eq!(o.surge, res.surge, "{ctx}: surge");
        assert_eq!(o.cancelled, res.cancelled, "{ctx}: cancelled");
        assert_eq!(o.tanked as u32, game.tanked() - tanked0, "{ctx}: tanked");
        assert_eq!(
            (o.b2b_after, o.combo),
            (res.b2b, res.combo),
            "{ctx}: counters"
        );
        let over = game.is_dead() || game.is_paused();
        assert_eq!(o.dies_if_next(next), over, "{ctx}: top-out");
        stats.placements += 1;
        stats.clears += (o.lines > 0) as usize;
        stats.spin_clears += (o.lines > 0 && o.spin != Spin::None) as usize;
        stats.b2b += (o.b2b_after > 0) as usize;
        stats.surges += (o.surge > 0) as usize;
        stats.pcs += o.pc as usize;
        stats.cancels += (o.cancelled > 0) as usize;
        stats.tanks += (o.tanked > 0) as usize;
        stats.wounds += (next_st.wounds.count() > st.wounds.count()) as usize;
        stats.are += (o.spawn_delay > 0) as usize;
        stats.rescored += (res.scored_lines != res.lines) as usize;
        stats.blighted += blighted0 as usize;
        stats.refilled += (o.entered > o.tanked) as usize;
        stats.at_top += cells(rules.kickset, p.state.piece, p.state.rot)
            .iter()
            .any(|&(_, dy)| p.state.y as i32 + dy as i32 == top - 1)
            as usize;
        if over || game.outcome().is_some() {
            stats.topouts += over as usize;
            break;
        }
        let entry = game.entry();
        stats.clutched += (entry.clutch > 0) as usize;
        stats.pushed += (entry.pushed > 0) as usize;
        frame = next_st.frame;
        st = next_st;
        assert_state_matches(&sim, &st, &game, frame, &ctx);
        obs = observe(&game, frame);
    }
}

#[test]
fn advance_agrees_with_game_lock() {
    const GAMES: u64 = 16;
    let mut stats = Stats::default();
    for (ci, (name, rules, enemies, start)) in configs().into_iter().enumerate() {
        assert!(rules.validate().is_ok(), "{name}: {:?}", rules.validate());
        let rules = Arc::new(rules);
        let ev = Evaluator::new(&rules);
        for game_no in 0..GAMES {
            // Odd games do not value B2B chains, so charged chains get broken (surges).
            let mut w = Weights::default();
            if game_no % 2 == 1 {
                w.b2b_break = 0.0;
                w.b2b_chain = 0.0;
                w.b2b_level = 0.0;
                w.surge = 0.0;
                w.clear1 = 0.0;
                w.clear2 = 0.0;
                w.clear3 = 0.0;
            }
            let mut greedy = |rng: &mut Rng, sim: &Sim, st: &State, moves: &[Placement], held| {
                choose(rng, sim, &ev, &w, st, moves, held)
            };
            playout(
                &format!("{name}, game {game_no}"),
                &rules,
                enemies,
                start,
                (ci as u64 * 1000 + game_no, game_no),
                120,
                |_, _, _| {},
                (0.2, 6),
                &mut greedy,
                &mut stats,
            );
        }
    }
    println!("{stats:?}");
    assert!(stats.playouts >= 500);
    assert!(
        stats.spin_clears > 100
            && stats.surges > 10
            && stats.pcs > 0
            && stats.cancels > 100
            && stats.tanks > 100
            && stats.wounds > 10
            && stats.rescored > 0
            && stats.blighted > 10
            && stats.refilled > 10,
        "{stats:?}"
    );
}

/// Replaces the board of `game` by a random stack (rows about three-quarters full, none full) that reaches the row below
/// the topmost matrix row, one to three rows lower, or the topmost row itself, with a chimney under the piece in play
/// down to the floor: the piece drops into rows that lack only its cells, and a clear brings the stack above down onto
/// the next spawn, which the clutch then raises through the stack, possibly to its top. Under continuous entry, half
/// the time a lock on the emptied board first tanks lines that then rise under the next pieces (push-ups).
fn tall_stack(game: &mut Game, rng: &mut Rng, frame: &mut u32) {
    let rules = game.rules().clone();
    let g = &rules.garbage;
    // (wider than an I: the lock on the empty board clears nothing)
    if g.entry == GarbageEntry::Continuous && rules.board_width > 4 && rng.chance(0.5) {
        game.set_board(Board::new(rules.board_width, rules.board_height));
        // ready before the lock: its travel and phases end at the current frame
        let confirm = *frame - g.speed as u32 - 2 * g.phase as u32;
        game.receive_garbage(2 + rng.below(7) as u16, 1, confirm);
        *frame += 2;
        let s = drop_to_floor(game.board(), &rules, game.current().unwrap());
        let r = game.lock(s, Spin::None, *frame, rules.allow_hard_drop);
        assert!(r.lines == 0 && !r.tanked.is_empty(), "{r:?}");
        *frame += r.spawn_delay + 2;
        game.advance_to(lock_frame(&rules, *frame));
    }
    let total = rules.board_height as usize + tb_engine::BUFFER_ROWS;
    let reach = if rng.chance(0.25) {
        total
    } else {
        total - 1 - rng.below(3)
    };
    let rows = chimney_rows(rng, &rules, reach, game.current().unwrap());
    game.set_board(board_of(&rules, &rows));
}

/// Stacks that reach the topmost matrix rows: short boards (1 to 3 rows) start from `tall_stack`, and a climbing
/// policy keeps clearing near the top, so the playouts meet the topmost row, which is closed to the falling piece
/// (`movement::collides`), in the clutch's raise, in garbage push-ups of a raised or resting piece (continuous entry,
/// 20G), in moves and kicks next to it and in the top-out. Every lock must agree with `Game::lock` and the frames up
/// to the next lock, the top-out included.
#[test]
fn stacks_reaching_the_matrix_top_agree_with_game_lock() {
    const GAMES: u64 = 150;
    let short = |width: u8, height: u8, entry: GarbageEntry, entry_are: u16| {
        let mut r = RuleConfig {
            board_width: width,
            board_height: height,
            spins: SpinRule::All,
            ..RuleConfig::default()
        };
        r.garbage.entry = entry;
        r.garbage.entry_are = entry_are;
        r.garbage.rounding = Rounding::Down;
        r
    };
    let mut no_clutch = short(6, 3, GarbageEntry::Instant, 5);
    no_clutch.clutch = false;
    let mut ars = short(5, 2, GarbageEntry::Delayed, 5);
    ars.kickset = KickSet::Ars;
    let mut srs = short(4, 1, GarbageEntry::Continuous, 15);
    srs.kickset = KickSet::Srs;
    // 20G: the piece rests on the stack, so every rising line pushes it up
    let mut no_hard_20g = short(5, 2, GarbageEntry::Continuous, 10);
    no_hard_20g.allow_hard_drop = false;
    no_hard_20g.gravity = Ramp::constant(30.0);
    let mut are = short(5, 2, GarbageEntry::Continuous, 20);
    are.are = 7;
    are.line_clear_are = 12;
    let configs = [
        ("5x2 SRS+ instant", short(5, 2, GarbageEntry::Instant, 5)),
        (
            "5x2 SRS+ continuous",
            short(5, 2, GarbageEntry::Continuous, 20),
        ),
        ("5x2 SRS+ continuous, ARE", are),
        ("4x1 SRS continuous", srs),
        ("5x2 ARS delayed", ars),
        ("6x3 instant, no clutch", no_clutch),
        ("5x2 20G continuous, no hard drop", no_hard_20g),
    ];
    let mut stats = Stats::default();
    // The highest placement that clears lines (the clutch may then raise the next spawn over the stack), else the
    // lowest one; a random one a fifth of the time.
    let mut climb = |rng: &mut Rng, sim: &Sim, st: &State, moves: &[Placement], held| {
        if rng.chance(0.2) {
            return moves[rng.below(moves.len())];
        }
        let top = |p: &&Placement| {
            let s = p.state;
            cells(sim.rules().kickset, s.piece, s.rot)
                .iter()
                .map(|&(_, dy)| s.y as i32 + dy as i32)
                .max()
        };
        let clearing = moves
            .iter()
            .filter(|&&p| sim.advance(st, p, held).1.lines > 0);
        *clearing
            .max_by_key(top)
            .or_else(|| moves.iter().min_by_key(top))
            .unwrap()
    };
    for (ci, (name, rules)) in configs.into_iter().enumerate() {
        assert!(rules.validate().is_ok(), "{name}: {:?}", rules.validate());
        let rules = Arc::new(rules);
        for game_no in 0..GAMES {
            playout(
                &format!("{name}, game {game_no}"),
                &rules,
                0,
                100,
                (ci as u64 * 1000 + game_no, game_no),
                200,
                tall_stack,
                (0.6, 8),
                &mut climb,
                &mut stats,
            );
        }
    }
    println!("{stats:?}");
    assert!(
        stats.clutched > 200 && stats.pushed > 15 && stats.at_top > 50 && stats.topouts > 500,
        "{stats:?}"
    );
}

/// Quick Play's gravity at a floor where it is 20G (Gravity reversed: `ZenithState` sets 20 at every floor
/// change, after the grace), then a tall stack (`tall_stack`) in one playout out of four.
fn twenty_g_start(game: &mut Game, rng: &mut Rng, frame: &mut u32) {
    if game.rules().mode == Mode::QuickPlay {
        game.set_gravity(20.0);
        game.set_glock(0.0);
    }
    if rng.chance(0.25) {
        tall_stack(game, rng, frame);
    }
}

/// The 20G rulesets (`common::twenty_g_rulesets`): every lock of the policy's placements — `movegen::generate` lists
/// placements a rotation leaves in the air for a same-subframe shift or rotation, and pieces spawn slammed — agrees
/// with `Game::lock` and the frames up to the next lock, top-outs included; every position is 20G.
#[test]
fn twenty_g_rulesets_agree_with_game_lock() {
    const GAMES: u64 = 100;
    let mut stats = Stats::default();
    for (ci, (name, mut rules)) in twenty_g_rulesets().into_iter().enumerate() {
        rules.garbage.rounding = Rounding::Down;
        let rules = Arc::new(rules);
        let ev = Evaluator::new(&rules);
        let w = Weights::default();
        for game_no in 0..GAMES {
            // greedy, or a random placement a tenth of the time (the stack grows: top-outs)
            let mut policy = |rng: &mut Rng, sim: &Sim, st: &State, moves: &[Placement], held| {
                assert!(sim.rules().gravity_may_20g);
                if rng.chance(0.1) {
                    moves[rng.below(moves.len())]
                } else {
                    choose(rng, sim, &ev, &w, st, moves, held)
                }
            };
            playout(
                &format!("{name}, game {game_no}"),
                &rules,
                1,
                100,
                (9000 + ci as u64 * 1000 + game_no, game_no),
                150,
                twenty_g_start,
                (0.3, 6),
                &mut policy,
                &mut stats,
            );
        }
    }
    println!("{stats:?}");
    assert!(
        stats.twenty_g == stats.placements
            && stats.topouts > 20
            && stats.clutched > 5
            && stats.spin_clears > 20,
        "{stats:?}"
    );
}

/// A board of the rules' size with the given rows (bottom first; bit x = column x), none of them garbage.
fn board_of(rules: &RuleConfig, rows: &[u32]) -> Board {
    let mut b = Board::new(rules.board_width, rules.board_height);
    for (y, &r) in rows.iter().enumerate() {
        b.set_row(y, r, false);
    }
    b
}

/// Boards for the I5: a five-row well (a five-line clear), a five-wide tunnel under a roof (spins), near-full rows
/// with gaps of one to five cells, and stacks that reach the spawn rows.
fn i5_boards(rules: &RuleConfig, rng: &mut Rng) -> Vec<Board> {
    let w = rules.board_width as u32;
    let full = (1u32 << w) - 1;
    let gap = |x: u32, n: u32| full & !(((1u32 << n) - 1) << x);
    let mut v = vec![
        board_of(
            rules,
            &[
                1 << 4 | 1,
                gap(4, 1),
                gap(4, 1),
                gap(4, 1),
                gap(4, 1),
                gap(4, 1),
            ],
        ),
        board_of(
            rules,
            &[gap(0, 1), gap(2, 5), full & !1 & !(0b11111 << 2), gap(0, 3)],
        ),
    ];
    for _ in 0..6 {
        let h = 2 + rng.below(8);
        let rows: Vec<u32> = (0..h)
            .map(|_| {
                let n = 1 + rng.below(5) as u32;
                gap(rng.below((w - n + 1) as usize) as u32, n)
            })
            .collect();
        v.push(board_of(rules, &rows));
    }
    for _ in 0..4 {
        let h = rules.board_height as usize - 3 + rng.below(4);
        let rows: Vec<u32> = (0..h)
            .map(|y| gap(((y as u32 * 3) % (w - 1)) + rng.below(2) as u32, 1))
            .collect();
        v.push(board_of(rules, &rows));
    }
    v
}

/// Every placement of the I5 (as the piece in play, and of the piece before it with the I5 next) agrees with
/// `Game::lock` and the frames up to the next lock: lines as scored (a five-line clear is a quad; under All-Spin
/// reversed a clear without a spin is a single), attack, counters, the board, and the top-out of the next spawn.
#[test]
fn i5_placements_agree_with_game_lock() {
    let mut stats = [0usize; 4]; // placements, five-line clears, I5 spin clears, top-outs
    for mods in [
        &[][..],
        &[ZenithMod::AllSpin],
        &[ZenithMod::AllSpinReversed],
        &[ZenithMod::VolatileReversed],
    ] {
        let (before, f0) = game_before_i5(mods);
        let mut rng = Rng::new(mods.len() as u64 + 11);
        let mut after = before.clone();
        let s = drop_to_floor(after.board(), after.rules(), after.current().unwrap());
        after.lock(s, Spin::None, f0, true);
        after.advance_to(f0 + 1);
        assert_eq!(after.current().unwrap().piece, Piece::I5, "{mods:?}");
        for (game, frame) in [(before, f0), (after, f0 + 1)] {
            let rules = game.rules().clone();
            for board in i5_boards(&rules, &mut rng) {
                let mut g = game.clone();
                g.set_board(board);
                let obs = Observation::from_game(&g, frame, vec![]);
                let mut sim = Sim::new(&rules, &obs, FPP, 0);
                let st = State::root(&obs);
                let mut moves = Vec::new();
                let opts = GenOpts {
                    twenty_g: obs.twenty_g,
                    no_soft_drop: false,
                };
                generate(g.board(), &rules, g.current().unwrap(), opts, &mut moves);
                for p in moves {
                    let ctx = format!("{mods:?}, {:?} at {:?}", p.spin, p.state);
                    let mut g = g.clone();
                    let next = g.queue()[0];
                    let res = g.lock(p.state, p.spin, frame, rules.allow_hard_drop);
                    let (probe, po) = sim.advance(&st, p, None);
                    if !res.topout {
                        g.advance_to(lock_frame(&rules, probe.frame));
                    }
                    // the holes of the lines that rose (continuous entry), as the game drew them
                    for (k, m) in newest_lines(&g, po.entered as usize)
                        .into_iter()
                        .enumerate()
                    {
                        sim.holes[k] = m;
                    }
                    let (s2, o) = sim.advance(&st, p, None);
                    assert_eq!(o.lines, res.scored_lines, "{ctx}: scored lines");
                    assert_eq!(o.raw, res.raw_attack, "{ctx}: raw attack");
                    assert_eq!(o.sent, res.sent, "{ctx}: sent");
                    assert_eq!((o.b2b_after, o.combo), (res.b2b, res.combo), "{ctx}");
                    let over = g.is_dead() || g.is_paused();
                    assert_eq!(o.dies_if_next(next), over, "{ctx}: top-out");
                    stats[0] += 1;
                    stats[1] += (res.lines == 5) as usize;
                    stats[2] += (p.state.piece == Piece::I5
                        && res.lines > 0
                        && p.spin != Spin::None) as usize;
                    stats[3] += over as usize;
                    if !over {
                        assert_eq!(s2.board, *g.board(), "{ctx}: board");
                    }
                }
            }
        }
    }
    println!(
        "I5: placements {} five-line clears {} spin clears {} top-outs {}",
        stats[0], stats[1], stats[2], stats[3]
    );
    assert!(stats[1] >= 4 && stats[2] > 0 && stats[3] > 10, "{stats:?}");
}
