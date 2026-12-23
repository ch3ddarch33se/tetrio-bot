//! Real TETR.IO games replayed frame by frame through `realtime::Controller` + `Game`, compared with what the
//! replay records.
//!
//! Replay files are third-party data and are not part of the repository: the test reads every `*.ttr` / `*.ttrm`
//! below the directories of `TETRIO_REPLAY_DIR` (a `:`-separated list, searched recursively) and passes with a
//! "skipped" message when the variable is unset. One verdict line per replay / round / player goes to the log file
//! `TETRIO_REPLAY_LOG` (default: `tb-engine-replay.log` in the system temp directory): "exact", the FIRST
//! divergence (frame, field, expected, got), or "skipped" with the reason. The test
//! fails on any divergence in a supported replay. Files are labelled by their position in the sorted file list, mode,
//! recording month and size, never by name: replay file names and the recorded user names are personal data and
//! stay out of every log line.
//!
//! # Format (TETR.IO replay version 1 files, client options version 19)
//! - `.ttr` (single player): `{id, gamemode ("40l", "blitz", "zenith", …), ts, users, version: 1, replay: {frames,
//!   events, options, results}}`. `.ttrm` (multiplayer): `{…, replay: {leaderboard, rounds: [[player…]…]}}`, each
//!   player `{id, username, active, alive, lifetime, naturalorder, stats, replay: {frames, events, options,
//!   results}}`; every player of a round has an independent event stream and frame counter.
//! - `options`: the game options that differ from the client's engine defaults (effective options = OptionsList
//!   defaults + this object, see `RuleConfig::from_tetrio_options`), plus `seed`, `gameid` and the player's
//!   `handling` `{das, arr, dcd, sdf, safelock, cancel, may20g, irs, ihs}`.
//! - `events`: `{frame, type, data}` sorted by frame; within a frame the client handles them in recorded order
//!   (EventStreamManager.Pull) before the rest of the frame (shift, fall, timers):
//!   - `start` (frame 0); `full` `{game: {board, bag, hold, g, controlling, falling, handling, playing}, stats}`: a
//!     snapshot taken at the end of the previous frame (the recordings keep only the one at frame 0, taken before
//!     the first piece entered);
//!   - `keydown` / `keyup` `{key, subframe, hoisted?}` (key names as `realtime::Key`; `hoisted`: held before play
//!     started);
//!   - `ige` `{id, frame, type, data}`: `target {targets: [gameid]}`, `allow_targeting {value}`, `targeted {gameid,
//!     value}`, `kev {victim, killer}`, `interaction {type: "garbage", amt, gameid (sender), frame (sender's frame
//!     at the send), cid, iid, ackiid, x, y, size}` (the attack is added to the queue in flight, after the
//!     zero-passthrough acknowledgement cancel against this player's own sends to the sender), `interaction_confirm`
//!     (same data; its travel of `garbagespeed` frames starts at the event's frame). Quick Play (`gamemode` zenith /
//!     zenithex, options `zenith: true`) sends one `interaction` per chunk of at most 4 lines, without `cid`, with
//!     the sender's altitude `zthalt`; the receiver runs the zenith receive pipeline on it at once and merges a
//!     sender's chunks at the end of the frame (`Sim::zenith_attack`);
//!   - `end` `{gameoverreason, killer, options (all effective options), aggregatestats, stats, game (as in
//!     full)}` — some rooms record an empty end event; 40L records `{reason}`.
//! - `game.board`: `boardheight + boardbuffer` rows top-down, cells `null`, a piece letter or `"gb"` (garbage);
//!   `game.bag`: the next pieces; `game.falling`: `{type, x (centre column: our x + matrix dx), y (top-down,
//!   fractional: rows − our y), r, hy, locking, lockresets, …}`.
//! - `results` `{aggregatestats, stats, gameoverreason}`: `stats` = `{lines, piecesplaced, holds, btb, topbtb,
//!   combo, topcombo, tspins, clears {…}, garbage {sent, sent_nomult, received, attack, cleared, maxspike…}, kills,
//!   score, level, level_lines, level_lines_needed, zenlevel, zenprogress, finaltime (game time of the end, ms),
//!   zenith {altitude, rank, peakrank, avgrankpts, floor, targetingfactor, targetinggrace, totalbonus, revives,
//!   speedrun, splits, …}}`; `btb` / `combo` are our counters + 1. Quick Play files record no `full` snapshot and
//!   an `end` of `{reason}` only, so their board, hold, queue and falling piece are never compared; the stats, the
//!   floor times (`splits`) and the end are.
//! - Legacy files (`{data: [{board, replays}…]}`, `ismulti`, options version 18) predate this format; the client
//!   refuses the multiplayer ones and re-simulates the single-player ones with its current engine (skipped here).
//! - Client-build differences the options do not record are told apart by the file's `ts` (`import_rules`).
//! - A top out, or a cleared objective (checked after the frame's events), happens inside the end frame; a win by an
//!   opponent's death ends before it. A top out caused by a Hold is exported before Hold writes the slot.
//!
//! Not compared: `inputs` / `finesse` (client input accounting), `maxspike*` (the client's spike clock is not
//! modelled), `aggregatestats` (derived), the shift state (`controlling`), `finaltime` of a game won by the
//! opponent's death, the level-line counters without levels, and the cosmetic / Duo `stats.zenith` fields (see
//! `compare_zenith`). A Quick Play stream's own sends cannot be checked against a receiver (single-player files).

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use tb_engine::game::{Game, Outcome, GARBAGE_KIND};
use tb_engine::kicks_data::MATRIX_CENTRE;
use tb_engine::realtime::{self, Controller, Key, KeyEvent};
use tb_engine::scoring;
use tb_engine::zenith::ZenithState;
use tb_engine::{KickSet, Mode, Objective, Passthrough, Piece, RuleConfig, Spin};

/// A comparison that failed.
#[derive(Debug)]
struct Divergence {
    frame: u32,
    field: String,
    expected: String,
    got: String,
}

impl Divergence {
    fn new(frame: u32, field: &str, expected: impl ToString, got: impl ToString) -> Self {
        Divergence {
            frame,
            field: field.to_string(),
            expected: expected.to_string(),
            got: got.to_string(),
        }
    }
}

/// One outgoing interaction of the replayed player (TETR.IO Offence: one per target per sent chunk). `frame` is
/// the frame whose events were being handled, also for a lock in the end-of-frame fall (stamped one frame later by
/// the engine): the receivers' recordings stamp interactions with the sender's replay frame (observed in the
/// recordings: end-of-frame lock-delay locks arrive stamped with the frame before the lock's).
#[derive(Clone, Copy, Debug)]
struct Outgoing {
    target: u64,
    iid: u64,
    amt: u16,
    frame: u32,
}

