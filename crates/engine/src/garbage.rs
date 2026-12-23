//! Incoming garbage: pending segments (travel, phases, queue mode, absolute-cap shield), cancelling (FightLines),
//! sending (Offence), tanking (TakeAllDamage) with messiness, continuous / delayed entry and AutoRound.
// src: TETR.IO client (tetrio.js 2026-12) attack manager (AddPendingGarbage, IncomingAttack, IncomingAttackHit,
// ProcessGarbageStatus, FightLines, Offence, TakeAllDamage, column reroll `a()`, AutoRound), board manager
// ProcessGarbageARE; NOTES.md §2.4

use crate::attack::MAX_EVENTS;
use crate::board::Board;
use crate::config::{GarbageEntry, Rounding, RuleConfig, TargetBonus, ZenithMod};
use crate::rng::TetrioRng;

/// Phase of a pending segment. Only `Spawn` segments whose travel has ended can enter.
// src: TETR.IO client AddPendingGarbage / ProcessGarbageStatus (status "sleeping" | "caution" | "danger" | "spawn")
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SegmentStatus {
    /// Queue mode: waiting to become the head of the queue.
    Sleeping,
    Caution,
    Danger,
    Spawn,
}

/// One pending attack (TETR.IO `impendingdamage` entry). Read-only view for the UI and the bot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GarbageSegment {
    pub id: u32,
    pub sender: u8,
    pub amount: u16,
    pub hole_size: u8,
    /// Frame its travel ends (confirm frame + `garbage.speed`); None while the attack is unconfirmed (in flight).
    pub hit_frame: Option<u32>,
    /// Visible to tanking: its travel has ended, or it arrived without a confirmation (Quick Play: active while it
    /// still travels; src: TETR.IO client AddPendingGarbage `active = n.active ?? (cid == null)`).
    pub active: bool,
    pub status: SegmentStatus,
    /// Received at or beyond the absolute cap: absorbs cancels like any segment, is not counted by `pending()`,
    /// never enters, and is dropped when its travel ends.
    pub shielded: bool,
    /// `garbagequeue` at receipt: only the head of the queue progresses through its phases.
    pub queued: bool,
    /// `garbagephase` at receipt: frames per caution / danger phase.
    pub delay: u16,
    /// Hole column of its own (TETR.IO `column`, given by AddGarbageToQueue): its lines use it instead of the
    /// queue's current column. None: the current column.
    pub column: Option<u8>,
    first_cycle: bool,
}

impl GarbageSegment {
    /// Can enter the board now.
    // src: TETR.IO client TakeAllDamage (`active && status === "spawn"`)
    pub fn is_ready(&self) -> bool {
        self.active && self.status == SegmentStatus::Spawn
    }
}

/// One garbage line taken from the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TankedLine {
    pub column: u8,
    pub hole_size: u8,
    /// Id of the segment the line came from.
    pub id: u32,
    /// The hole cells (bit x = column x), decided when the line is pushed into the board (0 until then): `hole_size`
    /// columns from `column`, reshaped by Double Hole, No Hold reversed and Double Hole reversed.
    pub holes: u32,
}

/// Garbage options a mode may change while the game runs (Quick Play recomputes them every frame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GarbageParams {
    /// Reroll chance when a segment is used up by a cancel (FightLines).
    pub messiness_change: f64,
    /// TakeAllDamage's reroll chances (per line, per used-up segment); Quick Play lowers them by the targeting grace.
    pub tank_messiness_change: f64,
    pub tank_messiness_inner: f64,
    pub messiness_center: bool,
    pub favor: f64,
    /// Frames per caution / danger phase of segments received from now on.
    pub phase: u16,
    /// No Hold reversed: chance that a pushed line's second hole changes side (0 without the mod).
    pub hole_side_change: f64,
}

/// How a pushed line's holes are shaped beyond its `hole_size` columns (Quick Play mods).
#[derive(Clone, Copy, Debug, PartialEq)]
enum HoleRule {
    Plain,
    /// Double Hole: with chance ½ a second one-cell hole in another column.
    DoubleHole,
    /// No Hold reversed: a second hole next to the first, right of it on side 1, left on side 0.
    Asceticism {
        side: u8,
    },
    /// Double Hole reversed: 6 or 7 random one-cell holes instead of the column's.
    Damnation,
}

/// Where instant garbage enters: the board (for the `garbagefavor` column weights) and the line push.
pub trait GarbageField {
    fn board(&self) -> &Board;
    /// One instant-entry line (TETR.IO `AreWeToppedYet` + `PushLine`).
    fn push_line(&mut self, line: TankedLine);
}

/// Scheduled events (TETR.IO `WaitFrames`), fired by `Game::advance_to` newest-first within a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Timer {
    /// `incoming-attack-hit`: the segment's travel ends.
    Hit(u32),
    /// `process-garbage-status`.
    Status(u32),
    /// `push-garbage-line` (delayed entry).
    PushLine(TankedLine),
    /// `are`: deferred tank (if any) and the next piece.
    Spawn,
    /// `revive-from-stock-loss`.
    Revive,
}

