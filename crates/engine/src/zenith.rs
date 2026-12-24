//! Quick Play 2 / Zenith Tower: altitude, Climb Speed rank, floors, per-floor garbage parameters, gravity grace,
//! targeting factor and grace, the receive pipeline (height multiplier, cancelling-sickness bump, grace, windup),
//! fatigue, awards and mods. `ZenithState` is one seat's run, driven by `versus::Match` every frame; `LockState` is
//! the part the client keeps on the game itself and updates while locking (cancelling sickness, All-Spin wounds).
// src: TETR.IO client (tetrio.js 2026-12) ZenithManager `fe` (Update, AwardLines, AwardKill, AwardHasBeenAttacked,
// GiveBonus, GiveClimbPts), attack manager AddPendingGarbage / ProcessHesitatedAttacks / ExplodeAttack /
// TakeAllDamage, AnnounceLines, PopulateBag "zenith" (NOTES.md §2.9)

use crate::board::{Board, MAX_WIDTH};
use crate::config::{BagType, GarbageEntry, KickSet, Ramp, RuleConfig, SpinRule, ZenithMod};
use crate::game::{Game, LockResult};
use crate::garbage::GarbageParams;
use crate::kicks_data::MATRIX_CENTRE;
use crate::piece::{cells, Piece, PieceState, Spin};

/// Altitude (m) where each floor starts; floor f covers `[FLOOR_DISTANCE[f−1], FLOOR_DISTANCE[f])`.
// src: TETR.IO client ZenithManager.FloorDistance (NOTES.md §2.9)
pub const FLOOR_DISTANCE: [f64; 11] = [
    0.0,
    50.0,
    150.0,
    300.0,
    450.0,
    650.0,
    850.0,
    1100.0,
    1350.0,
    1650.0,
    f64::INFINITY,
];

/// Gravity mod: gravity added on reaching each floor.
// src: TETR.IO client ZenithManager.GravityBumps (NOTES.md §2.9)
pub const GRAVITY_BUMPS: [f64; 11] = [0.0, 0.48, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3, 0.3];

/// Gravity mod: lock delay per floor.
// src: TETR.IO client ZenithManager.GLockDelay (NOTES.md §2.9)
const GLOCK_DELAY: [f64; 11] = [
    0.0, 30.0, 29.0, 28.0, 27.0, 26.0, 24.0, 22.0, 20.0, 18.0, 16.0,
];

/// Gravity reversed: lock delay per floor (gravity 20 from the first floor change).
// src: TETR.IO client ZenithManager.GRLockDelay (`[0, 24, 22, 20, 18, 16, 15, 14, 13, 12, 11]`)
const GR_LOCK_DELAY: [f64; 11] = [
    0.0, 24.0, 22.0, 20.0, 18.0, 16.0, 15.0, 14.0, 13.0, 12.0, 11.0,
];

/// Garbage phase per floor under a reversed mod other than Messy, Volatile and Double Hole reversed (75 there), not
/// with Expert.
// src: TETR.IO client ZenithManager.Update (`zenith_mods[0].includes("_reversed") && !zenith_expert && (garbagephase
// = ["messy_reversed", "volatile_reversed", "doublehole_reversed"].includes(zenith_mods[0]) ? 75 : [75, 75, 75, 75,
// 75, 75, 75, 60, 45, 30, 15][a])`)
const REVERSED_PHASE: [u16; 11] = [75, 75, 75, 75, 75, 75, 75, 60, 45, 30, 15];

/// No Hold reversed: chance per floor that a pushed line's second hole changes side.
// src: TETR.IO client ZenithManager.RevNoHoldHoleSideChangeChance
const REV_NOHOLD_SIDE_CHANGE: [f64; 11] =
    [0.1, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55];

/// Cancelling sickness: largest amount a received chunk is bumped to, per floor.
// src: TETR.IO client ZenithManager.CancelingFatigueBumpCap (NOTES.md §2.9)
const BUMP_CAP: [f64; 11] = [
    4.0,
    4.0,
    5.0,
    6.0,
    7.0,
    8.0,
    9.0,
    10.0,
    f64::INFINITY,
    f64::INFINITY,
    f64::INFINITY,
];

/// Seconds per point of targeting-grace decay, per floor: the live server table (`TEMP_zenith_grace`), which
/// overrides the client's built-in one.
// src: REPLAY options `TEMP_zenith_grace` (every Quick Play replay, 2025-12 to 2026-12; NOTES.md §2.9)
pub const GRACE_DECAY: [f64; 11] = [0.0, 3.8, 3.0, 2.3, 1.7, 1.2, 0.8, 0.5, 0.5, 0.5, 0.2];

/// The Tyrant (Expert reversed): seconds per point of targeting-grace decay, per floor (replaces `GRACE_DECAY`).
// src: TETR.IO client ZenithManager.TargetingGraceRevEx, Update (`"expert_reversed" === zenith_mods[0] && (r = 60 ·
// fe.TargetingGraceRevEx[a])`)
const GRACE_DECAY_REV_EX: [f64; 11] = [0.0, 1.0, 0.9, 0.8, 0.7, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1];

/// Frames at which the targeting factor rises by 1 (3, 5 and 7 minutes).
// src: TETR.IO client ZenithManager.Update (`10800 / 18e3 / 25200 === frame && targetingfactor++`; NOTES.md §2.9)
const TARGETING_BUMPS: [u32; 3] = [10800, 18000, 25200];

/// Targeting factor at the start of a run.
// src: triangle.js src/classes/game/utils.ts (targetingfactor 3) and MRZ (NOTES.md §2.9)
const TARGETING_FACTOR: f64 = 3.0;

/// Most targeting grace a player can hold.
// src: TETR.IO client AwardHasBeenAttacked (`min(18 − grace, amt)`; NOTES.md §2.9)
const MAX_GRACE: u32 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fatigue {
    /// One unclearable line at the bottom.
    Line,
    /// Receive multiplier +0.25 (×2 under Volatile, ×3 under Volatile reversed).
    Receive,
    /// The targeting grace no longer lowers the tank messiness (`gracestillmessy`).
    GraceStillMessy,
    /// Messiness change and inner 1 (`maxmessy`).
    MaxMessy,
}

/// The fatigue timeline of a run (any mods but Expert reversed; the "dim" / "color" / "shake" / "waterfall"
/// entries are presentation only).
// src: TETR.IO client constants.zenithFatigue (NOTES.md §2.9), ZenithManager.Update (`d =
// zenithFatigue; "expert_reversed" === zenith_mods[0] && (d = zenithFatigueRevEx)`)
const FATIGUE: [(u32, Fatigue); 12] = [
    (28800, Fatigue::Line),
    (28830, Fatigue::Line),
    (32400, Fatigue::Receive),
    (36000, Fatigue::Line),
    (36030, Fatigue::Line),
    (36060, Fatigue::Line),
    (39600, Fatigue::Receive),
    (43200, Fatigue::Line),
    (43230, Fatigue::Line),
    (43260, Fatigue::Line),
    (43310, Fatigue::Line),
    (43360, Fatigue::Line),
];