/// A replayed player stream.
struct Run {
    gameid: Option<u64>,
    frames: u32,
    locks: u32,
    sends: Vec<Outgoing>,
    divergences: Vec<Divergence>,
    trace: String,
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn int(v: &Value) -> Option<u64> {
    v.as_f64()
        .filter(|x| x.fract() == 0.0 && *x >= 0.0)
        .map(|x| x as u64)
}

/// The client's game time in ms at game frame `frame` (`esm.frame`) and `subframe`.
// src: TETR.IO client GetGameTime (`1000 · (esm.frame + subframe) / 60`)
fn game_time(frame: u32, subframe: f64) -> f64 {
    1000.0 * (frame as f64 + subframe) / 60.0
}

/// The client's subframe after these key events (`_ProcessSubframe` keeps the largest one reached; 0 at frame start).
fn reached(keys: &[KeyEvent]) -> f64 {
    keys.iter().map(|k| k.subframe).fold(0.0, f64::max)
}

/// The client's piece name ("z" … "t", "i5").
fn letter(p: Piece) -> String {
    match p {
        Piece::I5 => "i5".to_string(),
        p => p.to_char().to_ascii_lowercase().to_string(),
    }
}

/// The `clears` stat a lock counts in (none for 0-line non-spins and for 6+ lines).
// src: TETR.IO client AnnounceLines (`switch (lines)`: 0 ⇒ minitspins / realtspins; 1–4 ⇒ singles…quads with
// mini / spin variants; 5 ⇒ tspinpentas (any spin) / pentas)
fn clear_kind(lines: u8, spin: Spin) -> Option<&'static str> {
    const NONE: [&str; 6] = ["", "singles", "doubles", "triples", "quads", "pentas"];
    const MINI: [&str; 6] = [
        "minitspins",
        "minitspinsingles",
        "minitspindoubles",
        "minitspintriples",
        "minitspinquads",
        "tspinpentas",
    ];
    const FULL: [&str; 6] = [
        "realtspins",
        "tspinsingles",
        "tspindoubles",
        "tspintriples",
        "tspinquads",
        "tspinpentas",
    ];
    let l = lines as usize;
    let k = match spin {
        _ if l > 5 => return None,
        Spin::None => NONE[l],
        Spin::Mini => MINI[l],
        Spin::Full => FULL[l],
    };
    (!k.is_empty()).then_some(k)
}

/// The client's stats as far as the engine determines them.
#[derive(Default)]
struct Stats {
    holds: BTreeSet<u32>,
    topbtb: i64,
    topcombo: i64,
    tspins: u64,
    clears: BTreeMap<&'static str, u64>,
    received: u64,
    cleared: u64,
    sent_nomult: u64,
    kills: u64,
}

/// TETR.IO's zero-passthrough acknowledgement bookkeeping per opponent (garbageacknowledgements).
#[derive(Default)]
struct Acks {
    incoming: BTreeMap<u64, u64>,
    outgoing: BTreeMap<u64, Vec<(u64, u64)>>,
}

/// A Quick Play run as the client's handlers drive it: the engine's per-seat `ZenithState` fed with the stream's own
/// keys and IGEs, and the `stats.zenith` values the client derives from it.
struct Zenith {
    run: ZenithState,
    /// Sender gameid → the engine's sender index (attacks of one sender arriving in a frame are merged).
    senders: BTreeMap<u64, u8>,
    /// Segments up to this id are counted in `garbage.received`.
    seen_segment: u32,
    total_bonus: f64,
    peak_rank: f64,
    rank_sum: f64,
    /// Game time (ms) each floor from 2 on was reached.
    splits: [u64; 9],
}

impl Zenith {
    /// `award` gives altitude bonus through `GiveBonus`, which the client also adds to `stats.zenith.totalbonus`
    /// (the bonus queue only grows there).
    // src: TETR.IO client ZenithManager.GiveBonus (`bonusremaining += e`, `stats.zenith.totalbonus += e`)
    fn bonus(&mut self, award: impl FnOnce(&mut ZenithState)) {
        let before = self.run.bonus_remaining();
        award(&mut self.run);
        self.total_bonus += self.run.bonus_remaining() - before;
    }
}

/// The replay context of one player stream.
struct Sim<'a> {
    rules: Arc<RuleConfig>,
    game: Game,
    ctl: Controller,
    gameid: Option<u64>,
    targets: Vec<u64>,
    enemies: BTreeSet<u64>,
    acks: Acks,
    interaction_id: u64,
    /// (sender gameid, cid) → our segment id.
    segments: BTreeMap<(Option<u64>, u64), u32>,
    stats: Stats,
    sends: Vec<Outgoing>,
    locks: u32,
    frame: &'a Cell<u32>,
    /// The hold slot the client's end snapshot shows when a Hold topped out: the client takes the snapshot inside
    /// Hold, before `hold = old` runs (see `frame`).
    snapshot_hold: Option<Option<Piece>>,
    /// Per-lock / per-IGE trace lines (`TETRIO_REPLAY_TRACE`), None when not traced.
    trace: Option<String>,
    /// Quick Play (`zenith` options): the run.
    zenith: Option<Zenith>,
    /// The client's game time when the game ended by a top out or a cleared objective (`stats.finaltime`).
    end_time: Option<f64>,
}