/// Cancelling result of one `fight`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fight {
    /// Lines sent after cancelling (0 if everything was cancelled).
    pub sent: u16,
    /// Pending lines (queue and continuous-entry lines) removed.
    pub cancelled: u16,
}

/// Fixed-capacity list of the fights of one lock, in dispatch order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FightList {
    buf: [Fight; MAX_EVENTS],
    len: u8,
}

impl FightList {
    pub fn push(&mut self, f: Fight) {
        self.buf[self.len as usize] = f;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[Fight] {
        &self.buf[..self.len as usize]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GarbageQueue {
    segments: Vec<GarbageSegment>,
    /// Continuous entry: tanked lines still rolling in (TETR.IO `garbageareentries`).
    entering: Vec<TankedLine>,
    /// Continuous entry: no line enters before this frame (TETR.IO `garbagearelockeduntil`).
    locked_until: u32,
    timers: Vec<(u32, Timer)>,
    next_id: u32,
    rng: TetrioRng,
    last_column: Option<u8>,
    /// Last Stand (Volatile reversed): the column the next reroll gives (TETR.IO `garbageahead[1]`; `garbageahead[0]`
    /// is `last_column`). None without the mod.
    next_column: Option<u8>,
    has_changed_column: bool,
    last_tank_time: u32,
    /// Lines sent so far (TETR.IO `stats.garbage.sent`; opener-phase rule).
    sent: u32,
    /// Sender of the last attack that arrived (KO credit, TETR.IO `killer.gameid`).
    last_attacker: Option<u8>,
    width: u8,
    hole_size: u8,
    absolute_cap: u32,
    speed: u32,
    phase: u16,
    queue_mode: bool,
    entry: GarbageEntry,
    entry_are: u32,
    are_bump: u32,
    change: f64,
    tank_change: f64,
    cancel_reroll: bool,
    inner: f64,
    nosame: bool,
    timeout: u32,
    center: bool,
    favor: f64,
    rounding: Rounding,
    opener_phase: u32,
    defensive: bool,
    receive_multiplier: f64,
    cancel_multiplier: f64,
    holes: HoleRule,
    hole_side_change: f64,
}

impl GarbageQueue {
    pub fn new(rules: &RuleConfig, seed: u32) -> Self {
        let g = &rules.garbage;
        GarbageQueue {
            segments: Vec::new(),
            entering: Vec::new(),
            locked_until: 0,
            timers: Vec::new(),
            next_id: 0,
            rng: TetrioRng::new(seed),
            last_column: None,
            next_column: None,
            has_changed_column: false,
            last_tank_time: 0,
            sent: 0,
            last_attacker: None,
            width: rules.board_width,
            hole_size: g.hole_size,
            absolute_cap: g.absolute_cap as u32,
            speed: g.speed as u32,
            phase: g.phase,
            queue_mode: g.queue,
            entry: g.entry,
            entry_are: g.entry_are as u32,
            are_bump: g.are_bump as u32,
            change: g.messiness_change,
            tank_change: g.messiness_change,
            cancel_reroll: g.cancel_reroll,
            inner: g.messiness_inner,
            nosame: g.messiness_nosame,
            timeout: g.messiness_timeout,
            center: g.messiness_center,
            favor: g.favor,
            rounding: g.rounding,
            opener_phase: g.opener_phase as u32,
            defensive: g.target_bonus == TargetBonus::Defensive,
            receive_multiplier: g.receive_multiplier,
            cancel_multiplier: g.cancel_multiplier,
            holes: if rules.has_mod(ZenithMod::DoubleHole) {
                HoleRule::DoubleHole
            } else if rules.has_mod(ZenithMod::NoHoldReversed) {
                HoleRule::Asceticism { side: 0 }
            } else if rules.has_mod(ZenithMod::DoubleHoleReversed) {
                HoleRule::Damnation
            } else {
                HoleRule::Plain
            },
            hole_side_change: 0.0,
        }
    }

    /// Replaces the options a mode changes while the game runs.
    // src: TETR.IO client ZenithManager.Update (messiness, center, favor, phase every frame), TakeAllDamage (grace-
    // lowered messiness; NOTES.md §2.9)
    pub fn set_params(&mut self, p: &GarbageParams) {
        self.change = p.messiness_change;
        self.tank_change = p.tank_messiness_change;
        self.inner = p.tank_messiness_inner;
        self.center = p.messiness_center;
        self.favor = p.favor;
        self.phase = p.phase;
        self.hole_side_change = p.hole_side_change;
    }

    /// The options a mode changes while the game runs, as they are now.
    pub fn params(&self) -> GarbageParams {
        GarbageParams {
            messiness_change: self.change,
            tank_messiness_change: self.tank_change,
            tank_messiness_inner: self.inner,
            messiness_center: self.center,
            favor: self.favor,
            phase: self.phase,
            hole_side_change: self.hole_side_change,
        }
    }

    /// Pending segments, head first.
    pub fn segments(&self) -> &[GarbageSegment] {
        &self.segments
    }

    /// Pending lines, shielded segments excluded (in-flight and not-yet-ready ones included).
    // src: TETR.IO client GetPendingGarbageCount
    pub fn pending(&self) -> u32 {
        self.segments
            .iter()
            .filter(|s| !s.shielded)
            .map(|s| s.amount as u32)
            .sum()
    }

    /// Continuous entry: tanked lines that have not entered the board yet, next first.
    pub fn entering(&self) -> &[TankedLine] {
        &self.entering
    }

    /// Delayed entry: tanked lines waiting for their frame, as `(frame, line)`.
    pub fn delayed(&self) -> impl Iterator<Item = (u32, TankedLine)> + '_ {
        self.timers.iter().filter_map(|&(at, t)| match t {
            Timer::PushLine(l) => Some((at, l)),
            _ => None,
        })
    }

    /// Continuous entry: no line enters before this frame.
    pub fn entry_locked_until(&self) -> u32 {
        self.locked_until
    }

    /// Lines sent so far.
    pub fn sent(&self) -> u32 {
        self.sent
    }

    /// Sender of the most recent attack that arrived (confirmed, or delivered already arrived), cancelled or not;
    /// None before the first one. A revive keeps it.
    // src: TETR.IO client IncomingAttack (`killer.gameid = gameid` on every attack whose entry is still pending;
    // ReviveFromStockLoss never resets it)
    pub fn last_attacker(&self) -> Option<u8> {
        self.last_attacker
    }

    /// The queue's RNG (column rerolls, messiness draws, "rng" rounding).
    pub fn rng(&self) -> TetrioRng {
        self.rng
    }

    /// Hole column of the most recent garbage line (or reroll); None before the first one.
    pub fn last_column(&self) -> Option<u8> {
        self.last_column
    }

    /// The column was rerolled since the last tanked line (the next line keeps it without a messiness draw).
    pub fn has_changed_column(&self) -> bool {
        self.has_changed_column
    }

    /// Frame of the last tank or garbage clear (messiness timeout).
    pub fn last_tank_time(&self) -> u32 {
        self.last_tank_time
    }

    /// TETR.IO `AutoRound`: "down" ⇒ floor; "rng" ⇒ floor + (rng < fraction), drawing only when there is a fraction.
    // src: TETR.IO client attack manager c() (AutoRound)
    pub fn round(&mut self, x: f64) -> i32 {
        let f = x.floor();
        match self.rounding {
            Rounding::Down => f as i32,
            Rounding::Rng if f == x => f as i32,
            // (`as` saturates a huge multiplied attack at i32::MAX; the +1 must not overflow it)
            Rounding::Rng => (f as i32).saturating_add((self.rng.next_float() < x - f) as i32),
        }
    }

    /// Adds an attack of `amount` lines from `sender`. `confirm`: the frame the attack is confirmed (its travel of
    /// `speed` frames starts then), or None while it is in flight (`confirm` later). Returns the segment id, None
    /// if nothing was added (amount rounded to 0, or clamped away by the absolute cap).
    // src: TETR.IO client AddPendingGarbage (receivemultiplier, shielded absolute cap, phase / queue status) and
    // IncomingAttack (NOTES.md §2.4)
    pub fn receive(&mut self, amount: u16, sender: u8, confirm: Option<u32>) -> Option<u32> {
        let amt = self.round(amount as f64 * self.receive_multiplier);
        let id = self.push_segment(amt, sender, self.phase)?;
        if let Some(frame) = confirm {
            self.confirm(id, frame);
        }
        Some(id)
    }

    /// Adds an attack that arrives at `frame` without a confirmation (multipliers applied by the caller): it joins the
    /// queue active (cancellable) in its first phase (caution with `delay >= 1`, else spawn), and only then travels
    /// `speed` frames; the travel's end advances its phases of `delay` frames (`hit`). Returns the segment id (None
    /// as for `receive`).
    // src: TETR.IO client AddPendingGarbage (`g = n.active ?? null == r` with no cid; `(x || y >= 1) && (T = y >= 1 ?
    // "caution" : "spawn")`), then u() / ProcessExplodedAttack → IncomingAttack p(): `t.killer.gameid = s ?? 0, …,
    // e.wfm.WaitFrames(t.setoptions.garbagespeed, "incoming-attack-hit", {gid: n.id})`; Quick Play delivery, see
    // `versus::Match`
    pub fn receive_active(
        &mut self,
        amount: u16,
        sender: u8,
        frame: u32,
        delay: u16,
    ) -> Option<u32> {
        let id = self.push_segment(amount as i32, sender, delay)?;
        if let Some(s) = self.segments.last_mut() {
            s.active = true;
        }
        self.confirm(id, frame);
        Some(id)
    }

    /// Absolute cap (shielded at or beyond it, clamped below it), then the segment joins the queue: sleeping in queue
    /// mode behind another segment, else caution (`delay >= 1`) or spawn.
    // src: TETR.IO client AddPendingGarbage (NOTES.md §2.4)
    fn push_segment(&mut self, mut amt: i32, sender: u8, delay: u16) -> Option<u32> {
        let mut shielded = false;
        if self.absolute_cap > 0 {
            let total: u32 = self.segments.iter().map(|s| s.amount as u32).sum();
            if self.absolute_cap <= total {
                shielded = true;
            } else if amt as i64 + total as i64 > self.absolute_cap as i64 {
                amt = (self.absolute_cap - total) as i32;
            }
        }
        if amt <= 0 {
            return None;
        }
        self.next_id += 1;
        let id = self.next_id;
        let status = if self.queue_mode && !self.segments.is_empty() {
            SegmentStatus::Sleeping
        } else if delay >= 1 {
            SegmentStatus::Caution
        } else {
            SegmentStatus::Spawn
        };
        self.segments.push(GarbageSegment {
            id,
            sender,
            amount: amt.min(u16::MAX as i32) as u16,
            hole_size: self.hole_size,
            hit_frame: None,
            active: false,
            status,
            shielded,
            queued: self.queue_mode,
            delay,
            column: None,
            first_cycle: false,
        });
        Some(id)
    }

    /// Quick Play's starting garbage: `lines` one-line segments, active and ready (no cap, no phases, outside the
    /// queue mode), whose hole columns are the last `lines` entries of a shuffled column list, taken from the end.
    // src: TETR.IO client game init (`e = rngex.shuffleArray(Array.from({length: W}, (e, t) => t)); for (t = 0; t <
    // n; t++) atm.AddGarbageToQueue(1, "spawn", e.pop(), false, 0)`), AddGarbageToQueue (`impendingdamage.push({id:
    // ++garbageid, type: "garbage", amt, status, active: true, column, delay, queued})`; no `size`: PushLine's
    // single-cell hole, Quick Play's hole size)
    pub fn add_spawn_lines(&mut self, lines: usize) {
        let mut columns: Vec<u8> = (0..self.width).collect();
        self.rng.shuffle(&mut columns);
        for column in columns.into_iter().rev().take(lines) {
            self.next_id += 1;
            self.segments.push(GarbageSegment {
                id: self.next_id,
                // (never confirmed: it names no attacker)
                sender: 0,
                amount: 1,
                hole_size: 1,
                hit_frame: None,
                active: true,
                status: SegmentStatus::Spawn,
                shielded: false,
                queued: false,
                delay: 0,
                column: Some(column),
                first_cycle: false,
            });
        }
    }

    /// Last Stand (Volatile reversed): the current column and the next one, two different columns at least two from
    /// either wall.
    // src: TETR.IO client game init (`"volatile_reversed" === zenith_mods[0]` ⇒ `garbageahead.push(2 + floor(rngex ×
    // (ColumnWidth − 4)))`; `t = 2 + floor(rngex × (ColumnWidth − 5)); t >= garbageahead[0] && t++;
    // garbageahead.push(t)`; `lastcolumn = garbageahead[0]`)
    pub(crate) fn draw_columns_ahead(&mut self) {
        let w = self.width as i32 - (self.hole_size as i32 - 1);
        let first = 2 + (self.rng.next_float() * (w - 4) as f64).floor() as u8;
        let mut next = 2 + (self.rng.next_float() * (w - 5) as f64).floor() as u8;
        if next >= first {
            next += 1;
        }
        self.last_column = Some(first);
        self.next_column = Some(next);
    }

    /// No Hold reversed: the side of the first second hole, drawn at the start.
    // src: TETR.IO client game init (`"nohold_reversed" === zenith_mods[0] && (garbageside = floor(2 × rngex))`)
    pub(crate) fn draw_hole_side(&mut self) {
        if let HoleRule::Asceticism { side } = &mut self.holes {
            *side = (2.0 * self.rng.next_float()).floor() as u8;
        }
    }

    /// Confirms an in-flight segment at `frame`: its travel ends `speed` frames later. False if `id` is not queued.
    // src: TETR.IO client IncomingAttack (`WaitFrames(garbagespeed, "incoming-attack-hit")`)
    pub fn confirm(&mut self, id: u32, frame: u32) -> bool {
        let at = frame + self.speed;
        match self.segments.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                // src: TETR.IO client IncomingAttack (`killer.gameid`; skipped for an entry cancelled away)
                self.last_attacker = Some(s.sender);
                s.hit_frame = Some(at);
                self.timers.push((at, Timer::Hit(id)));
                true
            }
            None => false,
        }
    }