/// The fatigue timeline of The Tyrant (Expert reversed), presentation entries left out.
// src: TETR.IO client constants.zenithFatigueRevEx (gracestillmessy 21600; receivemultiplier .25 25200, 32400;
// unclearable 28800, 28830, 28860, 36000 … 36160, 43200 … 43850; maxmessy 39600)
const FATIGUE_REV_EX: [(u32, Fatigue); 24] = [
    (21600, Fatigue::GraceStillMessy),
    (25200, Fatigue::Receive),
    (28800, Fatigue::Line),
    (28830, Fatigue::Line),
    (28860, Fatigue::Line),
    (32400, Fatigue::Receive),
    (36000, Fatigue::Line),
    (36030, Fatigue::Line),
    (36060, Fatigue::Line),
    (36110, Fatigue::Line),
    (36160, Fatigue::Line),
    (39600, Fatigue::MaxMessy),
    (43200, Fatigue::Line),
    (43230, Fatigue::Line),
    (43260, Fatigue::Line),
    (43310, Fatigue::Line),
    (43360, Fatigue::Line),
    (43420, Fatigue::Line),
    (43480, Fatigue::Line),
    (43550, Fatigue::Line),
    (43620, Fatigue::Line),
    (43700, Fatigue::Line),
    (43780, Fatigue::Line),
    (43850, Fatigue::Line),
];

/// `rules` with `mods` active and the option changes the server sends for them: Expert and Expert reversed ⇒ instant
/// garbage entry (the server leaves `garbageentry` at the client default),
/// No Hold ⇒ no hold, Volatile ⇒ receive and cancel multipliers 2, All-Spin ⇒ spins "all+", Gravity ⇒ gravity
/// increase 0.001/s (seen in one replay only: decision, NOTES.md §2.9), Gravity reversed ⇒ gravity 0 without increase,
/// Volatile reversed ⇒ board height 14, receive multiplier 3 (and `zenith_volatile`, see `RuleConfig::zenith_volatile`),
/// No Hold reversed ⇒ the total-mayhem bag, no hold, one next piece, spins "mini-only" (and `display_shadow` off,
/// rendering only), All-Spin reversed ⇒ spins "all+", B2B charge base 3, no gravity increase (and `zenith_allspin`),
/// Messy reversed ⇒ line-clear ARE 70 (and `zenith_messy`), Double Hole reversed ⇒ garbage cap 2, spins "T-spins+",
/// no gravity increase (no `zenith_doublehole`). DECISION (NOTES.md §2.9): the starting maps the server sends
/// with Messy reversed and Double Hole reversed are not reproduced here; set `RuleConfig::map`.
/// Messy, Double Hole and Invisible, Invisible reversed (`master_invisible`, rendering only) only set their flag
/// (Expert reversed also sets `zenith_expert`, read through `RuleConfig::zenith_expert`).
// src: the options of Quick Play replays per mod, 2025-12 to 2026-12 (expert and expert_reversed: `garbageentry :
// "continuous" -> "<default>"`; NOTES.md §2.9), client OptionsList (`garbageentry: {default: "instant", …}`)
pub fn with_mods(mut rules: RuleConfig, mods: &[ZenithMod]) -> RuleConfig {
    rules.mods = mods.to_vec();
    for m in mods {
        match m {
            ZenithMod::Expert | ZenithMod::ExpertReversed => {
                rules.garbage.entry = GarbageEntry::Instant
            }
            ZenithMod::NoHold => rules.hold = false,
            ZenithMod::Volatile => {
                rules.garbage.receive_multiplier = 2.0;
                rules.garbage.cancel_multiplier = 2.0;
            }
            ZenithMod::AllSpin => rules.spins = SpinRule::AllPlus,
            ZenithMod::Gravity => rules.gravity.increase = 0.001,
            ZenithMod::GravityReversed => rules.gravity = Ramp::new(0.0, 0.0, 0),
            ZenithMod::VolatileReversed => {
                rules.board_height = 14;
                rules.garbage.receive_multiplier = 3.0;
            }
            ZenithMod::MessyReversed => rules.line_clear_are = 70,
            ZenithMod::DoubleHoleReversed => {
                rules.garbage.cap.base = 2.0;
                rules.gravity.increase = 0.0;
                rules.spins = SpinRule::TSpinsPlus;
            }
            ZenithMod::AllSpinReversed => {
                rules.spins = SpinRule::AllPlus;
                rules.gravity.increase = 0.0;
                if let Some(c) = &mut rules.b2b_charging {
                    c.base = 3;
                }
            }
            ZenithMod::NoHoldReversed => {
                rules.bag = BagType::TotalMayhem;
                rules.hold = false;
                rules.next_count = 1;
                rules.spins = SpinRule::MiniOnly;
            }
            _ => {}
        }
    }
    rules
}

/// Floor (1..=10) of an altitude: the number of floor starts at or below it.
// src: TETR.IO client ZenithManager.GetFloorLevel (NOTES.md §2.9)
pub fn floor_level(altitude: f64) -> u8 {
    (FLOOR_DISTANCE.iter().filter(|&&d| altitude >= d).count() as u8).max(1)
}

/// Passive-climb factor: full from 6 m below the next floor, 0 from 1 m below it.
// src: TETR.IO client ZenithManager.GetSpeedCap (`clamp((next − alt)/5 − 0.2, 0, 1)`; NOTES.md §2.9)
pub fn speed_cap(altitude: f64) -> f64 {
    let next = next_floor(altitude);
    ((next - altitude) / 5.0 - 0.2).clamp(0.0, 1.0)
}

/// Start of the floor above `altitude` (infinite on the top floor).
fn next_floor(altitude: f64) -> f64 {
    FLOOR_DISTANCE
        .iter()
        .copied()
        .find(|&d| altitude < d)
        .unwrap_or(f64::INFINITY)
}

/// Garbage options at `floor` with `grace` targeting grace: messiness `x = (expert ? .05 : .03)·floor + (messy ?
/// Messy reversed ? 1 : .25 : 0) + (All-Spin reversed ? .3 : 0)` (change 2.5x, inner x; `messy` is the client's
/// `zenith_messy`), centred holes while inner <= .15 on floors 1–5, favor `(expert ? 0 : 33) −
/// 3·floor − (messy ? 25 : 0)` (Volatile reversed: favor 50 with centred holes), phase `expert ? 66 − 6·floor : 165 −
/// 15·floor` (reversed mods: see `REVERSED_PHASE`). Tanks use the messiness lowered by the grace (0.0375 / 0.015 per
/// point) unless Messy.
// src: TETR.IO client ZenithManager.Update (messiness `zenith_messy && (t += "messy_reversed" === zenith_mods[0] ? 1 :
// .25)`, `"allspin_reversed" === zenith_mods[0] && (t += .3)`, center,
// favor, `"volatile_reversed" === zenith_mods[0] &&
// (garbagefavor = 50, messiness_center = true)`, phase), TakeAllDamage (grace reduction; NOTES.md §2.9)
pub fn garbage_params(rules: &RuleConfig, floor: u8, grace: u32) -> GarbageParams {
    params(rules, floor, grace, false)
}