impl Sim<'_> {
    fn note(&mut self, line: impl FnOnce(&Game) -> String) {
        if let Some(t) = self.trace.as_mut() {
            t.push_str(&line(&self.game));
            t.push('\n');
        }
    }

    /// A hold was used on the current piece (TETR.IO counts every Hold, the initial one included).
    fn observe_hold(&mut self) {
        if self.game.current().is_some() && self.rules.hold && !self.game.can_hold() {
            self.stats.holds.insert(self.game.entry().serial);
        }
    }

    /// One IGE in the client's handling (IGEManager._IGEAction).
    // src: TETR.IO client _IGEAction (interaction → AddPendingGarbage, interaction_confirm → IncomingAttack, target →
    // SetTargets, targeted → AddEnemy / RemoveEnemy, allow_targeting → SetEnabled, kev → RemovePlayer + kills)
    fn ige(&mut self, e: &Value, frame: u32) -> Result<(), String> {
        let d = &e["data"]["data"];
        let kind = e["data"]["type"].as_str().unwrap_or("?");
        match kind {
            "target" => {
                self.targets = d["targets"]
                    .as_array()
                    .ok_or("target without targets")?
                    .iter()
                    .filter_map(int)
                    .collect();
            }
            // the targeting manager's own strategy updates: targets still come from `target` IGEs
            "allow_targeting" => {}
            "targeted" => {
                let id = int(&d["gameid"]).ok_or("targeted without gameid")?;
                if d["value"] == true {
                    self.enemies.insert(id);
                } else {
                    self.enemies.remove(&id);
                }
                self.game.set_targeted_by(self.enemies.len() as u8);
            }
            "kev" => {
                if let Some(v) = int(&d["victim"]["gameid"]) {
                    self.targets.retain(|&t| t != v);
                    self.enemies.remove(&v);
                    self.game.set_targeted_by(self.enemies.len() as u8);
                }
                if int(&d["killer"]["gameid"]).is_some()
                    && int(&d["killer"]["gameid"]) == self.gameid
                {
                    self.stats.kills += 1;
                    if let Some(z) = &mut self.zenith {
                        // src: kev `wasSnowball` (2025-12 event builds), see ZenithState::award_snowball_kill
                        if d["wasSnowball"] == true {
                            z.bonus(ZenithState::award_snowball_kill);
                        } else {
                            z.bonus(ZenithState::award_kill);
                        }
                    }
                }
            }
            "interaction" if d["type"] == "garbage" && self.zenith.is_some() => {
                self.zenith_attack(d, frame)?
            }
            "interaction" if d["type"] == "garbage" => self.add_pending(d, frame)?,
            "interaction_confirm" if d["type"] == "garbage" => self.incoming_attack(d, frame),
            _ => return Err(format!("IGE {kind} ({}) is not supported", d["type"])),
        }
        Ok(())
    }

    // src: TETR.IO client AddPendingGarbage (acknowledgement cancel for zero / consistent passthrough, then
    // receivemultiplier / absolute cap / in flight when it has a cid; NOTES.md §2.7)
    fn add_pending(&mut self, d: &Value, frame: u32) -> Result<(), String> {
        let sender = int(&d["gameid"]);
        let mut amt = int(&d["amt"]).ok_or("interaction without amt")?;
        let size = int(&d["size"]).unwrap_or(self.rules.garbage.hole_size as u64);
        if size != self.rules.garbage.hole_size as u64 {
            return Err(format!(
                "interaction hole size {size} differs from garbageholesize"
            ));
        }
        if let (Some(s), Passthrough::Zero | Passthrough::Consistent) =
            (sender, self.rules.garbage.passthrough)
        {
            let iid = int(&d["iid"]).unwrap_or(0);
            let ackiid = int(&d["ackiid"]).unwrap_or(0);
            let inc = self.acks.incoming.entry(s).or_insert(0);
            *inc = (*inc).max(iid);
            if let Some(out) = self.acks.outgoing.get_mut(&s) {
                out.retain_mut(|(oiid, oamt)| {
                    if *oiid <= ackiid {
                        return false;
                    }
                    let t = (*oamt).min(amt);
                    *oamt -= t;
                    amt -= t;
                    *oamt > 0
                });
            }
        }
        let amt = u16::try_from(amt).map_err(|_| "interaction amount too large")?;
        self.note(|g| {
            format!(
                "  {frame}: interaction iid {} cid {} amt {} -> {amt} after acks (pending {})",
                d["iid"],
                d["cid"],
                d["amt"],
                g.pending_garbage()
            )
        });
        match int(&d["cid"]) {
            Some(cid) => {
                if let Some(id) = self.game.receive_unconfirmed(amt, 0) {
                    self.segments.insert((sender, cid), id);
                }
            }
            None => {
                if let Some(id) = self.game.receive_garbage(amt, 0, frame) {
                    self.stats.received += self.segment_amount(id);
                }
            }
        }
        Ok(())
    }

    /// A Quick Play attack: the zenith receive pipeline runs now, on the receiver's frame (height multiplier from the
    /// sender's altitude `zthalt`, sickness bump, grace, rounding), and the result waits for the end of the frame,
    /// where the attacks of one sender are merged (`ZenithState::frame`). No acknowledgement cancel: Quick Play
    /// passthrough is "full".
    // src: TETR.IO client AddPendingGarbage zenith branch (`t.hesitatedattacks.push(F)`), ProcessHesitatedAttacks
    // (NOTES.md §2.9)
    fn zenith_attack(&mut self, d: &Value, frame: u32) -> Result<(), String> {
        let gameid = int(&d["gameid"]).ok_or("Quick Play interaction without gameid")?;
        let amt = int(&d["amt"])
            .and_then(|a| u16::try_from(a).ok())
            .ok_or("Quick Play interaction without a valid amt")?;
        let altitude = num(&d["zthalt"]).ok_or("Quick Play interaction without zthalt")?;
        if int(&d["size"]).is_some_and(|s| s != self.rules.garbage.hole_size as u64) {
            return Err("interaction hole size differs from garbageholesize".into());
        }
        let z = self.zenith.as_mut().expect("a Quick Play stream");
        let sender = match z.senders.get(&gameid) {
            Some(&s) => s,
            None => {
                let s = u8::try_from(z.senders.len() + 1)
                    .map_err(|_| "more than 255 Quick Play attackers")?;
                z.senders.insert(gameid, s);
                s
            }
        };
        z.run.receive(sender, amt, altitude, frame, &mut self.game);
        self.note(|g| {
            format!(
                "  {frame}: zenith attack {amt} from sender {sender} at {altitude} m (pending {})",
                g.pending_garbage()
            )
        });
        Ok(())
    }

    /// Quick Play: the end of the client's frame `game_frame` (`ProcessHesitatedAttacks`, `zthm.Update`; `subframe`:
    /// the frame's last key subframe, part of the game time), then the `stats.zenith` bookkeeping and the attacks that
    /// entered the pending queue (`garbage.received`).
    // src: TETR.IO client frame loop (`…, atm.ProcessHesitatedAttacks(), …, zthm.Update()`), ZenithManager.Update
    // (`peakrank = max(rank, peakrank)`, `avgrankpts += rank`, floor change: `splits[a − 2] =
    // Math.round(lm.GetGameTime())`), GetGameTime (`1000 · (esm.frame + subframe) / 60`), IncomingAttack
    // (`stats.garbage.received += amt` for each attack that enters the queue, windup parts included)
    fn zenith_frame(&mut self, game_frame: u32, subframe: f64) {
        let Some(z) = self.zenith.as_mut() else {
            return;
        };
        let floor = z.run.floor();
        // the engine's run skips the frame once the game is over
        let updated = self.game.outcome().is_none();
        z.run.frame(game_frame, &mut self.game);
        if updated {
            z.peak_rank = z.peak_rank.max(z.run.rank());
            z.rank_sum += z.run.rank();
        }
        let now = z.run.floor();
        if now != floor && now >= 2 {
            z.splits[now as usize - 2] =
                (1000.0 * (game_frame as f64 + subframe) / 60.0 + 0.5).floor() as u64;
        }
        for s in self.game.garbage().segments() {
            if s.id > z.seen_segment {
                self.stats.received += s.amount as u64;
            }
        }
        z.seen_segment = self
            .game
            .garbage()
            .segments()
            .iter()
            .map(|s| s.id)
            .max()
            .unwrap_or(0)
            .max(z.seen_segment);
    }

    fn segment_amount(&self, id: u32) -> u64 {
        self.game
            .garbage()
            .segments()
            .iter()
            .find(|s| s.id == id)
            .map_or(0, |s| s.amount as u64)
    }

    // src: TETR.IO client IncomingAttack (the segment with this cid, if still queued: `stats.garbage.received +=
    // amt` (what is left of it), travel of garbagespeed frames)
    fn incoming_attack(&mut self, d: &Value, frame: u32) {
        let Some(cid) = int(&d["cid"]) else {
            return;
        };
        let Some(&id) = self.segments.get(&(int(&d["gameid"]), cid)) else {
            return;
        };
        let left = self.segment_amount(id);
        if self.game.confirm_garbage(id, frame) {
            self.stats.received += left;
        }
        self.note(|_| format!("  {frame}: confirm cid {cid}: {left} left"));
    }

    /// Runs frame `f` with its key events and IGEs (IGE positions = number of key events before them): IGEs before a
    /// lock among the keys are applied before it, the rest before the end-of-frame fall, as the client handles all of
    /// a frame's events first (`Controller::tick_events`). Returns whether the game is over.
    fn frame(
        &mut self,
        f: u32,
        keys: &[KeyEvent],
        iges: &[(usize, &Value)],
    ) -> Result<bool, String> {
        let mut next_ige = 0;
        let hold_before = self.game.hold_piece();
        let mut req = self.ctl.tick_events(&mut self.game, keys);
        // the first time the frame stops without a lock, its keys are done and the fall is next
        let mut before_fall = true;
        loop {
            let Some(q) = req else {
                if !before_fall {
                    break;
                }
                before_fall = false;
                for (_, e) in &iges[next_ige..] {
                    self.ige(e, f)?;
                }
                next_ige = iges.len();
                req = self.ctl.resume(&mut self.game);
                continue;
            };
            let handled = self.ctl.keys_handled();
            let before = handled.unwrap_or(usize::MAX);
            while next_ige < iges.len() && iges[next_ige].0 <= before {
                self.ige(iges[next_ige].1, f)?;
                next_ige += 1;
            }
            self.observe_hold();
            self.frame.set(q.frame);
            // as Match::lock_unchecked: the drop rows the controller counted score before the lock
            self.game.credit_drops(q.soft_rows, q.hard_rows);
            let res = self.game.lock(q.state, q.spin, q.frame, q.hard);
            if let Some(z) = &mut self.zenith {
                z.bonus(|run| run.on_lock(&res));
            }
            self.locks += 1;
            let cs = self.game.combo_state();
            self.stats.topbtb = self.stats.topbtb.max(cs.b2b as i64 + 1);
            self.stats.topcombo = self.stats.topcombo.max(cs.combo as i64 + 1);
            if res.spin != Spin::None {
                self.stats.tspins += 1;
            }
            if let Some(k) = clear_kind(res.scored_lines, res.spin) {
                *self.stats.clears.entry(k).or_default() += 1;
            }
            if res.pc && self.rules.all_clear.is_some() {
                *self.stats.clears.entry("allclear").or_default() += 1;
            }
            self.stats.cleared += res.garbage_cleared as u64;
            self.note(|g| {
                format!(
                    "{} {} {:?} lines {} spin {:?} pc {} gc {} b2b {} combo {} raw {:?} sent {:?} surge {} cancelled {} tanked {:?} pending {} next {}",
                    q.frame,
                    if q.hard { "hard" } else { "soft" },
                    q.state,
                    res.lines,
                    res.spin,
                    res.pc,
                    res.garbage_cleared,
                    res.b2b,
                    res.combo,
                    res.raw_attack.amounts().as_slice(),
                    res.sent.as_slice(),
                    res.surge,
                    res.cancelled,
                    res.tanked.iter().map(|t| t.column).collect::<Vec<_>>(),
                    g.pending_garbage(),
                    g.current().map_or("-".to_string(), |c| letter(c.piece)),
                )
            });
            for &n in res.sent.as_slice() {
                // src: TETR.IO client Offence (`sent_nomult += floor(n / garbagemultiplier)`, one interaction per
                // target with `++interactionid`, recorded for the acknowledgement cancel)
                self.stats.sent_nomult += (n as f64 / self.game.multiplier()).floor() as u64;
                for &target in &self.targets {
                    self.interaction_id += 1;
                    if matches!(
                        self.rules.garbage.passthrough,
                        Passthrough::Zero | Passthrough::Consistent
                    ) {
                        self.acks
                            .outgoing
                            .entry(target)
                            .or_default()
                            .push((self.interaction_id, n as u64));
                    }
                    self.sends.push(Outgoing {
                        target,
                        iid: self.interaction_id,
                        amt: n,
                        frame: f,
                    });
                }
            }
            self.ctl.after_lock(&self.game, &res);
            self.observe_hold();
            if self.game.is_dead() {
                // Among the keys the game frame is still f; a hard drop has reached its key's subframe, a lock-delay
                // lock happened while catching up to key k's (GameOver runs inside that Fall, before `subframe = e`).
                // In the end-of-frame fall the game frame is f + 1.
                // src: TETR.IO client frame loop (`esm.Pull(), esm.AdvanceFrame(), …, fm.Fall()`), _ProcessSubframe
                // (`ProcessAllShift(t), fm.Fall(t), S.subframe = e`), GameOver (`stats.finaltime = GetGameTime()`)
                self.end_time = Some(match handled {
                    Some(k) => game_time(f, reached(&keys[..k + q.hard as usize])),
                    None => game_time(f + 1, reached(keys)),
                });
                return Ok(true);
            }
            req = self.ctl.resume(&mut self.game);
        }
        self.observe_hold();
        // A death outside a lock that changed the hold slot came from the block out of the piece a Hold brought in
        // (after a successful hold only a lock can kill). The client exports its end event inside that Hold, before
        // the slot is written, so the snapshot shows the slot as it was before the Hold.
        // src: TETR.IO client Hold (`const n = this.piece.type; this.Next(this.S.hold, t, !0), …, this.S.hold = n`),
        // Next (`ConsiderBlockout(i, n) ? LoseStockOrGameOver(…)`), GameOver (`iom.replay.PushEvent("end",
        // siom.Export())`; Snapshot: `hold: {piece: t.hold, …}`)
        if self.game.is_dead() && self.game.hold_piece() != hold_before {
            self.snapshot_hold = Some(hold_before);
            // during the frame's keys: game frame f, at the subframe of the (first, the only accepted) hold
            if let Some(k) = keys.iter().position(|k| k.down && k.key == Key::Hold) {
                self.end_time = Some(game_time(f, reached(&keys[..=k])));
            }
        }
        Ok(self.game.is_dead())
    }
}