    /// Travel end: a shielded segment disappears, any other becomes active and advances its phase.
    // src: TETR.IO client IncomingAttackHit
    pub(crate) fn hit(&mut self, id: u32, frame: u32) {
        let Some(i) = self.segments.iter().position(|s| s.id == id) else {
            return;
        };
        if self.segments[i].shielded {
            self.segments.remove(i);
            return;
        }
        self.segments[i].active = true;
        self.process_status(Some(id), frame);
    }

    /// TETR.IO `ProcessGarbageStatus` (default: the head segment): sleeping → (queued: only as the head) caution, or
    /// spawn when `delay` is 0; caution → danger once its first cycle is over; danger → spawn. A caution step waits
    /// `delay` frames and runs again.
    // src: TETR.IO client ProcessGarbageStatus (NOTES.md §2.4)
    pub(crate) fn process_status(&mut self, id: Option<u32>, frame: u32) {
        let head = self.segments.first().map(|s| s.id);
        let Some(id) = id.or(head) else {
            return;
        };
        let Some(s) = self.segments.iter_mut().find(|s| s.id == id) else {
            return;
        };
        let mut wait = false;
        match s.status {
            SegmentStatus::Sleeping if s.queued => {
                if head == Some(id) {
                    if s.delay >= 1 {
                        s.status = SegmentStatus::Caution;
                        wait = true;
                    } else {
                        s.status = SegmentStatus::Spawn;
                    }
                }
            }
            SegmentStatus::Sleeping => {
                s.status = SegmentStatus::Caution;
                wait = true;
            }
            SegmentStatus::Caution => {
                if s.first_cycle {
                    s.status = SegmentStatus::Danger;
                }
                wait = true;
            }
            SegmentStatus::Danger => s.status = SegmentStatus::Spawn,
            SegmentStatus::Spawn => {}
        }
        s.first_cycle = true;
        if wait {
            let at = frame + s.delay as u32;
            self.timers.push((at, Timer::Status(id)));
        }
    }