/// `garbage_params`, with the fatigue's `maxmessy`: messiness change and inner 1.
// src: TETR.IO client ZenithManager.Update (`maxmessy && (messiness_change = 1, messiness_inner = 1)`, before
// `messiness_center = messiness_inner <= .15 && a <= 5`)
fn params(rules: &RuleConfig, floor: u8, grace: u32, max_messy: bool) -> GarbageParams {
    let expert = rules.zenith_expert();
    let messy = rules.zenith_messy();
    let f = floor as f64;
    let added = if rules.has_mod(ZenithMod::MessyReversed) {
        1.0
    } else if messy {
        0.25
    } else {
        0.0
    } + if rules.has_mod(ZenithMod::AllSpinReversed) {
        0.3
    } else {
        0.0
    };
    let x = if expert { 0.05 } else { 0.03 } * f + added;
    let (change, inner) = if max_messy { (1.0, 1.0) } else { (2.5 * x, x) };
    let g = grace as f64;
    let (tank_change, tank_inner) = if messy {
        (change, inner)
    } else {
        ((change - 0.0375 * g).max(0.0), (inner - 0.015 * g).max(0.0))
    };
    let last_stand = rules.has_mod(ZenithMod::VolatileReversed);
    GarbageParams {
        messiness_change: change,
        tank_messiness_change: tank_change,
        tank_messiness_inner: tank_inner,
        messiness_center: (inner <= 0.15 && floor <= 5) || last_stand,
        favor: if last_stand {
            50.0
        } else {
            (if expert { 0.0 } else { 33.0 }) - 3.0 * f - if messy { 25.0 } else { 0.0 }
        },
        phase: if expert {
            66 - 6 * floor as u16
        } else if rules.reversed() {
            match rules.mods[0] {
                ZenithMod::MessyReversed
                | ZenithMod::VolatileReversed
                | ZenithMod::DoubleHoleReversed => 75,
                _ => REVERSED_PHASE[floor as usize],
            }
        } else {
            165 - 15 * floor as u16
        },
        hole_side_change: if rules.has_mod(ZenithMod::NoHoldReversed) {
            REV_NOHOLD_SIDE_CHANGE[floor as usize]
        } else {
            0.0
        },
    }
}

/// Receive multiplier for an attack sent from `sender` m to a player at `own` m: with `c = max(min(3500, sender),
/// min(2000, own − 1000))`, `1 + 0.004·(own − c)²/(own + c)` when `c < own`, else 1.
// src: TETR.IO client AddPendingGarbage zenith branch (NOTES.md §2.9; post-1.3.1 formula)
pub fn height_multiplier(own: f64, sender: f64) -> f64 {
    let c = sender.min(3500.0).max((own - 1000.0).min(2000.0));
    if c < own {
        1.0 + 0.004 * (own - c).powi(2) / (own + c)
    } else {
        1.0
    }
}

/// Windup split of a merged attack of `amount` lines for a receiver at `altitude`: the template `16 (+ floor((alt −
/// 3500)/500) from 4000 m)`, doubled under Volatile, is cut into four parts `[q, q, q, q]` (the remainder goes to
/// the last parts); the amount fills them in order and the excess is dropped. Returns the parts and their count.
// src: TETR.IO client ExplodeAttack `d()` (NOTES.md §2.9)
pub fn windup_parts(amount: u16, altitude: f64, volatile: bool) -> ([u16; 4], usize) {
    let mut o = 16u32;
    if altitude >= 4000.0 {
        o += ((altitude - 3500.0) / 500.0).floor() as u32;
    }
    if volatile {
        o *= 2;
    }
    let q = o / 4;
    let mut template = [q; 4];
    for k in 0..(o - 4 * q) as usize {
        template[3 - k] += 1;
    }
    let (mut left, mut parts, mut n) = (amount as u32, [0u16; 4], 0);
    while n < 4 && left > 0 {
        let e = template[n].min(left);
        left -= e;
        parts[n] = e as u16;
        n += 1;
    }
    (parts, n)
}

/// What a lock did, as `LockState::on_lock` needs it.
#[derive(Clone, Copy, Debug)]
pub struct LockInfo {
    pub state: PieceState,
    pub spin: Spin,
    pub lines: u8,
    pub garbage_cleared: u8,
    pub frame: u32,
}

/// Up to the last two distinct columns of a group of clears (TETR.IO `columnsicknessbuckets_*`).
#[derive(Clone, Copy, Debug, Default)]
struct Columns {
    buf: [i8; 3],
    len: usize,
}

impl Columns {
    /// Moves `x` to the end; true when it is a third distinct column (the oldest one drops out).
    // src: TETR.IO client AnnounceLines (`indexOf → splice → push → length > 2 && shift`)
    fn visit(&mut self, x: i8) -> bool {
        if let Some(i) = self.buf[..self.len].iter().position(|&v| v == x) {
            self.buf.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
        self.buf[self.len] = x;
        self.len += 1;
        if self.len > 2 {
            self.buf.copy_within(1..3, 0);
            self.len = 2;
            return true;
        }
        false
    }
}

/// An All-Spin wound line: a full unclearable row until `clears_left` more non-dupe line clears; the next
/// `ProgressActors` after that opens `holes` and makes it an ordinary garbage row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wound {
    pub holes: u32,
    pub clears_left: i32,
}

/// The zenith data the client keeps on the game and changes while locking: the cancelling sickness
/// (`cancelstreak`, its stale clock and column buckets) and the All-Spin dupe tracker with the wound lines. The
/// game owns it because the zenith bag draws its extras when the next piece is pulled at the end of the lock.
// src: TETR.IO client Lock (`stalepieces`), AnnounceDownstack, AnnounceLines, AnnounceClear, FightLines,
// TakeAllDamage (`cancelstreak`), ProgressActor / ClearLines (wound timers) (NOTES.md §2.9)
#[derive(Clone, Debug)]
pub struct LockState {
    kickset: KickSet,
    /// The client's `zenith_allspin` flag (All-Spin or All-Spin reversed).
    allspin: bool,
    /// All-Spin reversed: its own dupe rule, twenty wound lines per dupe.
    warlock: bool,
    streak: u32,
    stale_frame: u32,
    stale_pieces: u32,
    quad_columns: Columns,
    sz_columns: Columns,
    lj_columns: Columns,
    /// Pieces of the last (up to six) S/Z spin clears.
    sz_history: [Piece; 6],
    sz_len: usize,
    /// All-Spin: lines, piece and spin of the last clear or line-less spin (mini included).
    last_clear: Option<(u8, Piece, Spin)>,
    last_was_dupe: bool,
    /// Bottom-up, one per wound row (the unclearable rows that are not perma).
    wounds: Vec<Wound>,
    floor: u8,
}

