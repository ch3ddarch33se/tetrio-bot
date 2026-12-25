//! Opponent-aware logic (NOTES.md §3.5): the kill check with its spike and defence estimates, target
//! selection, and the emergency-defence trigger. Garbage timing and top-out counts come from `Sim`; the attack
//! estimates are narrow searches (`search.rs`) with attack-first weights.

use tb_engine::movegen::GenOpts;
use tb_engine::piece::spawn_state;
use tb_engine::{Piece, RuleConfig};

use crate::driver::frames_per_piece;
use crate::obs::{Observation, OpponentView};
use crate::search::{Output, Params, Search, MAX_PIECES};
use crate::sim::{stack_top, Sim, State};
use crate::weights::Weights;

/// Most of our locks a spike may span.
const SPIKE_PLIES: usize = 4;
/// Most opponent locks the defence beam looks at.
const DEFENCE_PLIES: usize = 3;
/// Most opponents a defence beam is run for (the most promising ones).
const DEFENCE_CHECKS: usize = 2;
/// Each pre-pass beam (our spike, one opponent's defence) gets 1 / PREPASS_SHARE of a node budget (none below
/// PREPASS_SHARE nodes: a beam with 0 nodes would be time-bound) …
const PREPASS_SHARE: u32 = 10;
/// … or this many nodes in a time-bound search.
const TIME_BOUND_PREPASS: u32 = 4_000;

/// What the kill check found.
pub(crate) struct Verdict {
    /// The target is lethal: search with the kill overrides.
    pub kill: bool,
    /// Most lines we can land within `SPIKE_PLIES` locks (0 when no opponent was in reach).
    pub spike: u16,
    pub target: Option<usize>,
    /// The garbage already pending at the opponent the check goes for reaches their need: they are out without another
    /// attack of ours. (Judged before the hysteresis: a function of the observation.)
    pub buried: bool,
    /// Child evaluations of the pre-pass beams.
    pub nodes: u64,
}

/// The pieces that may spawn after the next lock of a player whose falling piece is `seq[0]`, followed by `seq[1..]`:
/// the next piece, and the one after it when hold is usable and the slot is empty (holding then skips one). Empty
/// when the queue is unknown.
pub(crate) fn next_spawns(seq: &[Piece], hold: Option<Piece>, hold_ok: bool) -> Vec<Piece> {
    let n = if hold_ok && hold.is_none() { 3 } else { 2 };
    seq.iter().take(n).skip(1).copied().collect()
}

/// Emergency defence: the garbage that enters over our next `emergency_pieces` locks that clear nothing would top us
/// out (the per-lock cap applies to every lock; our own pieces are not counted, so this is a lower bound).
pub(crate) fn emergency(
    sim: &Sim,
    w: &Weights,
    root: &State,
    obs: &Observation,
    hold_ok: bool,
) -> bool {
    let locks = w.emergency_pieces.round();
    if locks < 1.0 || root.garbage.total() == 0 {
        return false;
    }
    let mut seq = vec![obs.current.piece];
    seq.extend_from_slice(&obs.queue);
    let need = sim.need(&obs.board, &next_spawns(&seq, obs.hold, hold_ok));
    sim.entering(root, locks as u32) >= need
}

/// The fewest lines that put a living opponent out as the boards and meters stand: the smallest need (`Sim::need`) over
/// the pieces that may spawn next at each of them, less the lines already pending there, at least 1. An attack of fewer
/// lines finishes nobody as far as the observation tells, even if nobody cancels a line of it (u32::MAX: no opponent).
pub(crate) fn finishing_lines(sim: &Sim, obs: &Observation) -> u32 {
    let hold = sim.rules().hold;
    let lines = obs.opponents.iter().filter(|o| o.alive).map(|o| {
        let need = next_spawns(&o.queue, o.hold, hold)
            .iter()
            .map(|&p| sim.need(&o.board, &[p]))
            .min()
            .unwrap_or_else(|| sim.need(&o.board, &[]));
        need.saturating_sub(o.pending).max(1)
    });
    lines.min().unwrap_or(u32::MAX)
}