    /// TETR.IO `FightLines(n)`: cancel pending garbage with an outgoing chunk of `n` lines, then send the rest.
    /// Besides `n` a cancel-only budget is granted: the stored defensive target bonus (`garbage_bonus`, already
    /// multiplied once, rounded after a second multiplication), `round(cancel_multiplier·n − n)`, and during the
    /// opener phase (`pieces_placed` counts this piece) while pending >= sent, `n` again. Continuous-entry lines go
    /// first, then segments front to back (in-flight and shielded ones included), `n` before the budget; an emptied
    /// segment is removed (queue mode: the new head advances) and, with `cancel_reroll`, the column is rerolled
    /// with probability `messiness_change`.
    // src: TETR.IO client FightLines (NOTES.md §2.3)
    pub fn fight(
        &mut self,
        n: u16,
        pieces_placed: u32,
        garbage_bonus: f64,
        multiplier: f64,
        frame: u32,
        board: &Board,
    ) -> Fight {
        let mut n = n as i32;
        // (saturating: an unbounded cancel multiplier or bonus rounds to i32::MAX)
        let mut budget: i32 = 0;
        if self.defensive {
            budget = budget.saturating_add(self.round(garbage_bonus * multiplier));
        }
        budget = budget.saturating_add(self.round(self.cancel_multiplier * n as f64 - n as f64));
        if pieces_placed <= self.opener_phase && self.pending() >= self.sent {
            budget = budget.saturating_add(n);
        }
        let mut cancelled = 0u16;
        while (n > 0 || budget > 0) && !self.entering.is_empty() {
            self.entering.remove(0);
            if n > 0 {
                n -= 1;
            } else {
                budget -= 1;
            }
            cancelled += 1;
        }
        while (n > 0 || budget > 0) && !self.segments.is_empty() {
            self.segments[0].amount -= 1;
            if self.segments[0].amount == 0 {
                let gone = self.segments.remove(0);
                if gone.queued {
                    self.process_status(None, frame);
                }
                // GarbageRules::cancel_reroll: older client builds make no draw here
                if self.cancel_reroll && self.rng.next_float() < self.change {
                    self.reroll(board);
                    self.has_changed_column = true;
                }
            }
            if n > 0 {
                n -= 1;
            } else {
                budget -= 1;
            }
            cancelled += 1;
        }
        Fight {
            sent: self.offence(n.max(0) as u16),
            cancelled,
        }
    }