impl LockState {
    pub fn new(rules: &RuleConfig) -> Self {
        LockState {
            kickset: rules.kickset,
            allspin: rules.zenith_allspin(),
            warlock: rules.has_mod(ZenithMod::AllSpinReversed),
            streak: 0,
            stale_frame: 0,
            stale_pieces: 0,
            quad_columns: Columns::default(),
            sz_columns: Columns::default(),
            lj_columns: Columns::default(),
            sz_history: [Piece::S; 6],
            sz_len: 0,
            last_clear: None,
            last_was_dupe: false,
            wounds: Vec::new(),
            floor: 0,
        }
    }

    /// Cancelling sickness (TETR.IO `cancelstreak`).
    pub fn cancel_streak(&self) -> u32 {
        self.streak
    }

    /// Frame of the last sickness-reducing action (TETR.IO `staletime`).
    pub fn stale_frame(&self) -> u32 {
        self.stale_frame
    }

    /// Pieces placed since the last sickness-reducing action or received attack (TETR.IO `stalepieces`).
    pub fn stale_pieces(&self) -> u32 {
        self.stale_pieces
    }

    /// Wound lines, bottom-up.
    pub fn wounds(&self) -> &[Wound] {
        &self.wounds
    }

    /// All-Spin: lines, piece and spin of the last clear or line-less spin (the dupe check's reference).
    pub fn last_clear(&self) -> Option<(u8, Piece, Spin)> {
        self.last_clear
    }

    fn reduced(&mut self, by: u32, frame: u32) {
        self.streak = self.streak.saturating_sub(by);
        self.fresh(frame);
    }

    fn fresh(&mut self, frame: u32) {
        self.stale_frame = frame;
        self.stale_pieces = 0;
    }

    /// The lock's own sickness changes and the All-Spin dupe check. Returns the wound lines a dupe pushes (1, 20 under
    /// All-Spin reversed): the caller draws each one's column, pushes it (`add_wound`, nothing while the top row is
    /// full), then runs `clear_lines`. `l.lines` is the scored line count; `board` is the board after the line
    /// clear, `kinds` its cell colours.
    // src: TETR.IO client Lock (`stalepieces++, 75 === stalepieces && (cancelstreak += 5)`), AnnounceDownstack
    // (garbage cleared ⇒ `cancelstreak = 0`), AnnounceLines (dupe and wound push, `am.ClearLines`, I-spin −2, S/Z and
    // L/J column buckets −2, vertical I at an edge +3, S/Z repeats +2, quad −3 and quad columns −4; NOTES.md §2.9;
    // allspin_reversed: dupe `"none" === lastclearspin && "none" === n || lastclearcount === s && "none" !==
    // lastclearspin && "none" !== n`, `n = allspin_reversed ? 20 : 1` lines)
    pub(crate) fn on_lock(&mut self, l: &LockInfo, board: &Board, kinds: &[[u8; MAX_WIDTH]]) -> u8 {
        let piece = l.state.piece;
        self.stale_pieces += 1;
        if self.stale_pieces == 75 {
            self.streak += 5;
        }
        if l.garbage_cleared > 0 {
            self.streak = 0;
            self.fresh(l.frame);
        }
        // `r = IsSpin()` (the SPIN flag, which minis carry too): any spin. The sickness rules' `r || "t" !== type
        // && l` is the same.
        // src: TETR.IO client IsSpin (`flags & ROTATION_SPIN`), IsSpinMini (`SPIN | MINI`), AnnounceLines (`(s || r)
        // && zenith_allspin`, spin name `l ? "mini" : r ? "spin" : "none"`)
        let spun = l.spin != Spin::None;
        let mut wound_lines = 0;
        if self.allspin && (l.lines > 0 || spun) {
            let warlock = self.warlock;
            self.last_was_dupe = self.last_clear.is_some_and(|(lines, p, spin)| {
                if warlock {
                    (spin == Spin::None && l.spin == Spin::None)
                        || (lines == l.lines && spin != Spin::None && spun)
                } else {
                    lines == l.lines
                        && ((spin == Spin::None && l.spin == Spin::None)
                            || (spin == l.spin && p == piece))
                }
            });
            self.last_clear = Some((l.lines, piece, l.spin));
            if self.last_was_dupe {
                wound_lines = if warlock { 20 } else { 1 };
            }
        }
        if spun && piece == Piece::I && l.lines > 0 {
            self.reduced(2, l.frame);
        }
        if spun && l.lines > 0 {
            let bucket = match piece {
                Piece::S | Piece::Z => Some(&mut self.sz_columns),
                Piece::L | Piece::J => Some(&mut self.lj_columns),
                _ => None,
            };
            if bucket.is_some_and(|b| b.visit(l.state.x)) {
                self.reduced(2, l.frame);
            }
        }
        if l.lines == 0 && piece == Piece::I && l.state.rot % 2 == 1 {
            self.vertical_i(l.state, board, kinds);
        }
        if spun && l.lines > 0 && matches!(piece, Piece::S | Piece::Z) {
            let same = self.sz_history[..self.sz_len]
                .iter()
                .filter(|&&p| p == piece)
                .count();
            if same >= 5 {
                self.streak += 2;
            }
            if self.sz_len == 6 {
                self.sz_history.copy_within(1..6, 0);
                self.sz_len = 5;
            }
            self.sz_history[self.sz_len] = piece;
            self.sz_len += 1;
        }
        if l.lines == 4 {
            self.reduced(3, l.frame);
            // the client's x is the box centre (our x + matrix dx: 1 for the I, 2 for the I5, under the SRS family),
            // `+ (1 === r)`
            // src: TETR.IO client AnnounceLines case 4 (`const n = t.falling.x + (1 === t.falling.r ? 1 : 0)`)
            let column =
                l.state.x + MATRIX_CENTRE[l.state.piece as usize].0 + (l.state.rot == 1) as i8;
            if self.quad_columns.visit(column) {
                self.reduced(4, l.frame);
            }
        }
        wound_lines
    }

    /// A wound line was pushed with `holes` (above the perma rows: the lowest wound): it opens after `5 + floor` more
    /// clears.
    // src: TETR.IO client AnnounceLines (wound `PushLine({position: "abovePerma", …, actor_neg: {tile: "wound_timer",
    // data: {type: "clears", amt: 5 + stats.zenith.floor}}})`)
    pub(crate) fn add_wound(&mut self, holes: u32) {
        self.wounds.insert(
            0,
            Wound {
                holes,
                clears_left: 5 + self.floor as i32,
            },
        );
    }