/// An opponent's position as an observation for a search: their falling piece at its spawn, nothing pending (their
/// attack then counts in full: it would cancel our garbage on their meter), the match counters taken from ours
/// (both players started together).
fn as_observation(rules: &RuleConfig, o: &OpponentView, me: &Observation) -> Observation {
    Observation {
        board: o.board.clone(),
        current: spawn_state(rules, o.queue[0]),
        hold: o.hold,
        can_hold: true,
        queue: o.queue[1..].to_vec(),
        bag: [1; 7],
        b2b: o.b2b,
        combo: o.combo,
        pieces: me.pieces,
        frame: me.frame,
        multiplier: me.multiplier,
        garbage_cap: me.garbage_cap,
        twenty_g: me.twenty_g,
        last_cleared: false,
        sent_total: 0,
        incoming: Vec::new(),
        entering: 0,
        entry_locked_until: 0,
        garbage_bonus: 0.0,
        messiness: me.messiness,
        targeted_by: 0,
        targets: Vec::new(),
        strategy: me.strategy,
        opponents: Vec::new(),
        zenith: None,
        well_left: false,
    }
}

/// The deterministic plies of a position: (piece sequence, length).
pub(crate) fn sequence(current: Piece, queue: &[Piece]) -> ([Piece; MAX_PIECES], usize) {
    let mut seq = [current; MAX_PIECES];
    let len = (1 + queue.len()).min(MAX_PIECES);
    seq[1..len].copy_from_slice(&queue[..len - 1]);
    (seq, len)
}

/// One opponent as the kill check sees it.
struct Candidate {
    index: usize,
    need: u32,
    /// The lines pending there reach the need.
    buried: bool,
    /// Lines our spike must net (after their defence): need + margin − inflight.
    threshold: f32,
    lethal: bool,
}

/// Runs a pre-pass search with a fixed budget and returns its output; with a clock (time-bound searches), None
/// when the time ran out first.
fn beam<'s>(
    search: &'s mut Search,
    p: &Params,
    budget: u32,
    clock: Option<&mut dyn FnMut() -> bool>,
) -> Option<&'s Output> {
    match clock {
        Some(c) => search.run_until(p, budget, c),
        None => Some(search.run(p, budget, &mut || false)),
    }
}