    /// TETR.IO `Offence(n)`: sends `n` lines (nothing below 1); returns what was sent.
    // src: TETR.IO client Offence (NOTES.md §2.4)
    pub fn offence(&mut self, n: u16) -> u16 {
        if n < 1 {
            return 0;
        }
        self.sent += n as u32;
        n
    }

    /// TETR.IO `TakeAllDamage`: takes up to `max_lines` lines from the ready segments (in queue order; segments
    /// that are not ready keep their order behind them) and appends them to `out`. Instant entry pushes each line
    /// into `field` at once, continuous entry queues it (`entering()`, first line `entry_are` frames from now),
    /// delayed entry schedules line k at `frame + entry_are·(k+1)`. Column per line: the current one, rerolled
    /// when there is none or with probability `messiness_inner`, unless it was just rerolled; an emptied segment
    /// rerolls with probability `messiness_change`. A `messiness_timeout` since the last tank rerolls first.
    // src: TETR.IO client TakeAllDamage (NOTES.md §2.4)
    pub fn tank(
        &mut self,
        frame: u32,
        max_lines: u32,
        field: &mut dyn GarbageField,
        out: &mut Vec<TankedLine>,
    ) {
        if !self.has_changed_column
            && self.timeout > 0
            && frame.saturating_sub(self.last_tank_time) >= self.timeout
        {
            self.reroll(field.board());
            self.has_changed_column = true;
        }
        // Segments that are not ready wait behind the ready ones, in their order.
        let mut ready = 0;
        for k in 0..self.segments.len() {
            if self.segments[k].is_ready() {
                self.segments[ready..=k].rotate_right(1);
                ready += 1;
            }
        }
        let (mut tanked, mut emptied) = (0u32, false);
        while tanked < max_lines && ready > 0 {
            self.segments[0].amount -= 1;
            let seg = self.segments[0];
            let mut col = self.last_column;
            // `if (null != s.column) r = s.column; else if (null === r || rng < inner)`: a segment's own column
            // draws nothing; no draw while there is no column yet. Last Stand (`next_column` set): the first line
            // of a tank keeps the column (`("volatile_reversed" !== zenith_mods[0] || 0 !== n)`).
            if seg.column.is_some() {
                col = seg.column;
            } else if (col.is_none() || self.rng.next_float() < self.inner)
                && !self.has_changed_column
                && !(self.next_column.is_some() && tanked == 0)
            {
                col = Some(self.reroll(field.board()));
                self.has_changed_column = true;
            }
            let mut line = TankedLine {
                // (a column always exists here: `has_changed_column` implies a reroll)
                column: col.unwrap_or(0),
                hole_size: seg.hole_size,
                id: seg.id,
                holes: 0,
            };
            match self.entry {
                GarbageEntry::Instant => {
                    line = self.shape_holes(line, field.board());
                    field.push_line(line);
                }
                GarbageEntry::Continuous => {
                    self.entering.push(line);
                    self.locked_until = self.locked_until.max(frame + self.entry_are);
                }
                GarbageEntry::Delayed => self
                    .timers
                    .push((frame + self.entry_are * (tanked + 1), Timer::PushLine(line))),
            }
            out.push(line);
            tanked += 1;
            self.has_changed_column = false;
            if seg.amount == 0 {
                self.segments.remove(0);
                ready -= 1;
                emptied = true;
                if self.rng.next_float() < self.tank_change {
                    self.reroll(field.board());
                    self.has_changed_column = true;
                }
            }
        }
        if emptied && self.segments.first().is_some_and(|s| s.queued) {
            self.process_status(None, frame);
        }
        // NOTES.md §2.4: the client updates lasttanktime (triangle's GarbageQueue never does).
        if tanked > 0 {
            self.last_tank_time = frame;
        }
    }