    /// A vertical I placed without a clear in the outer two columns of either side, next to four I cells: +3.
    /// DECISION (NOTES.md §2.9): the client scans the 4 rows from `floor(falling.y)`, which for a hard-dropped piece
    /// (fractional `y`) are the I's own rows.
    // src: TETR.IO client AnnounceLines (`!s && "i" === type && r % 2 == 1`, neighbour column, `4 === o ⇒
    // cancelstreak += 3`; NOTES.md §2.9)
    fn vertical_i(&mut self, s: PieceState, board: &Board, kinds: &[[u8; MAX_WIDTH]]) {
        let cs = cells(self.kickset, s.piece, s.rot);
        let column = (s.x + cs[0].0) as usize;
        let w = board.width();
        let neighbour = match column {
            0 => 1,
            1 => 0,
            c if c + 2 == w => w - 1,
            c if c + 1 == w => w - 2,
            _ => return,
        };
        let bottom = cs
            .iter()
            .map(|&(_, dy)| (s.y + dy) as usize)
            .min()
            .unwrap_or(0);
        let i_kind = Piece::I as u8 + 1;
        if (bottom..bottom + 4).all(|y| kinds[y][neighbour] == i_kind) {
            self.streak += 3;
        }
    }

    /// After the attack: `cancelled` lines were cancelled (+1 each), and an all clear (+3).
    // src: TETR.IO client FightLines (`cancelstreak += p`), AnnounceClear (`cancelstreak += 3`)
    pub(crate) fn after_attack(&mut self, cancelled: u32, all_clear: bool) {
        self.streak += cancelled + 3 * all_clear as u32;
    }

    /// A tank took `taken` lines, `instant` of them pushed at once: −3 per instant line, and the stale clock restarts.
    // src: TETR.IO client TakeAllDamage (`l && (cancelstreak = max(0, cancelstreak − 3p), staletime = frame,
    // stalepieces = 0)`, `p` counts instant pushes only)
    pub(crate) fn tanked(&mut self, frame: u32, taken: u32, instant: u32) {
        if taken > 0 {
            self.reduced(3 * instant, frame);
        }
    }

    /// `am.ClearLines` after the wound push: a clear of `lines` > 0 that is not an All-Spin dupe counts every wound
    /// down (the rows open at the next `ProgressActors`).
    // src: TETR.IO client AnnounceLines (`if (s) { am.ClearLines(s), … }` after the wound push), ClearLines
    // (`zenith_allspin && lastclearwasdupe ⇒ continue; amt--`)
    pub(crate) fn clear_lines(&mut self, lines: u8) {
        if lines > 0 && !(self.allspin && self.last_was_dupe) {
            for w in &mut self.wounds {
                w.clears_left -= 1;
            }
        }
    }

    /// A tanked line entered the board (continuous or delayed entry): −3, and the stale clock restarts.
    // src: TETR.IO client ProcessGarbageARE (unless the line smashed) and "push-garbage-line" (`cancelstreak =
    // max(0, cancelstreak − 3), staletime = frame, stalepieces = 0`)
    pub(crate) fn line_entered(&mut self, frame: u32) {
        self.reduced(3, frame);
    }

    /// The board was destroyed (revive): its wound rows are gone and so are their countdowns.
    // src: TETR.IO client DestroyBoard (`e.am.DestroyAllActors()` after emptying the board: the "wound_timer" actors)
    pub(crate) fn destroy_board(&mut self) {
        self.wounds.clear();
    }

    /// A wound's countdown ran out and its row is still closed.
    pub(crate) fn has_expired_wound(&self) -> bool {
        self.wounds.iter().any(|w| w.clears_left <= 0)
    }

    /// The next wound whose countdown ran out, removed: its index among the wound rows (bottom-up) and its holes.
    pub(crate) fn take_expired_wound(&mut self) -> Option<(usize, u32)> {
        let k = self.wounds.iter().position(|w| w.clears_left <= 0)?;
        Some((k, self.wounds.remove(k).holes))
    }
}

/// One received chunk waiting for the end of the frame (TETR.IO `hesitatedattacks`), or a windup part.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Arrival {
    sender: u8,
    amount: u16,
    /// Caution / danger phase length.
    delay: u16,
}

#[derive(Clone, Copy, Debug)]
enum Windup {
    /// A deferred windup (`start-explode-attack`): its parts get scheduled when it fires.
    Start([Arrival; 4], usize),
    /// One part (`process-exploded-attack`): it enters the pending queue.
    Part(Arrival),
}

/// Frame part `k` of a windup that explodes at frame `f` enters the pending queue.
// src: TETR.IO client StartExplodeAttack `h()` (NOTES.md §2.9)
fn part_frame(f: u32, k: usize) -> u32 {
    f + 60 + 30 * k as u32
}

/// One seat's Quick Play run: altitude, Climb Speed, floor, targeting factor and grace, the receive pipeline. Driven by
/// `versus::Match`: `receive` for each arriving chunk, `frame` once per frame, `on_lock` after each lock.
#[derive(Clone, Debug)]
pub struct ZenithState {
    /// The client's `zenith_expert` flag (Expert or Expert reversed).
    expert: bool,
    /// The client's `zenith_volatile` flag (Volatile or Volatile reversed).
    volatile: bool,
    /// The client's `zenith_allspin` flag (All-Spin or All-Spin reversed).
    allspin: bool,
    gravity: bool,
    /// The reversed mod (TETR.IO `zenith_mods[0]` when it `includes("_reversed")`).
    reversed: Option<ZenithMod>,
    altitude: f64,
    bonus: f64,
    floor: u8,
    rank: f64,
    climb: f64,
    promotion_fatigue: u32,
    rank_locked_until: i64,
    last_promote: bool,
    targeting_factor: f64,
    danger: bool,
    grace: u32,
    last_attack: u32,
    receive_multiplier: f64,
    /// Frame of the last floor change (TETR.IO `lastfloorchange`).
    last_floor_change: u32,
    /// Fatigue `gracestillmessy`: the targeting grace no longer lowers the tank messiness.
    grace_still_messy: bool,
    /// Fatigue `maxmessy`: messiness change and inner 1.
    max_messy: bool,
    phase: u16,
    windup_until: u32,
    timers: Vec<(u32, Windup)>,
    hesitated: Vec<Arrival>,
    /// Garbage rows (fatigue lines aside) at the last 15-frame check (TETR.IO `garbagerowcount`).
    garbage_rows: u32,
    /// Garbage rows cleared so far (TETR.IO `stats.garbage.cleared`).
    garbage_cleared: u32,
}

impl ZenithState {
    /// A fresh run: altitude 0, floor 0 (floor 1 is entered on the first frame), rank 1.
    // src: TETR.IO client zenith state init (`climb_pts 0, rank 1, rank_locked_until −1, promotion_fatigue 0`;
    // NOTES.md §2.9)
    pub fn new(rules: &RuleConfig) -> Self {
        ZenithState {
            expert: rules.zenith_expert(),
            volatile: rules.zenith_volatile(),
            allspin: rules.zenith_allspin(),
            gravity: rules.has_mod(ZenithMod::Gravity),
            reversed: rules.reversed().then(|| rules.mods[0]),
            altitude: 0.0,
            bonus: 0.0,
            floor: 0,
            rank: 1.0,
            climb: 0.0,
            promotion_fatigue: 0,
            rank_locked_until: -1,
            last_promote: false,
            targeting_factor: TARGETING_FACTOR,
            danger: false,
            grace: 0,
            last_attack: 0,
            receive_multiplier: rules.garbage.receive_multiplier,
            last_floor_change: 0,
            grace_still_messy: false,
            max_messy: false,
            phase: rules.garbage.phase,
            windup_until: 0,
            timers: Vec::new(),
            hesitated: Vec::new(),
            garbage_rows: 0,
            garbage_cleared: 0,
        }
    }