/// The kill check and target selection of NOTES.md §3.5 for `obs.opponents`.
///
/// - `need(o)`: lines that make o's next spawn collide (`Sim::need` on o's board; with no visible previews, every
///   piece's spawn); `inflight(o)` = o.pending.
/// - `spike(m)`, m ≤ 4: most lines we land within m locks (`ours`: a narrow beam with attack-first weights).
/// - `defence(o, k)`: most lines o produces within k ≤ 3 locks, k = the locks o makes before our m-th lock's attack
///   can enter (travel + our lock times, at o's pace) plus the lock that would let it in; times the cancel factor
///   (2 in the opener phase, 0 without blocking).
/// - Lethal ⇔ for some m: inflight + spike(m) − defence(o, k(m)) ≥ need + margin (`kill_margin_far` instead when
///   need exceeds the per-lock cap). Only opponents with need + margin − inflight ≤ `kill_reach` are checked, so the
///   pre-pass costs nothing in quiet positions, and none unless `safe` (our own stack below `kill_safe_height`).
/// - Time-bound searches (`nodes == 0`): the pre-pass beams stop when `out_of_time()`; an interrupted spike beam
///   finds no kill, an interrupted defence beam makes its opponent not lethal.
/// - Target: a lethal opponent (highest kill score = inflight + spike − need), else the players targeting us
///   (highest kill score), else the highest stack; the current target's value gets `target_hysteresis`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check(
    search: &mut Search,
    ours: &Params,
    obs: &Observation,
    w: &Weights,
    attack_w: &Weights,
    pps: f32,
    nodes: u32,
    current: Option<usize>,
    safe: bool,
    out_of_time: &mut dyn FnMut() -> bool,
) -> Verdict {
    let timed = nodes == 0;
    let sim = ours.sim;
    let rules = sim.rules();
    let budget = if nodes > 0 {
        nodes / PREPASS_SHARE
    } else {
        TIME_BOUND_PREPASS
    };
    let cap = sim.entry_cap();
    let mut cands: Vec<Candidate> = obs
        .opponents
        .iter()
        .enumerate()
        .filter(|(_, o)| o.alive && !o.queue.is_empty())
        .map(|(index, o)| {
            // Unknown previews: a kill is certain only when every piece's spawn is blocked.
            let next = next_spawns(&o.queue, o.hold, rules.hold);
            let need = sim.need(
                &o.board,
                if next.is_empty() {
                    sim.unknown_pieces()
                } else {
                    &next
                },
            );
            let margin = if need > cap {
                w.kill_margin_far
            } else {
                w.kill_margin
            };
            Candidate {
                index,
                need,
                buried: o.pending >= need,
                threshold: need as f32 + margin - o.pending as f32,
                lethal: false,
            }
        })
        .collect();
    let mut used = 0;
    let mut spike = [0u16; MAX_PIECES + 1];
    let in_reach =
        |c: &Candidate| safe && budget > 0 && w.kill_reach > 0.0 && c.threshold <= w.kill_reach;
    let plies = SPIKE_PLIES.min(ours.depth);
    if cands.iter().any(in_reach) {
        let p = Params {
            weights: attack_w,
            depth: plies,
            max_width: 0,
            diversity: 0,
            speculate: false,
            ..ours.clone()
        };
        if let Some(out) = beam(search, &p, budget, timed.then_some(&mut *out_of_time)) {
            spike = out.spike;
            used += out.nodes;
        }
    }

    // Defence beams for the most promising candidates our spike could kill.
    let mut order: Vec<usize> = (0..cands.len())
        .filter(|&i| in_reach(&cands[i]) && spike[plies] as f32 >= cands[i].threshold)
        .collect();
    order.sort_by(|&a, &b| cands[a].threshold.total_cmp(&cands[b].threshold));
    for &ci in order.iter().take(DEFENCE_CHECKS) {
        let o = &obs.opponents[cands[ci].index];
        let o_pps = if o.pps > 0.0 { o.pps } else { pps };
        let o_fpp = frames_per_piece(o_pps);
        let our_fpp = sim.frames_per_piece();
        // Opponent locks before the attack of our m-th lock can enter, plus the lock that would let it in.
        let k = |m: usize| {
            let window = (m as u32 - 1) * our_fpp + sim.travel();
            (1 + (window as f32 * o_pps / 60.0) as usize).min(DEFENCE_PLIES)
        };
        let factor = sim.cancel_factor(obs.pieces) as f32;
        let defence = if factor > 0.0 {
            let oobs = as_observation(rules, o, obs);
            let osim = Sim::new(rules, &oobs, o_fpp, 0);
            let (seq, len) = sequence(oobs.current.piece, &oobs.queue);
            let p = Params {
                sim: &osim,
                weights: attack_w,
                root: State::root(&oobs),
                start: oobs.current,
                seq,
                len,
                hold_root: rules.hold,
                hold: rules.hold,
                last_cleared: oobs.last_cleared,
                opts: GenOpts {
                    no_soft_drop: false,
                    ..ours.opts
                },
                spins: true,
                depth: k(plies).min(len),
                max_width: 0,
                diversity: 0,
                bag: [1.0 / 7.0; 7],
                speculate: false,
                ..ours.clone()
            };
            match beam(search, &p, budget, timed.then_some(&mut *out_of_time)) {
                Some(out) => {
                    used += out.nodes;
                    out.spike
                }
                // out of time: no verdict on this opponent
                None => continue,
            }
        } else {
            [0; MAX_PIECES + 1]
        };
        let c = &mut cands[ci];
        c.lethal =
            (1..=plies).any(|m| spike[m] as f32 - factor * defence[k(m)] as f32 >= c.threshold);
    }

    // Target selection: (tier, value), the current target's value raised by the hysteresis bonus.
    let mut best: Option<(u8, f32, usize, bool)> = None;
    // the same without the bonus: whether that opponent is buried
    let mut plain: Option<(u8, f32, bool)> = None;
    for c in &cands {
        let o = &obs.opponents[c.index];
        let kill_score = o.pending as f32 + spike[plies] as f32 - c.need as f32;
        let (tier, mut value) = if c.lethal {
            (2, kill_score)
        } else if o.targets_me {
            (1, kill_score)
        } else {
            (0, stack_top(&o.board) as f32)
        };
        if plain.is_none_or(|(t, v, _)| (tier, value) > (t, v)) {
            plain = Some((tier, value, c.buried));
        }
        if current == Some(c.index) {
            value += w.target_hysteresis;
        }
        if best.is_none_or(|(t, v, _, _)| (tier, value) > (t, v)) {
            best = Some((tier, value, c.index, c.lethal));
        }
    }
    Verdict {
        kill: best.is_some_and(|b| b.3),
        spike: spike[plies],
        target: best.map(|b| b.2),
        buried: plain.is_some_and(|p| p.2),
        nodes: used,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tb_engine::game::Game;
    use tb_engine::Board;

    use super::*;
    use crate::eval::Evaluator;

    /// `Verdict::buried` is judged without the bonus for the present target (NOTES.md §3.6): with one of two opponents
    /// buried it is the same whatever the present target is, while the target itself follows the bonus.
    #[test]
    fn buried_does_not_depend_on_the_present_target() {
        let rules = RuleConfig::default();
        let game = Game::new(Arc::new(rules.clone()), 1);
        let eval = Evaluator::new(&rules);
        let w = Weights {
            target_hysteresis: 2.0,
            ..Weights::default()
        };
        // full rows but for the right column, O pieces to come: 19 rows need 3 lines, 18 rows need 4
        let foe = |rows: usize, pending: u32| OpponentView {
            board: Board::from_strings(&vec!["XXXXXXXXX."; rows]),
            queue: vec![Piece::O; 3],
            pending,
            ..OpponentView::from_game(&game, 1, false, 3.0)
        };
        // the check goes for the higher stack, unless the lower one, a row below, is the present target
        for (foes, buried) in [
            ([foe(19, 3), foe(18, 3)], true),
            ([foe(19, 2), foe(18, 4)], false),
        ] {
            let obs = Observation::from_game(&game, 0, foes.to_vec());
            let sim = Sim::new(&rules, &obs, 20, 0);
            let out = |o: &OpponentView| o.pending >= sim.need(&o.board, &[Piece::O]);
            assert_eq!(foes.each_ref().map(out), [buried, !buried]);
            let (seq, len) = sequence(obs.current.piece, &obs.queue);
            let p = Params {
                sim: &sim,
                eval: &eval,
                weights: &w,
                root: State::root(&obs),
                start: obs.current,
                seq,
                len,
                hold_root: true,
                hold: true,
                last_cleared: obs.last_cleared,
                opts: GenOpts::default(),
                spins: true,
                depth: 1,
                max_width: 0,
                diversity: 0,
                bag: [1.0 / 7.0; 7],
                speculate: false,
                root_filter: None,
            };
            let mut search = Search::new();
            // (not `safe`: no attack of ours is searched, the stacks alone decide)
            let mut ask = |current| {
                let v = check(
                    &mut search,
                    &p,
                    &obs,
                    &w,
                    &w,
                    3.0,
                    1_000,
                    current,
                    false,
                    &mut || false,
                );
                (v.target, v.buried)
            };
            assert_eq!(ask(None), (Some(0), buried));
            assert_eq!(ask(Some(0)), (Some(0), buried));
            assert_eq!(ask(Some(1)), (Some(1), buried));
        }
    }
}