    /// A line's holes as it is pushed (`TankedLine::holes`): `hole_size` columns from its column; Double Hole adds,
    /// with chance ½, a hole in a uniformly random other column; Double Hole reversed replaces them with 7 (chance ½)
    /// or 6 columns taken from the end of a shuffled column list; No Hold reversed first changes the side with chance
    /// `hole_side_change`, then adds the column's neighbour on that side (inward at a wall). Nothing is drawn (and
    /// `holes` stays 0) when the push will fail (top row of the matrix filled).
    // src: TETR.IO client PushLine (`if (IsFull()) return false`; hole set `C` from the column and size, then
    // `zenith_doublehole && rngex < .5 ⇒ n = floor(rngex × (ColumnWidth − 1)), n >= column && n++, C.add(n)`, else
    // `"doublehole_reversed"` ⇒ `n = rngex < .5 ? 7 : 6, s = rngex.shuffleArray([0 … W − 1]); C.clear(); n times
    // C.add(s.pop())`, else
    // `"nohold_reversed"` ⇒ `rngex < RevNoHoldHoleSideChangeChance[floor] && (garbageside = (garbageside + 1) % 2)`,
    // `n = [...C][0]; s = 0 === n ? 1 : n === ColumnWidth − 1 ? n − 1 : 1 === garbageside ? n + 1 : n − 1; C.add(s)`;
    // NOTES.md §2.9)
    pub(crate) fn shape_holes(&mut self, mut line: TankedLine, board: &Board) -> TankedLine {
        if board.row(board.total_rows() - 1) == board.full_row() {
            return line;
        }
        let column_width = self.width - (self.hole_size - 1);
        let mut holes = board.hole_mask(line.column, line.hole_size);
        match &mut self.holes {
            HoleRule::Plain => {}
            HoleRule::DoubleHole => {
                if self.rng.next_float() < 0.5 {
                    let n = (self.rng.next_float() * (column_width - 1) as f64).floor() as u8;
                    holes |= 1 << if n >= line.column { n + 1 } else { n };
                }
            }
            HoleRule::Damnation => {
                let n = if self.rng.next_float() < 0.5 { 7 } else { 6 };
                let mut columns: Vec<u8> = (0..self.width).collect();
                self.rng.shuffle(&mut columns);
                holes = columns.iter().rev().take(n).fold(0, |m, &c| m | 1 << c);
            }
            HoleRule::Asceticism { side } => {
                if self.rng.next_float() < self.hole_side_change {
                    *side ^= 1;
                }
                let n = line.column;
                let second = if n == 0 {
                    1
                } else if n == column_width - 1 {
                    n - 1
                } else if *side == 1 {
                    n + 1
                } else {
                    n - 1
                };
                holes |= 1 << second;
            }
        }
        line.holes = holes;
        line
    }