    /// Altitude in metres.
    pub fn altitude(&self) -> f64 {
        self.altitude
    }

    /// The least altitude the run can still end at: the present one, as a climb loses no height, except under Expert
    /// reversed, whose altitude decays to the start of its floor at the lowest (`update`).
    pub fn least_final_altitude(&self) -> f64 {
        if self.reversed == Some(ZenithMod::ExpertReversed) {
            FLOOR_DISTANCE[floor_level(self.altitude) as usize - 1]
        } else {
            self.altitude
        }
    }

    /// Altitude bonus still to be released (TETR.IO `bonusremaining`).
    pub fn bonus_remaining(&self) -> f64 {
        self.bonus
    }

    /// Current floor (0 before the first frame, then 1..=10).
    pub fn floor(&self) -> u8 {
        self.floor
    }

    /// Displayed Climb Speed: `rank + climb_points / (4·rank)`.
    pub fn rank(&self) -> f64 {
        self.rank
    }

    pub fn climb_points(&self) -> f64 {
        self.climb
    }

    pub fn promotion_fatigue(&self) -> u32 {
        self.promotion_fatigue
    }

    /// No climb-point decay before this frame (−1 initially).
    pub fn rank_locked_until(&self) -> i64 {
        self.rank_locked_until
    }

    /// Targeting factor (start 3, +1 at 3 / 5 / 7 minutes, −1.5 while in danger).
    pub fn targeting_factor(&self) -> f64 {
        self.targeting_factor
    }

    /// The stack reaches the top five visible rows (checked every 15 frames).
    pub fn danger(&self) -> bool {
        self.danger
    }

    /// Targeting grace (0..=18).
    pub fn grace(&self) -> u32 {
        self.grace
    }

    /// Receive multiplier now (the rules' value plus fatigue bumps).
    pub fn receive_multiplier(&self) -> f64 {
        self.receive_multiplier
    }

    /// Frame the active windup window ends (TETR.IO `windupwaituntil`).
    pub fn windup_until(&self) -> u32 {
        self.windup_until
    }

    /// Windup parts not yet in the pending queue, as `(frame, lines)`; deferred windups are listed at their start.
    pub fn windup_parts(&self) -> Vec<(u32, u16)> {
        let mut out = Vec::new();
        for &(at, w) in &self.timers {
            match w {
                Windup::Part(a) => out.push((at, a.amount)),
                Windup::Start(parts, n) => out.extend(parts[..n].iter().map(|a| (at, a.amount))),
            }
        }
        out
    }

    /// Windup parts not yet in the pending queue, as `(frame it enters, lines, caution / danger phase length)` in
    /// frame order; a deferred windup's parts at the frames they will enter once it starts.
    pub fn windup_arrivals(&self) -> Vec<(u32, u16, u16)> {
        let mut out = Vec::new();
        for &(at, w) in &self.timers {
            match w {
                Windup::Part(a) => out.push((at, a.amount, a.delay)),
                Windup::Start(parts, n) => out.extend(
                    parts[..n]
                        .iter()
                        .enumerate()
                        .map(|(k, a)| (part_frame(at, k), a.amount, a.delay)),
                ),
            }
        }
        out.sort_by_key(|p| p.0);
        out
    }

    /// Adds climb points (TETR.IO `GiveClimbPts`).
    pub fn give_climb_points(&mut self, x: f64) {
        self.climb += x;
    }

    /// Adds altitude to the bonus queue (TETR.IO `GiveBonus`).
    pub fn give_bonus(&mut self, m: f64) {
        self.bonus += m;
    }

    /// TETR.IO `AwardLines(lines, sent)`: a send climbs `0.25·floor(rank)` m per line; any award also gives +3 m when
    /// the player would otherwise end up 0..=2 m below the next floor; climb points `lines + 0.05` (none under All-Spin
    /// reversed from 800 m while fewer than five garbage rows were cleared).
    // src: TETR.IO client ZenithManager.AwardLines (NOTES.md §2.9; `altitude >= 800 && stats.garbage.cleared < 5
    // && "allspin_reversed" === zenith_mods[0] && (n = false)`, `GiveClimbPts((e + .05) · (n ? 1 : 0))`)
    pub fn award_lines(&mut self, lines: u32, sent: bool) {
        let mut bonus = if sent {
            0.25 * self.rank.floor() * lines as f64
        } else {
            0.0
        };
        let gap = next_floor(self.altitude) - self.altitude - bonus - self.bonus;
        if (0.0..=2.0).contains(&gap) {
            bonus += 3.0;
        }
        self.give_bonus(bonus);
        let climbs = !(self.altitude >= 800.0
            && self.garbage_cleared < 5
            && self.reversed == Some(ZenithMod::AllSpinReversed));
        if climbs {
            self.give_climb_points(lines as f64 + 0.05);
        }
    }

    /// TETR.IO `AwardKill`: 15 seconds of climb as bonus altitude (8 under Expert reversed).
    // src: TETR.IO client ZenithManager.AwardKill (`GiveBonus(e * ("expert_reversed" === zenith_mods[0] ? 8 : 15))`;
    // NOTES.md §2.9)
    pub fn award_kill(&mut self) {
        let seconds = if self.reversed == Some(ZenithMod::ExpertReversed) {
            8.0
        } else {
            15.0
        };
        self.give_bonus(0.25 * self.rank.floor() * seconds);
    }

    /// `AwardKill` for a kill the server marks `wasSnowball` (data of the `kev` IGE in the 2025-12 Snowball Board
    /// event builds): 8 seconds of climb instead of 15. The current client has neither the field nor the rule.
    // src: real replay (Quick Play, 2025-12, no mods, 9 kills, all marked `wasSnowball`): exact to its last frame with
    // 8, diverging with 7.75 or 8.5; 8 is the client's other AwardKill factor (`GiveBonus(e * ("expert_reversed" ===
    // zenith_mods[0] ? 8 : 15))`)
    pub fn award_snowball_kill(&mut self) {
        self.give_bonus(0.25 * self.rank.floor() * 8.0);
    }

    /// Awards for a lock of this seat: line clears (not Expert: `min(2, scored lines)`), then per chunk the cancelled
    /// lines (none under Expert and Volatile reversed: AwardLines(0)) and the lines sent. Counts the garbage rows
    /// cleared first.
    // src: TETR.IO client AnnounceLines (`zenith_expert || AwardLines(min(2, s), false)`), FightLines (`p && AwardLines(
    // p × n, false)`, `(zenith_expert || "volatile_reversed" === zenith_mods[0] || "duo_reversed" === …) && (n = 0)`),
    // Offence (`AwardLines(n, true)`) (NOTES.md §2.9), AnnounceDownstack (`stats.garbage.cleared += s` before
    // AnnounceLines)
    pub fn on_lock(&mut self, res: &LockResult) {
        self.garbage_cleared += res.garbage_cleared as u32;
        if res.scored_lines > 0 && !self.expert {
            self.award_lines(res.scored_lines.min(2) as u32, false);
        }
        for f in res.fights.as_slice() {
            if f.cancelled > 0 {
                let none = self.expert || self.reversed == Some(ZenithMod::VolatileReversed);
                let k = if none { 0 } else { 1 };
                self.award_lines(f.cancelled as u32 * k, false);
            }
            if f.sent > 0 {
                self.award_lines(f.sent as u32, true);
            }
        }
    }