/// A board row in the client's letters (`.` empty, `G` garbage), from our cells.
fn our_row(g: &Game, y: usize) -> String {
    (0..g.board().width())
        .map(|x| match g.cell_kind(x, y) {
            0 => '.',
            GARBAGE_KIND => 'G',
            k => letter(Piece::from_index(k as usize - 1).expect("piece kind"))
                .chars()
                .next()
                .unwrap_or('?'),
        })
        .collect()
}

fn client_row(row: &Value) -> String {
    row.as_array()
        .map(|cells| {
            cells
                .iter()
                .map(|c| match c.as_str() {
                    None => '.',
                    Some("gb") => 'G',
                    Some(s) if s.len() == 1 => s.chars().next().unwrap_or('?'),
                    Some(_) => '?',
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Compares a client game snapshot (`full` / `end` event `game`) with our state.
fn compare_game(sim: &Sim, frame: u32, game: &Value, out: &mut Vec<Divergence>) {
    let g = &sim.game;
    if let Some(rows) = game["board"].as_array() {
        let total = g.board().total_rows();
        if rows.len() != total {
            out.push(Divergence::new(frame, "board rows", rows.len(), total));
        } else {
            // bottom row first, so the first difference is the lowest one
            for y in 0..total {
                let (theirs, ours) = (client_row(&rows[total - 1 - y]), our_row(g, y));
                if theirs != ours {
                    out.push(Divergence::new(
                        frame,
                        &format!("board row {y} (from the bottom)"),
                        theirs,
                        ours,
                    ));
                    break;
                }
            }
        }
    }
    let hold = game["hold"]["piece"].as_str().unwrap_or("-").to_string();
    let ours = sim
        .snapshot_hold
        .unwrap_or(g.hold_piece())
        .map_or("-".to_string(), letter);
    if hold != ours {
        out.push(Divergence::new(frame, "hold", hold, ours));
    }
    if let Some(bag) = game["bag"].as_array() {
        let theirs: String = bag.iter().filter_map(|p| p.as_str()).collect();
        let ours: String = g.queue().iter().map(|&p| letter(p)).collect();
        let n = theirs.len().min(ours.len());
        if theirs[..n] != ours[..n] {
            out.push(Divergence::new(frame, "next queue", theirs, ours));
        }
    }
    let f = &game["falling"];
    let Some(p) = sim.ctl.piece() else {
        return;
    };
    // falling: x / y are the matrix centre (our x + dx; our y − (dy − 1), top-down from the board top: dx, dy from
    // `MATRIX_CENTRE`); kicksets with additional offsets fold them into the client's x / y
    // src: TETR.IO client constants.tetrominoes (`matrix.dx`, `dy`), FallingManager.Next (`y = B − 2.04 + oy`)
    let (dx, dy) = MATRIX_CENTRE[p.state.piece as usize];
    let total = g.board().total_rows() as f64;
    let plain = matches!(
        sim.rules.kickset,
        KickSet::Srs | KickSet::SrsPlus | KickSet::SrsX | KickSet::TetraX | KickSet::None
    );
    let checks: [(&str, Value, Value, bool); 6] = [
        (
            "falling.type",
            f["type"].clone(),
            letter(p.state.piece).into(),
            true,
        ),
        ("falling.r", f["r"].clone(), p.state.rot.into(), true),
        ("falling.x", f["x"].clone(), (p.state.x + dx).into(), plain),
        (
            "falling.y",
            f["y"].clone(),
            (total - p.y + (dy - 1) as f64).into(),
            plain,
        ),
        (
            "falling.locking",
            f["locking"].clone(),
            p.locking.into(),
            true,
        ),
        (
            "falling.lockresets",
            f["lockresets"].clone(),
            p.lock_resets.into(),
            true,
        ),
    ];
    for (field, theirs, ours, on) in checks {
        let same = match (num(&theirs), num(&ours)) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-9,
            _ => theirs == ours,
        };
        if on && !same {
            out.push(Divergence::new(frame, field, theirs, ours));
        }
    }
}

/// Compares the client's final stats with ours.
fn compare_stats(sim: &Sim, frame: u32, s: &Value, out: &mut Vec<Divergence>) {
    let g = &sim.game;
    let cs = g.combo_state();
    let st = &sim.stats;
    let mut fields: Vec<(&str, Value, u64)> = vec![
        // the falling piece's soft-drop rows are scored by the client as they fall, by the engine at the lock
        (
            "score",
            s["score"].clone(),
            g.score() + sim.ctl.pending_soft_rows() as u64 * scoring::SOFT_DROP,
        ),
        ("level", s["level"].clone(), g.level() as u64),
        ("zenlevel", s["zenlevel"].clone(), g.zen_level() as u64),
        ("lines", s["lines"].clone(), g.lines() as u64),
        ("piecesplaced", s["piecesplaced"].clone(), g.pieces() as u64),
        ("btb", s["btb"].clone(), (cs.b2b + 1) as u64),
        ("topbtb", s["topbtb"].clone(), st.topbtb as u64),
        ("combo", s["combo"].clone(), (cs.combo + 1) as u64),
        ("topcombo", s["topcombo"].clone(), st.topcombo as u64),
        ("tspins", s["tspins"].clone(), st.tspins),
        ("kills", s["kills"].clone(), st.kills),
        (
            "garbage.sent",
            s["garbage"]["sent"].clone(),
            g.sent_total() as u64,
        ),
        (
            "garbage.sent_nomult",
            s["garbage"]["sent_nomult"].clone(),
            st.sent_nomult,
        ),
        (
            "garbage.attack",
            s["garbage"]["attack"].clone(),
            g.attack_total() as u64,
        ),
        (
            "garbage.received",
            s["garbage"]["received"].clone(),
            st.received,
        ),
        (
            "garbage.cleared",
            s["garbage"]["cleared"].clone(),
            st.cleared,
        ),
    ];
    // src: TETR.IO client ScoreToZenProgress / ZenLevelup (`zenprogress`, 0 with zen leveling off)
    if num(&s["zenprogress"]).is_some_and(|p| (p - g.zen_progress()).abs() > 1e-9) {
        out.push(Divergence::new(
            frame,
            "stats.zenprogress",
            &s["zenprogress"],
            g.zen_progress(),
        ));
    }
    // the level-line counters (`level_lines`, `level_lines_needed`) mean something only with levels on
    if sim.rules.levels.is_some() {
        let (lines, needed) = g.level_progress();
        fields.push(("level_lines", s["level_lines"].clone(), lines as u64));
        fields.push((
            "level_lines_needed",
            s["level_lines_needed"].clone(),
            needed as u64,
        ));
    }
    // holds cannot be told apart under infinite hold (no hold lock)
    if !sim.rules.infinite_hold {
        fields.push(("holds", s["holds"].clone(), st.holds.len() as u64));
    }
    if let Some(clears) = s["clears"].as_object() {
        for (k, v) in clears {
            let ours = st.clears.get(k.as_str()).copied().unwrap_or(0);
            if int(v) != Some(ours) {
                out.push(Divergence::new(
                    frame,
                    &format!("stats.clears.{k}"),
                    v,
                    ours,
                ));
            }
        }
    }
    for (field, theirs, ours) in fields {
        if !theirs.is_null() && int(&theirs) != Some(ours) {
            out.push(Divergence::new(
                frame,
                &format!("stats.{field}"),
                theirs,
                ours,
            ));
        }
    }
}

/// Compares the client's final `stats.zenith` with the run. Not compared: `speedrun` / `speedrun_seen` (the cosmetic
/// HYPERSPEED flag, not modelled) and `revivesTotal` / `revivesMaxOfBoth` (Duo).
// src: TETR.IO client ZenithManager.Update (rank, peakrank, avgrankpts, altitude, floor, splits, targetingfactor,
// targetinggrace), GiveBonus (totalbonus), revives (Duo only)
fn compare_zenith(z: &Zenith, frame: u32, s: &Value, out: &mut Vec<Divergence>) {
    let r = &z.run;
    let fields: [(&str, f64); 9] = [
        ("altitude", r.altitude()),
        ("rank", r.rank()),
        ("peakrank", z.peak_rank),
        ("avgrankpts", z.rank_sum),
        ("floor", r.floor() as f64),
        ("targetingfactor", r.targeting_factor()),
        ("targetinggrace", r.grace() as f64),
        ("totalbonus", z.total_bonus),
        ("revives", 0.0),
    ];
    for (field, ours) in fields {
        let theirs = &s[field];
        // the client's float arithmetic is replicated: equal up to rounding noise in the last bits
        if num(theirs).is_none_or(|t| (t - ours).abs() > 1e-9 * t.abs().max(1.0)) {
            out.push(Divergence::new(
                frame,
                &format!("stats.zenith.{field}"),
                theirs,
                ours,
            ));
        }
    }
}

/// `stats.zenith.splits`: the game time each floor from 2 on was reached.
fn compare_splits(z: &Zenith, frame: u32, s: &Value, out: &mut Vec<Divergence>) {
    let theirs: Vec<u64> = s["splits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(int)
        .collect();
    // stamped at the first floor reached at a different time, as the replay frame of the earlier of the two times
    // (game time t ms is in game frame floor(0.06·t), replay frame one less; 0 = floor not reached)
    let first = (0..z.splits.len())
        .filter(|&k| theirs.get(k).copied().unwrap_or(0) != z.splits[k])
        .flat_map(|k| [theirs.get(k).copied().unwrap_or(0), z.splits[k]])
        .filter(|&ms| ms > 0)
        .map(|ms| ((ms as f64 * 0.06).floor() as u32).saturating_sub(1))
        .min();
    if let Some(at) = first {
        out.push(Divergence::new(
            at.min(frame),
            "stats.zenith.splits (ms per floor from 2)",
            format!("{theirs:?}"),
            format!("{:?}", z.splits),
        ));
    }
}

/// Game-over reasons that end the game by a top out (the others: winner, clear, forfeit, retry, …).
// src: TETR.IO client LoseStockOrGameOver callers ("topout", "garbagesmash"; "topout_clear" needs topoutisclear,
// which the importer refuses)
fn dies(reason: &str) -> bool {
    matches!(reason, "topout" | "garbagesmash")
}

/// Replays recorded before this date (the file's `ts`) come from a client whose FightLines makes no messiness draw
/// when a cancel empties a segment (`GarbageRules::cancel_reroll` false). Observed: a Tetra League replay of
/// 2025-02-26 reproduces only without the draw, replays of 2026-05 and 2026-10 only with it. The date is the release
/// of BETA 1.7.0, the first release after the former, which reworked garbage cancelling (Quick Play "Cancelling
/// Sickness"); replays recorded from then until 2026-05 do not pin the boundary down (NOTES.md §1
/// "Real-replay verification").
// src: TETR.IO client 2024-04-28 / 2026-12 FightLines (see GarbageRules::cancel_reroll); patch notes BETA 1.6.1
// [2025-02-16] (the release live on 2025-02-26), BETA 1.7.0 [2025-03-21]
const CANCEL_REROLL_SINCE: &str = "2025-03-21";

/// The rules of a replay: its options on the client's defaults, and the client-build differences by date.
fn import_rules(options: &Value, ts: Option<&str>) -> Result<RuleConfig, Vec<String>> {
    let mut rules = RuleConfig::from_tetrio_options(options)?;
    // ISO 8601 timestamps compare as strings
    rules.garbage.cancel_reroll = ts.is_none_or(|ts| ts >= CANCEL_REROLL_SINCE);
    Ok(rules)
}

/// Replays one player stream (`ts`: the file's recording time). Err = skipped (unsupported), with the reason.
fn run_stream(rp: &Value, ts: Option<&str>, frame: &Cell<u32>, trace: bool) -> Result<Run, String> {
    let options = &rp["options"];
    let rules = Arc::new(
        import_rules(options, ts)
            .map_err(|e| format!("options not supported: {}", e.join("; ")))?,
    );
    let handling = realtime::Handling::from_tetrio_options(options)
        .map_err(|e| format!("handling not supported: {}", e.join("; ")))?;
    let seed = int(&options["seed"])
        .and_then(|s| u32::try_from(s).ok())
        .ok_or("options.seed missing or out of range")?;
    let events = rp["events"].as_array().ok_or("no events")?;
    let mut by_frame: BTreeMap<u32, Vec<&Value>> = BTreeMap::new();
    for e in events {
        let f = int(&e["frame"]).ok_or("event without frame")?;
        by_frame.entry(f as u32).or_default().push(e);
    }
    let end = events
        .iter()
        .find(|e| e["type"] == "end")
        .ok_or("no end event")?;
    let end_frame = int(&end["frame"]).ok_or("end event without frame")? as u32;
    let reason = rp["results"]["gameoverreason"]
        .as_str()
        .or(end["data"]["gameoverreason"].as_str())
        .or(end["data"]["reason"].as_str())
        .ok_or("no game over reason")?
        .to_string();
    let expect_death = dies(&reason);

    let gameid = int(&options["gameid"]);
    let mut sim = Sim {
        game: Game::new(Arc::clone(&rules), seed),
        ctl: Controller::new(&rules, handling),
        rules: Arc::clone(&rules),
        gameid,
        targets: Vec::new(),
        enemies: BTreeSet::new(),
        acks: Acks::default(),
        interaction_id: 0,
        segments: BTreeMap::new(),
        stats: Stats::default(),
        sends: Vec::new(),
        locks: 0,
        frame,
        snapshot_hold: None,
        trace: trace.then(String::new),
        end_time: None,
        zenith: (rules.mode == Mode::QuickPlay).then(|| Zenith {
            run: ZenithState::new(&rules),
            senders: BTreeMap::new(),
            seen_segment: 0,
            total_bonus: 0.0,
            // src: TETR.IO client stats init (`zenith: {altitude: 0, rank: 1, peakrank: 1, avgrankpts: 0, …}`)
            peak_rank: 1.0,
            rank_sum: 0.0,
            splits: [0; 9],
        }),
    };
    // The starting lines of The Exile are not received: AddGarbageToQueue leaves the stats alone.
    // src: TETR.IO client AddGarbageToQueue (`impendingdamage.push({…})` only)
    if let Some(z) = sim.zenith.as_mut() {
        z.seen_segment = sim
            .game
            .garbage()
            .segments()
            .iter()
            .map(|s| s.id)
            .max()
            .unwrap_or(0);
    }
    let mut out = Vec::new();

    // The end event's options are the complete effective set: they must import to the same rules. Options the
    // recording client knew and the current one does not (absent from the start object, so at that client's default)
    // are left out: the current client skips unknown options too (ValidateOptions).
    if let Some(full) = end["data"]["options"].as_object() {
        let known = |k: &String| {
            options.get(k).is_some()
                || RuleConfig::from_tetrio_options(&serde_json::json!({ k.as_str(): full[k] }))
                    .err()
                    .is_none_or(|e| !e.iter().any(|m| m.ends_with("unknown option")))
        };
        let full: serde_json::Map<String, Value> = full
            .iter()
            .filter(|(k, _)| known(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        match import_rules(&Value::Object(full), ts) {
            Ok(r) if r == *sim.rules => {}
            Ok(r) => out.push(Divergence::new(
                end_frame,
                "end.options (imported)",
                format!("{r:?}"),
                format!("{:?}", sim.rules),
            )),
            Err(e) => out.push(Divergence::new(
                end_frame,
                "end.options (import)",
                "importable",
                e.join("; "),
            )),
        }
    }

    let mut death: Option<u32> = None;
    let mut cleared: Option<u32> = None;
    for f in 0..=end_frame {
        frame.set(f);
        let mut keys = Vec::new();
        let mut iges = Vec::new();
        for e in by_frame.get(&f).map_or(&[][..], |v| v) {
            let d = &e["data"];
            match e["type"].as_str().unwrap_or("?") {
                "keydown" | "keyup" => keys.push(KeyEvent {
                    key: serde_json::from_value(d["key"].clone())
                        .map_err(|_| format!("frame {f}: key {} not supported", d["key"]))?,
                    down: e["type"] == "keydown",
                    subframe: num(&d["subframe"]).ok_or("key without subframe")?,
                    hoisted: d["hoisted"] == true,
                }),
                "ige" => iges.push((keys.len(), *e)),
                "full" if f == 0 => {
                    // taken before the first piece entered: the bag still holds it
                    let bag: String = d["game"]["bag"]
                        .as_array()
                        .map(|b| b.iter().filter_map(|p| p.as_str()).collect())
                        .unwrap_or_default();
                    let ours: String = sim
                        .game
                        .current()
                        .map(|c| c.piece)
                        .into_iter()
                        .chain(sim.game.queue().iter().copied())
                        .map(letter)
                        .collect();
                    let n = bag.len().min(ours.len());
                    if bag[..n] != ours[..n] {
                        out.push(Divergence::new(0, "full.bag (start)", bag, ours));
                    }
                }
                "full" => compare_game(&sim, f, &d["game"], &mut out),
                "start" | "end" => {}
                t => return Err(format!("frame {f}: event type {t} not supported")),
            }
        }
        // The game ends inside frame `end_frame` only for a top out (its keys are recorded up to the fatal lock) or a
        // cleared objective (checked after the frame's events); otherwise (an opponent's death) it is not played.
        if f == end_frame && !expect_death && reason != "clear" {
            break;
        }
        // The replay stamps what happens while frame f's events are handled with f, a top out in the end-of-frame
        // fall included (the replay's frame counter advances after the frame; observed in the recordings).
        // src: TETR.IO client frame loop (`…, iom.replay.AdvanceFrame()` last)
        let dead = sim
            .frame(f, &keys, &iges)
            .map_err(|e| format!("frame {f}: {e}"))?;
        // the rest of the client's frame runs even when the game ended in it (game frame f + 1, see below)
        sim.zenith_frame(f + 1, reached(&keys));
        if dead || sim.game.is_dead() {
            death = Some(f);
            sim.end_time.get_or_insert(game_time(f + 1, reached(&keys)));
            break;
        }
        // The engine checks the objective in its frame loop (Game::outcome), as the client does once per frame after
        // the frame's events, shift and fall; the controller has run those game events by now. The engine counts the
        // client's game frame (`esm.frame`), which advances right after the frame's events are pulled, so replay
        // frame f is game frame f + 1 there.
        // src: TETR.IO client frame loop (`esm.Pull(), esm.AdvanceFrame(), im.ProcessAllShift(), fm.Fall(), …,
        // rbm.CheckObjectiveCleared(), …`; the replay's own counter advances last)
        if let Some(Outcome::Cleared { frame: c }) = sim.game.outcome() {
            cleared = Some(c - 1);
            sim.end_time = Some(game_time(c, reached(&keys)));
            break;
        }
    }

    match (expect_death, death) {
        (true, Some(d)) if d == end_frame => {}
        (true, Some(d)) => out.push(Divergence::new(
            d.min(end_frame),
            "game over frame",
            end_frame,
            d,
        )),
        (true, None) => out.push(Divergence::new(
            end_frame,
            "game over",
            &reason,
            "still playing",
        )),
        (false, Some(d)) => out.push(Divergence::new(d, "game over", &reason, "topped out")),
        (false, None) => {}
    }
    match (reason == "clear", cleared) {
        (true, Some(c)) if c == end_frame => {}
        (true, Some(c)) => out.push(Divergence::new(c, "objective cleared frame", end_frame, c)),
        (true, None) => {
            if let Objective::Lines(n) = sim.rules.objective {
                out.push(Divergence::new(
                    end_frame,
                    "objective lines",
                    n,
                    sim.game.lines(),
                ));
            }
        }
        (false, Some(c)) => out.push(Divergence::new(c, "game over", &reason, "clear")),
        (false, None) => {}
    }
    if end["data"]["game"].is_object() && death.is_none_or(|d| d == end_frame) {
        compare_game(&sim, end_frame, &end["data"]["game"], &mut out);
    }
    compare_stats(&sim, end_frame, &rp["results"]["stats"], &mut out);
    // the end's game time pins down where in the end frame it happened (a win ends by the opponent's death instead)
    let finaltime = &rp["results"]["stats"]["finaltime"];
    if let (Some(theirs), Some(ours)) = (num(finaltime), sim.end_time) {
        if (expect_death || reason == "clear") && (theirs - ours).abs() > 1e-6 {
            out.push(Divergence::new(
                end_frame,
                "stats.finaltime (ms)",
                theirs,
                ours,
            ));
        }
    }
    if let Some(z) = &sim.zenith {
        compare_zenith(z, end_frame, &rp["results"]["stats"]["zenith"], &mut out);
        compare_splits(z, end_frame, &rp["results"]["stats"]["zenith"], &mut out);
    }
    Ok(Run {
        gameid,
        frames: end_frame,
        locks: sim.locks,
        sends: sim.sends,
        divergences: out,
        trace: sim.trace.unwrap_or_default(),
    })
}

/// A replayed stream: its label, its replay object, and the run (Err = skipped, with the reason).
type Stream<'a> = (String, &'a Value, Result<Run, String>);

/// Cross-check of a round: what each player's engine sent must be what the other streams received (same iid,
/// amount and send frame); sends after the last one a receiver saw may be undelivered (the round ended).
fn cross_check(round: &[Stream]) -> Vec<(usize, Divergence)> {
    let mut out = Vec::new();
    for (a, (_, _, run_a)) in round.iter().enumerate() {
        let Ok(run_a) = run_a else { continue };
        let Some(gid_a) = run_a.gameid else { continue };
        for (b, (_, rp_b, _)) in round.iter().enumerate() {
            let Some(gid_b) = int(&rp_b["options"]["gameid"]).filter(|_| b != a) else {
                continue;
            };
            let received: Vec<(u64, u64, u64)> = rp_b["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| e["type"] == "ige" && e["data"]["type"] == "interaction")
                .map(|e| &e["data"]["data"])
                .filter(|d| d["type"] == "garbage" && int(&d["gameid"]) == Some(gid_a))
                .filter_map(|d| Some((int(&d["iid"])?, int(&d["amt"])?, int(&d["frame"])?)))
                .collect();
            let sent: BTreeMap<u64, Outgoing> = run_a
                .sends
                .iter()
                .filter(|s| s.target == gid_b)
                .map(|s| (s.iid, *s))
                .collect();
            for &(iid, amt, f) in &received {
                let d = match sent.get(&iid) {
                    Some(s) if s.amt as u64 == amt && s.frame as u64 == f => continue,
                    Some(s) => Divergence::new(
                        (f as u32).min(s.frame),
                        &format!("send iid {iid} (amount@frame)"),
                        format!("{amt}@{f}"),
                        format!("{}@{}", s.amt, s.frame),
                    ),
                    None => Divergence::new(
                        f as u32,
                        &format!("send iid {iid}"),
                        format!("{amt}@{f}"),
                        "not sent",
                    ),
                };
                out.push((a, d));
            }
            let last_seen = received.iter().map(|r| r.0).max().unwrap_or(0);
            if let Some(s) = sent
                .values()
                .find(|s| s.iid < last_seen && !received.iter().any(|r| r.0 == s.iid))
            {
                out.push((
                    a,
                    Divergence::new(
                        s.frame,
                        &format!("send iid {}", s.iid),
                        "not received",
                        format!("{}@{}", s.amt, s.frame),
                    ),
                ));
            }
        }
    }
    out
}

/// Player streams of a replay file, labelled "round r player p", or why the file is skipped.
fn streams(d: &Value) -> Result<Vec<Vec<(String, &Value)>>, String> {
    let r = &d["replay"];
    // Pre-version-1 files are converted and re-simulated by the client itself, except multiplayer ones, which it
    // refuses.
    // src: TETR.IO client ReplayFile.Update (`case 0: … if ("league" === e.gamemode) throw new Error("Updating
    // multiplayer files is currently not supported!")`, `gamemode = e.ismulti ? "league" : …`; single-player files
    // with options version < 19 are replayed headless by the current engine and re-exported)
    if d["data"].is_array() {
        return Err(if d["ismulti"] == true {
            "legacy multiplayer replay (pre-version-1 file): the client refuses these too"
        } else {
            "legacy single-player replay (pre-version-1 file): the client's conversion is not replicated"
        }
        .into());
    }
    if let Some(rounds) = r["rounds"].as_array() {
        return Ok(rounds
            .iter()
            .enumerate()
            .map(|(ri, round)| {
                round
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(pi, p)| (format!("round {ri} player {pi}"), &p["replay"]))
                    .collect()
            })
            .collect());
    }
    // single-player files, Quick Play included
    if r["events"].is_array() {
        return Ok(vec![vec![("solo".to_string(), r)]]);
    }
    Err("unrecognised replay layout".into())
}

/// A file's label for the log: position, mode, recording month and size (never its name, see the module doc).
fn describe(index: usize, d: &Value) -> String {
    let r = &d["replay"];
    let month = d["ts"]
        .as_str()
        .and_then(|t| t.get(..7))
        .unwrap_or("undated");
    let (mode, size) = if let Some(rounds) = r["rounds"].as_array() {
        (
            d["gamemode"].as_str().unwrap_or("multiplayer"),
            format!("{} rounds", rounds.len()),
        )
    } else if r["events"].is_array() {
        (
            d["gamemode"].as_str().unwrap_or("single player"),
            format!("{} frames", r["frames"]),
        )
    } else {
        ("legacy", "pre-version-1".to_string())
    };
    format!("file {index} ({mode}, {month}, {size})")
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            collect(&p, out);
        } else if matches!(p.extension().and_then(|e| e.to_str()), Some("ttr" | "ttrm")) {
            out.push(p);
        }
    }
}

fn panic_message(e: &(dyn std::any::Any + Send)) -> String {
    e.downcast_ref::<String>()
        .cloned()
        .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_else(|| "panic".to_string())
}

#[test]
fn real_replays() {
    let Ok(dirs) = std::env::var("TETRIO_REPLAY_DIR") else {
        println!("replay test skipped: TETRIO_REPLAY_DIR is not set");
        return;
    };
    // TETRIO_REPLAY_TRACE: a substring of a verdict line's head ("file i (…) round r player p"): that stream's locks
    // and IGEs and all its divergences go to the log
    let trace = std::env::var("TETRIO_REPLAY_TRACE").ok();
    let mut files = Vec::new();
    for d in dirs.split(':').filter(|d| !d.is_empty()) {
        collect(Path::new(d), &mut files);
    }
    let mut log = String::new();
    let (mut exact, mut diverged, mut skipped) = (0, 0, 0);
    for (index, path) in files.iter().enumerate() {
        let parsed = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()));
        let d = match parsed {
            Ok(d) => d,
            Err(e) => {
                skipped += 1;
                writeln!(log, "file {index}: skipped: unreadable ({e})").unwrap();
                continue;
            }
        };
        let name = describe(index, &d);
        let rounds = match streams(&d) {
            Ok(r) => r,
            Err(e) => {
                skipped += 1;
                writeln!(log, "{name}: skipped: {e}").unwrap();
                continue;
            }
        };
        for round in rounds {
            let mut results: Vec<Stream> = Vec::new();
            for (label, rp) in round {
                let head = format!(
                    "{name} {label} (options v{}, {} frames)",
                    rp["options"]["version"], rp["frames"]
                );
                let traced = trace.as_ref().is_some_and(|t| head.contains(t.as_str()));
                let frame = Cell::new(0);
                let run = panic::catch_unwind(AssertUnwindSafe(|| {
                    run_stream(rp, d["ts"].as_str(), &frame, traced)
                }))
                .unwrap_or_else(|p| {
                    Ok(Run {
                        gameid: None,
                        frames: frame.get(),
                        locks: 0,
                        sends: Vec::new(),
                        divergences: vec![Divergence::new(
                            frame.get(),
                            "engine panic",
                            "no panic",
                            panic_message(p.as_ref()),
                        )],
                        trace: String::new(),
                    })
                });
                results.push((head, rp, run));
            }
            for (i, d) in cross_check(&results) {
                if let Ok(run) = results[i].2.as_mut() {
                    run.divergences.push(d);
                }
            }
            for (head, _, run) in &results {
                let run = match run {
                    Err(e) => {
                        skipped += 1;
                        writeln!(log, "{head}: skipped: {e}").unwrap();
                        continue;
                    }
                    Ok(run) => run,
                };
                match run.divergences.iter().min_by_key(|d| d.frame) {
                    None => {
                        exact += 1;
                        writeln!(
                            log,
                            "{head}: exact ({} frames, {} locks, {} sends)",
                            run.frames,
                            run.locks,
                            run.sends.len()
                        )
                        .unwrap();
                    }
                    Some(d) => {
                        diverged += 1;
                        writeln!(
                            log,
                            "{head}: first divergence at frame {}: {}: expected {}, got {} ({} divergences, {} locks)",
                            d.frame,
                            d.field,
                            d.expected,
                            d.got,
                            run.divergences.len(),
                            run.locks
                        )
                        .unwrap();
                    }
                }
                if !run.trace.is_empty() {
                    let mut all: Vec<&Divergence> = run.divergences.iter().collect();
                    all.sort_by_key(|d| d.frame);
                    for d in all {
                        writeln!(
                            log,
                            "  divergence at frame {}: {}: expected {}, got {}",
                            d.frame, d.field, d.expected, d.got
                        )
                        .unwrap();
                    }
                    log.push_str(&run.trace);
                }
            }
        }
    }
    writeln!(
        log,
        "summary: {exact} exact, {diverged} diverged, {skipped} skipped ({} files)",
        files.len()
    )
    .unwrap();
    let path = std::env::var("TETRIO_REPLAY_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("tb-engine-replay.log"));
    std::fs::write(&path, &log).expect("write the replay log");
    println!("{log}replay log: {}", path.display());
    assert_eq!(diverged, 0, "replays diverged; see {}", path.display());
}