    /// The line-clear animation of `cells` cleared cells (with a line-clear ARE): one float each.
    // src: TETR.IO client RemoveLinesFromStack (`i` = `lineclear_are > 0`: per cleared line, per column, `(.8 + .4 ·
    // rngex.nextFloat())` for a "clearanim" timer that only draws)
    pub(crate) fn clear_animation(&mut self, cells: u32) {
        for _ in 0..cells {
            self.rng.next_float();
        }
    }

    /// A uniformly random hole column (`floor(rngex × ColumnWidth)`), e.g. for an All-Spin wound line.
    // src: TETR.IO client AnnounceLines (wound PushLine `column: floor(rngex × ColumnWidth())`)
    pub(crate) fn random_column(&mut self) -> u8 {
        let w = self.width as i32 - (self.hole_size as i32 - 1);
        (self.rng.next_float() * w as f64).floor() as u8
    }

    /// Hole size of new garbage lines.
    pub fn hole_size(&self) -> u8 {
        self.hole_size
    }

    /// New hole column (TETR.IO column reroll `a()`): `pick_column`; under Last Stand the column drawn now is the
    /// one after next and the next one becomes current.
    // src: TETR.IO client attack manager a() (`"volatile_reversed" === zenith_mods[0] && garbageahead.shift()` first;
    // `garbageahead.push(n), lastcolumn = garbageahead[0], return lastcolumn` last)
    fn reroll(&mut self, board: &Board) -> u8 {
        let col = self.pick_column(board);
        let Some(next) = self.next_column else {
            return col;
        };
        self.next_column = Some(col);
        self.last_column = Some(next);
        next
    }

    /// A new column. With `garbagefavor == 0`: uniform over the columns the hole fits in (minus the centre margin,
    /// minus the last column with `messiness_nosame`). With `garbagefavor != 0`: columns ranked by stack height (+5
    /// per column of distance from the lowest garbage row's first hole), rank r weighted `max(0, 10 + f + r·(20 −
    /// 2(10 + f))/9)`.
    // src: TETR.IO client attack manager a() (NOTES.md §2.4)
    fn pick_column(&mut self, board: &Board) -> u8 {
        let w = self.width as i32;
        let column_width = w - (self.hole_size as i32 - 1);
        let margin = (w as f64 / 5.0).round() as i32;
        if self.favor != 0.0 {
            return self.favor_reroll(board, column_width, margin);
        }
        let cb = if self.center { margin } else { 0 };
        let col = match self.last_column {
            Some(last) if self.nosame => {
                let c = cb
                    + (self.rng.next_float() * (column_width - 1 - 2 * cb) as f64).floor() as i32;
                if c >= last as i32 {
                    c + 1
                } else {
                    c
                }
            }
            _ => cb + (self.rng.next_float() * (column_width - 2 * cb) as f64).floor() as i32,
        };
        let col = col.max(0) as u8;
        self.last_column = Some(col);
        col
    }