    /// One chunk of `amount` lines from `sender` (at `sender_altitude` m when it was sent) arrives at `frame`: height
    /// multiplier, cancelling-sickness bump (capped per floor, at most 6 during a windup), halved phase from
    /// sickness 25, grace reduction (−5% per point above 8), rounding with the receive multiplier. It joins the
    /// chunks merged at the end of the frame.
    // src: TETR.IO client AddPendingGarbage zenith branch (NOTES.md §2.9)
    pub fn receive(
        &mut self,
        sender: u8,
        amount: u16,
        sender_altitude: f64,
        frame: u32,
        game: &mut Game,
    ) {
        let mut i = amount as f64 * height_multiplier(self.altitude, sender_altitude);
        let r = game.zenith().map_or(0, LockState::cancel_streak) as f64;
        let k = match (self.volatile, self.allspin) {
            (true, false) => 0.0003,
            (false, true) => 0.002,
            _ => 0.001,
        };
        let mut cap = BUMP_CAP[self.floor as usize];
        if self.windup_until >= frame {
            cap = cap.min(6.0);
        }
        if self.volatile {
            cap *= 2.0;
        }
        i = i.max((i + k * r * r).min(cap));
        let delay = if r >= 25.0 && !self.volatile {
            self.phase / 2
        } else {
            self.phase
        };
        if self.grace > 8 {
            i *= 1.0 - 0.05 * (self.grace - 8) as f64;
        }
        let n = game.round_garbage(i * self.receive_multiplier);
        if n > 0 {
            self.hesitated.push(Arrival {
                sender,
                amount: n.min(u16::MAX as i32) as u16,
                delay,
            });
        }
    }

    /// Frame `f` for this seat (after its game ran the frame): windup timers due, the chunks that arrived merged per
    /// sender, then the run's per-frame update. Nothing once the game is over.
    // src: TETR.IO client frame loop (`ExecuteWaitingFrames → … → ProcessHesitatedAttacks → … → zthm.Update`)
    pub fn frame(&mut self, f: u32, game: &mut Game) {
        if game.outcome().is_some() {
            return;
        }
        let mut k = self.timers.len();
        while k > 0 {
            k -= 1;
            if self.timers[k].0 <= f {
                match self.timers.remove(k).1 {
                    Windup::Start(parts, n) => self.explode(&parts[..n], f),
                    Windup::Part(a) => self.arrive(a, f, game),
                }
            }
        }
        // src: TETR.IO client ProcessHesitatedAttacks (chunks of one sender merged in arrival order; the merged
        // attack keeps the first chunk's options)
        let mut arrivals = std::mem::take(&mut self.hesitated);
        for i in 0..arrivals.len() {
            if arrivals[i].amount == 0 {
                continue;
            }
            let mut merged = arrivals[i];
            for a in arrivals.iter_mut().skip(i + 1) {
                if a.sender == merged.sender {
                    merged.amount = merged.amount.saturating_add(a.amount);
                    a.amount = 0;
                }
            }
            self.enqueue(merged, f, game);
        }
        arrivals.clear();
        self.hesitated = arrivals;
        self.update(f, game);
    }

    /// A merged attack: from 8 lines (16 under Volatile) it winds up, else it enters the pending queue.
    // src: TETR.IO client ProcessHesitatedAttacks → `u()` (NOTES.md §2.9)
    fn enqueue(&mut self, a: Arrival, f: u32, game: &mut Game) {
        let threshold = if self.volatile { 16 } else { 8 };
        if a.amount < threshold {
            self.arrive(a, f, game);
            return;
        }
        let (amounts, n) = windup_parts(a.amount, self.altitude, self.volatile);
        let mut parts = [a; 4];
        for (p, &amount) in parts.iter_mut().zip(&amounts) {
            p.amount = amount;
        }
        let window = 120 + 30 * n as u32;
        if self.windup_until > f {
            self.timers
                .push((self.windup_until, Windup::Start(parts, n)));
            self.windup_until += window;
        } else {
            self.explode(&parts[..n], f);
            self.windup_until = f + window;
        }
    }

    /// Part k of a windup enters `60 + 30k` frames from `f`.
    // src: TETR.IO client StartExplodeAttack `h()` (NOTES.md §2.9)
    fn explode(&mut self, parts: &[Arrival], f: u32) {
        for (k, &p) in parts.iter().enumerate() {
            self.timers.push((part_frame(f, k), Windup::Part(p)));
        }
    }

    /// An attack enters the pending queue (its travel, then its phases, start now), resets the stale piece count and
    /// grants grace (a third of the attack, rounded down, under Volatile reversed).
    // src: TETR.IO client IncomingAttack `p()` (`lastatktime = frame, stalepieces = 0, AwardHasBeenAttacked(
    // "volatile_reversed" === zenith_mods[0] ? floor(amt / 3) : amt)`)
    fn arrive(&mut self, a: Arrival, f: u32, game: &mut Game) {
        game.receive_active(a.amount, a.sender, f, a.delay);
        self.last_attack = f;
        if let Some(z) = game.zenith_mut() {
            z.stale_pieces = 0;
        }
        let amount = if self.reversed == Some(ZenithMod::VolatileReversed) {
            a.amount as u32 / 3
        } else {
            a.amount as u32
        };
        let gain = (MAX_GRACE - self.grace).min(amount);
        self.grace += gain;
    }

    /// The per-frame part of TETR.IO `ZenithManager.Update`, in its order.
    // src: TETR.IO client ZenithManager.Update (NOTES.md §2.9)
    fn update(&mut self, f: u32, game: &mut Game) {
        // Climb Speed rank machine (NOTES.md §2.9)
        let mut t = self.rank.floor() as i64;
        if f as i64 >= self.rank_locked_until {
            let m = if self.expert { 5.0 } else { 3.0 };
            self.climb -= m * (t * t + t) as f64 / 3600.0;
        }
        let (up, down) = ((4 * t) as f64, (4 * (t - 1)) as f64);
        if self.climb < 0.0 {
            if t <= 1 {
                self.climb = 0.0;
            } else {
                self.climb += down;
                self.last_promote = false;
                t -= 1;
            }
        } else if self.climb >= up {
            self.climb -= up;
            self.last_promote = true;
            self.rank_locked_until = f as i64 + 60 * (5 - self.promotion_fatigue as i64).max(1);
            self.promotion_fatigue += 1;
            t += 1;
        }
        if self.last_promote && self.climb >= (2 * (t - 1)) as f64 {
            self.promotion_fatigue = 0;
        }
        self.rank = t as f64 + self.climb / (4 * t) as f64;

        // altitude: passive climb capped below the next floor, then the bonus queue (NOTES.md §2.9)
        // src: TETR.IO client ZenithManager.Update (`"expert_reversed" === zenith_mods[0] ? altitude =
        // max(FloorDistance[a − 1], o − .05 · (a ** 2 + a + 10) / 60) : altitude += .25 · t / 60 · GetSpeedCap(o) · …`)
        let before = self.altitude;
        let floor = floor_level(before);
        let expert_reversed = self.reversed == Some(ZenithMod::ExpertReversed);
        if expert_reversed {
            let a = floor as f64;
            self.altitude =
                FLOOR_DISTANCE[floor as usize - 1].max(before - 0.05 * (a * a + a + 10.0) / 60.0);
        } else {
            self.altitude += 0.25 * t as f64 / 60.0 * speed_cap(before);
        }
        if self.bonus > 0.0 {
            if self.bonus <= 0.05 {
                self.altitude += self.bonus;
                self.bonus = 0.0;
            } else {
                let e = (0.1 * self.bonus).min(10.0);
                self.altitude += e;
                self.bonus -= e;
            }
        }
        // floor change (from the altitude before this frame's climb; NOTES.md §2.9)
        // src: TETR.IO client ZenithManager.Update (`zenith_gravity ? (S.g += GravityBumps[a], locktime =
        // GLockDelay[a]) : "gravity_reversed" === zenith_mods[0] && (S.g = 20, locktime = GRLockDelay[a])`)
        if floor != self.floor {
            if self.gravity {
                game.add_gravity(GRAVITY_BUMPS[floor as usize]);
                game.set_lock_delay(GLOCK_DELAY[floor as usize]);
            } else if self.reversed == Some(ZenithMod::GravityReversed) {
                game.set_gravity(20.0);
                game.set_lock_delay(GR_LOCK_DELAY[floor as usize]);
            }
            if floor == 1 {
                game.set_glock(240.0);
            }
            self.last_floor_change = f;
        }
        self.floor = floor;
        // src: TETR.IO client ZenithManager.Update (`lastfloorchange = e` at a floor change; `"expert_reversed" ===
        // zenith_mods[0] && e − lastfloorchange > 3600 && (receivemultiplier += .005 / 60)`)
        if expert_reversed && f - self.last_floor_change > 3600 {
            self.receive_multiplier += 0.005 / 60.0;
        }
        if let Some(z) = game.zenith_mut() {
            z.floor = floor;
        }
        if TARGETING_BUMPS.contains(&f) {
            self.targeting_factor += 1.0;
        }
        // targeting grace decay (NOTES.md §2.9)
        let decay = if expert_reversed {
            GRACE_DECAY_REV_EX
        } else {
            GRACE_DECAY
        };
        if self.grace > 0 && f as f64 >= self.last_attack as f64 + 60.0 * decay[floor as usize] {
            self.grace -= 1;
            self.last_attack = f;
        }
        // stale sickness: +5 every 1800 frames since the last sickness-reducing action (NOTES.md §2.9)
        if let Some(z) = game.zenith_mut() {
            let since = f as i64 - z.stale_frame as i64;
            if since > 0 && since % 1800 == 0 {
                z.streak += 5;
            }
        }
        // danger: the stack reaches the top five visible rows, not with Expert or a reversed mod (NOTES.md §2.9)
        // src: TETR.IO client ZenithManager.Update (`if (!(zenith_expert || zenith_mods[0].includes("_reversed")))`)
        if f.is_multiple_of(15) && !self.expert && self.reversed.is_none() {
            let b = game.board();
            let danger = b.stack_height() + 4 >= b.height();
            if danger != self.danger {
                self.danger = danger;
                self.targeting_factor += if danger { -1.5 } else { 1.5 };
            }
        }
        // targeting factor protection by garbage rows under three reversed mods
        // src: TETR.IO client ZenithManager.Update (`e % 15 == 0 && ["messy_reversed", "doublehole_reversed",
        // "allspin_reversed"].includes(zenith_mods[0])` ⇒ `e = CountGarbageLinesNoPerma(); e !== garbagerowcount &&
        // (targetingfactor += max(0, 2.5 − .5e) − max(0, 2.5 − .5 · garbagerowcount), garbagerowcount = e)`)
        if f.is_multiple_of(15)
            && matches!(
                self.reversed,
                Some(
                    ZenithMod::MessyReversed
                        | ZenithMod::DoubleHoleReversed
                        | ZenithMod::AllSpinReversed
                )
            )
        {
            let rows = game.board().garbage_rows_no_perma();
            if rows != self.garbage_rows {
                let protection = |n: u32| (2.5 - 0.5 * n as f64).max(0.0);
                self.targeting_factor += protection(rows) - protection(self.garbage_rows);
                self.garbage_rows = rows;
            }
        }
        // fatigue (NOTES.md §2.9)
        // src: TETR.IO client ZenithManager fatigue actions (`receivemultiplier += t · (zenith_volatile ?
        // "volatile_reversed" === zenith_mods[0] ? 3 : 2 : 1)`, `gracestillmessy = true`, `maxmessy = true`)
        // (the client computes the messiness before this frame's fatigue: `maxmessy` set now counts from the next
        // update; `gracestillmessy` is read by TakeAllDamage itself, so it counts at once)
        let max_messy = self.max_messy;
        let timeline: &[(u32, Fatigue)] = if expert_reversed {
            &FATIGUE_REV_EX
        } else {
            &FATIGUE
        };
        for &(at, what) in timeline {
            if at == f {
                match what {
                    Fatigue::Line => game.push_unclearable_line(f),
                    Fatigue::Receive => {
                        self.receive_multiplier += 0.25
                            * match (self.volatile, self.reversed) {
                                (true, Some(ZenithMod::VolatileReversed)) => 3.0,
                                (true, _) => 2.0,
                                _ => 1.0,
                            }
                    }
                    Fatigue::GraceStillMessy => self.grace_still_messy = true,
                    Fatigue::MaxMessy => self.max_messy = true,
                }
            }
        }
        // The garbage options: `garbage_params` at the current floor and grace, with the fatigue's `maxmessy`
        // (messiness 1) and `gracestillmessy` (the grace no longer lowers the tank messiness).
        // src: TETR.IO client ZenithManager.Update (messiness, then `maxmessy && (messiness_change = 1,
        // messiness_inner = 1)`, before the fatigue loop), TakeAllDamage (`zenith_messy || gracestillmessy || … ||
        // (d = max(0, d − .0375 · grace), h = max(0, h − .015 · grace))`)
        let grace = if self.grace_still_messy {
            0
        } else {
            self.grace
        };
        let params = params(game.rules(), self.floor, grace, max_messy);
        self.phase = params.phase;
        game.set_garbage_params(&params);
    }
}