    // src: TETR.IO client attack manager a(), `0 !== garbagefavor` branch
    fn favor_reroll(&mut self, board: &Board, column_width: i32, margin: i32) -> u8 {
        let w = self.width as usize;
        let full = (1u32 << w) - 1;
        // The lowest row with an empty cell; if it is a garbage row ("gb" cell), its first empty column.
        let mut hole = None;
        for y in 0..board.total_rows() {
            let row = board.row(y);
            if row != full {
                if board.garbage_mask() >> y & 1 != 0 {
                    hole = Some((!row).trailing_zeros() as i32);
                }
                break;
            }
        }
        let mut ranked = [(0u8, 0f64); crate::board::MAX_WIDTH];
        for (x, slot) in ranked.iter_mut().enumerate().take(w) {
            let top = (0..board.total_rows())
                .rev()
                .find(|&y| board.occupied(x as i32, y as i32));
            let score = match top {
                Some(y) => {
                    let dist = hole.map_or(0, |h| (x as i32 - h).abs());
                    (y + 1) as f64 + 5.0 * dist as f64 + 0.1 * self.rng.next_float()
                }
                None => 0.1 * self.rng.next_float(),
            };
            *slot = (x as u8, score);
        }
        let ranked = &mut ranked[..w];
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
        let f = self.favor;
        let mut cumulative = [0f64; crate::board::MAX_WIDTH];
        let mut total = 0.0;
        for (r, &(col, _)) in ranked.iter().enumerate() {
            let mut weight = (10.0 + f + r as f64 * ((20.0 - 2.0 * (10.0 + f)) / 9.0)).max(0.0);
            if self.nosame && self.last_column == Some(col) {
                weight = 0.0;
            }
            if self.center && ((col as i32) < margin || col as i32 >= column_width - margin) {
                weight = 0.0;
            }
            cumulative[r] = total + weight;
            total += weight;
        }
        let pick = self.rng.next_float() * total;
        for (r, &(col, _)) in ranked.iter().enumerate() {
            if cumulative[r] != 0.0 && pick <= cumulative[r] {
                self.last_column = Some(col);
                return col;
            }
        }
        0
    }

    /// Runs the queue's own frame events (travel ends, phase steps) due up to `frame`, each at its own frame and
    /// newest first within a frame. Entry lines, ARE and revives are the game's events and stay scheduled. For
    /// using the queue on its own, e.g. predicting when the segments of a copy of `Game::garbage()` get ready;
    /// a `Game` runs these events itself in `advance_to`.
    // src: TETR.IO client IncomingAttackHit / ProcessGarbageStatus timers (NOTES.md §2.4)
    pub fn advance_to(&mut self, frame: u32) {
        let own = |t: &Timer| matches!(t, Timer::Hit(_) | Timer::Status(_));
        while let Some(at) = self
            .timers
            .iter()
            .filter(|(at, t)| *at <= frame && own(t))
            .map(|&(at, _)| at)
            .min()
        {
            let mut i = self.timers.len();
            while i > 0 {
                i -= 1;
                if self.timers[i].0 != at {
                    continue;
                }
                match self.timers[i].1 {
                    Timer::Hit(id) => {
                        self.timers.remove(i);
                        self.hit(id, at);
                    }
                    Timer::Status(id) => {
                        self.timers.remove(i);
                        self.process_status(Some(id), at);
                    }
                    _ => {}
                }
            }
        }
    }

    /// Continuous entry: the next line if one is due at `frame` (call `entered` once it is in).
    // src: TETR.IO client ProcessGarbageARE
    pub(crate) fn pop_entry(&mut self, frame: u32) -> Option<TankedLine> {
        if self.entering.is_empty() || frame < self.locked_until {
            return None;
        }
        Some(self.entering.remove(0))
    }

    /// A continuous-entry line went in at `frame`.
    pub(crate) fn entered(&mut self, frame: u32) {
        self.last_tank_time = frame;
        self.locked_until = frame + self.entry_are;
    }

    /// A line clear blocked entry: continuous entry hesitates `are_bump` frames.
    // src: TETR.IO client ClearLines (`garbagearelockeduntil = max(…, frame + garbagearebump)`)
    pub(crate) fn bump(&mut self, frame: u32) {
        self.locked_until = self.locked_until.max(frame + self.are_bump);
    }

    /// Garbage rows were cleared, or a delayed line entered (messiness timeout clock).
    // src: TETR.IO client AnnounceDownstack / "push-garbage-line" (`lasttanktime = frame`, NOTES.md §2.4)
    pub(crate) fn touch(&mut self, frame: u32) {
        self.last_tank_time = frame;
    }

    /// Stock revive: the pending segments are destroyed.
    // src: TETR.IO client DestroyBoard (`impendingdamage = []`)
    pub(crate) fn clear_segments(&mut self) {
        self.segments.clear();
    }

    /// Zen level-up / revive: the sent-lines stat restarts at 0.
    // src: TETR.IO client ZenLevelup, ReviveFromStockLoss (`stats.garbage.sent = 0` with zenlevels)
    pub(crate) fn reset_sent(&mut self) {
        self.sent = 0;
    }

    pub(crate) fn schedule(&mut self, at: u32, timer: Timer) {
        self.timers.push((at, timer));
    }

    /// Earliest frame a timer is due at.
    pub(crate) fn next_timer(&self) -> Option<u32> {
        self.timers.iter().map(|&(at, _)| at).min()
    }

    pub(crate) fn timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Removes and returns timer `i` if it is due at `frame`.
    pub(crate) fn take_due(&mut self, i: usize, frame: u32) -> Option<Timer> {
        (self.timers[i].0 <= frame).then(|| self.timers.remove(i).1)
    }
}
