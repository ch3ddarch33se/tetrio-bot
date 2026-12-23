//! Rule configuration: one struct, every TETR.IO rule a field. Serde JSON with TETR.IO's own option strings.

use serde::{Deserialize, Serialize};

use crate::board::{BUFFER_ROWS, MAX_ROWS, MAX_WIDTH};
use crate::game::GARBAGE_KIND;
use crate::piece::Piece;

/// TETR.IO "increasable value": every frame after `margin` frames, value += increase / 60.
// src: triangle.js v4.2.8 engine/utils/increase/index.ts IncreaseTracker
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ramp {
    pub base: f64,
    pub increase: f64,
    pub margin: u32,
}

impl Ramp {
    pub const fn constant(base: f64) -> Self {
        Ramp {
            base,
            increase: 0.0,
            margin: 0,
        }
    }

    pub const fn new(base: f64, increase: f64, margin: u32) -> Self {
        Ramp {
            base,
            increase,
            margin,
        }
    }

    /// Closed-form value after `frame` ticks (for estimates and search; may differ from the tracker in the last bits).
    pub fn at(&self, frame: u32) -> f64 {
        self.base + frame.saturating_sub(self.margin) as f64 * self.increase / 60.0
    }
}

impl Default for Ramp {
    fn default() -> Self {
        Ramp::constant(0.0)
    }
}

/// Exact replica of TETR.IO's tracker: the value is advanced by repeated addition, so fractional
/// results round identically to the reference.
// src: triangle.js v4.2.8 engine/utils/increase/index.ts tick()
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RampTracker {
    pub value: f64,
    pub frame: u32,
}

impl RampTracker {
    pub fn new(ramp: &Ramp) -> Self {
        RampTracker {
            value: ramp.base,
            frame: 0,
        }
    }

    pub fn tick(&mut self, ramp: &Ramp) -> f64 {
        self.frame += 1;
        if self.frame > ramp.margin {
            self.value += ramp.increase / 60.0;
        }
        self.value
    }

    /// Tick until `self.frame == frame` (no-op if already there or past).
    pub fn advance_to(&mut self, ramp: &Ramp, frame: u32) -> f64 {
        while self.frame < frame {
            self.tick(ramp);
        }
        self.value
    }
}

/// Game mode (`gamemode`); solo modes are `Solo` plus an objective / levels / zen settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Versus,
    Royale,
    QuickPlay,
    Solo,
}

/// Quick Play (Zenith) mod (`zenith_mods`). Duo and Duo reversed are listed so `validate()` can reject them with a
/// clear message; they are not implemented.
// src: TETR.IO client ZenithManager `Mods` (invisible, messy, volatile, nohold, doublehole, allspin, gravity, expert,
// duo) and the `<mod>_reversed` names (NOTES.md §2.9)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZenithMod {
    Expert,
    #[serde(rename = "nohold")]
    NoHold,
    Messy,
    Gravity,
    Volatile,
    #[serde(rename = "doublehole")]
    DoubleHole,
    /// Rendering only (the arena hides the stack); no rule changes.
    Invisible,
    #[serde(rename = "allspin")]
    AllSpin,
    Duo,
    ExpertReversed,
    #[serde(rename = "nohold_reversed")]
    NoHoldReversed,
    MessyReversed,
    GravityReversed,
    VolatileReversed,
    #[serde(rename = "doublehole_reversed")]
    DoubleHoleReversed,
    InvisibleReversed,
    #[serde(rename = "allspin_reversed")]
    AllSpinReversed,
    DuoReversed,
}

impl ZenithMod {
    /// The mods this engine implements.
    pub const IMPLEMENTED: [ZenithMod; 16] = [
        ZenithMod::Expert,
        ZenithMod::NoHold,
        ZenithMod::Messy,
        ZenithMod::Gravity,
        ZenithMod::Volatile,
        ZenithMod::DoubleHole,
        ZenithMod::Invisible,
        ZenithMod::AllSpin,
        ZenithMod::InvisibleReversed,
        ZenithMod::GravityReversed,
        ZenithMod::ExpertReversed,
        ZenithMod::VolatileReversed,
        ZenithMod::NoHoldReversed,
        ZenithMod::AllSpinReversed,
        ZenithMod::MessyReversed,
        ZenithMod::DoubleHoleReversed,
    ];

    /// A reversed mod (`*_reversed`), played alone.
    pub fn is_reversed(self) -> bool {
        matches!(
            self,
            ZenithMod::ExpertReversed
                | ZenithMod::NoHoldReversed
                | ZenithMod::MessyReversed
                | ZenithMod::GravityReversed
                | ZenithMod::VolatileReversed
                | ZenithMod::DoubleHoleReversed
                | ZenithMod::InvisibleReversed
                | ZenithMod::AllSpinReversed
                | ZenithMod::DuoReversed
        )
    }
}

/// `objective_type` with `objective_count` / `objective_time`. 40L = `Lines(40)`, Blitz = `Timed { frames: 7200 }`.
// src: TETR.IO client (tetrio.js 2026-12) OptionsList objective_*, CheckObjectiveCleared (NOTES.md §2.6)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum Objective {
    #[default]
    None,
    Lines(u32),
    Timed {
        frames: u32,
    },
}

/// `levels` with startinglevel / levelspeed / levelstatic(+levelstaticspeed) / levelgbase / levelgspeed: `Game` starts
/// at `starting`, levels up by cleared lines and sets the level gravity (Blitz).
// src: TETR.IO client (tetrio.js 2026-12) OptionsList, LevelLines (NOTES.md §2.6)
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Levels {
    pub starting: u32,
    pub speed: f64,
    /// `levelstatic`: lines per level fixed at `levelstaticspeed`.
    pub fixed: Option<u32>,
    pub g_base: f64,
    pub g_speed: f64,
}

impl Default for Levels {
    // src: TETR.IO client (tetrio.js 2026-12) OptionsList (startinglevel 1, levelspeed 1, levelgbase 0.8, levelgspeed 0.007)
    fn default() -> Self {
        Levels {
            starting: 1,
            speed: 1.0,
            fixed: None,
            g_base: 0.8,
            g_speed: 0.007,
        }
    }
}

/// Zen panel gravity mode (`gravitymode`, `gravitystatic`).
// src: TETR.IO client (tetrio.js 2026-12) UpdateZenGravity (NOTES.md §2.5)
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum ZenGravity {
    Subzero,
    Off,
    #[default]
    Relaxed,
    Engaging,
    Spicy,
    Static(f64),
}

/// Zen settings: `Game` sets the zen gravity mode (`gravity`, with its lock delay) and, when `leveling` is on, turns
/// score into zen progress and levels.
// src: TETR.IO client (tetrio.js 2026-12) zen config defaults (leveling "on", gravitymode "relaxed"; NOTES.md §2.6)
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Zen {
    pub gravity: ZenGravity,
    pub leveling: bool,
}

impl Default for Zen {
    fn default() -> Self {
        Zen {
            gravity: ZenGravity::Relaxed,
            leveling: true,
        }
    }
}

// src: triangle.js v4.2.8 engine/queue/rng/index.ts BagType
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BagType {
    #[default]
    #[serde(rename = "7-bag")]
    Bag7,
    #[serde(rename = "14-bag")]
    Bag14,
    #[serde(rename = "classic")]
    Classic,
    #[serde(rename = "pairs")]
    Pairs,
    #[serde(rename = "total mayhem")]
    TotalMayhem,
    #[serde(rename = "7+1-bag")]
    Bag7Plus1,
    #[serde(rename = "7+2-bag")]
    Bag7Plus2,
    #[serde(rename = "7+x-bag")]
    Bag7PlusX,
    /// 7-bag plus cancelling-sickness extras (Quick Play).
    #[serde(rename = "zenith")]
    Zenith,
}

/// Discriminants index the generated tables in `kicks_data.rs` (same order as triangle's kick table list).
// src: triangle.js v4.2.8 engine/utils/kicks/data.ts kicks
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(u8)]
pub enum KickSet {
    #[serde(rename = "SRS")]
    Srs,
    #[default]
    #[serde(rename = "SRS+")]
    SrsPlus,
    #[serde(rename = "SRS-X")]
    SrsX,
    #[serde(rename = "TETRA-X", alias = "TETR-X")]
    TetraX,
    #[serde(rename = "NRS")]
    Nrs,
    #[serde(rename = "ARS")]
    Ars,
    #[serde(rename = "ASC")]
    Asc,
    #[serde(rename = "none")]
    None,
}

impl KickSet {
    pub const ALL: [KickSet; 8] = [
        KickSet::Srs,
        KickSet::SrsPlus,
        KickSet::SrsX,
        KickSet::TetraX,
        KickSet::Nrs,
        KickSet::Ars,
        KickSet::Asc,
        KickSet::None,
    ];
}

// src: triangle.js v4.2.8 engine/index.ts #detectSpin (Game.SpinBonuses)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SpinRule {
    #[default]
    #[serde(rename = "T-spins")]
    TSpins,
    #[serde(rename = "T-spins+")]
    TSpinsPlus,
    #[serde(rename = "all")]
    All,
    #[serde(rename = "all+")]
    AllPlus,
    #[serde(rename = "all-mini")]
    AllMini,
    #[serde(rename = "all-mini+")]
    AllMiniPlus,
    #[serde(rename = "mini-only")]
    MiniOnly,
    #[serde(rename = "handheld")]
    Handheld,
    #[serde(rename = "stupid")]
    Stupid,
    #[serde(rename = "none")]
    None,
}

impl SpinRule {
    pub const ALL: [SpinRule; 10] = [
        SpinRule::TSpins,
        SpinRule::TSpinsPlus,
        SpinRule::All,
        SpinRule::AllPlus,
        SpinRule::AllMini,
        SpinRule::AllMiniPlus,
        SpinRule::MiniOnly,
        SpinRule::Handheld,
        SpinRule::Stupid,
        SpinRule::None,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ComboTable {
    #[serde(rename = "none")]
    None,
    #[default]
    #[serde(rename = "multiplier")]
    Multiplier,
    #[serde(rename = "classic guideline")]
    ClassicGuideline,
    #[serde(rename = "modern guideline")]
    ModernGuideline,
}

/// b2bcharging with b2bcharge_at / b2bcharge_base. With charging off, `allclear_charges` still uses the engine
/// default `at` (4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct B2bCharging {
    pub at: u8,
    pub base: u8,
}

impl Default for B2bCharging {
    // src: TETR.IO client (tetrio.js 2026-12) OptionsList (b2bcharge_at 4, b2bcharge_base 0)
    fn default() -> Self {
        B2bCharging { at: 4, base: 0 }
    }
}

/// allclears with allclear_garbage / allclear_b2b / allclear_b2b_sends / allclear_b2b_dupes / allclear_charges.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AllClear {
    pub garbage: f64,
    pub b2b: u8,
    /// The B2B bonus also applies when the all clear was the only B2B reason.
    pub b2b_sends: bool,
    /// The all clear's B2B stacks with the clear's own +1.
    pub b2b_dupes: bool,
    /// An all clear raises B2B at least to the surge-charging threshold.
    pub charges: bool,
}

impl Default for AllClear {
    // src: TETR.IO client (tetrio.js 2026-12) OptionsList (allclear_garbage 10, allclear_b2b 0, allclear_b2b_sends
    // false, allclear_b2b_dupes true, allclear_charges false)
    fn default() -> Self {
        AllClear {
            garbage: 10.0,
            b2b: 0,
            b2b_sends: false,
            b2b_dupes: true,
            charges: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GarbageEntry {
    #[default]
    #[serde(rename = "instant")]
    Instant,
    #[serde(rename = "continuous")]
    Continuous,
    #[serde(rename = "delayed")]
    Delayed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GarbageBlocking {
    #[default]
    #[serde(rename = "combo blocking")]
    ComboBlocking,
    #[serde(rename = "limited blocking")]
    LimitedBlocking,
    #[serde(rename = "none")]
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TargetBonus {
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "offensive")]
    Offensive,
    #[serde(rename = "defensive")]
    Defensive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Rounding {
    #[default]
    #[serde(rename = "down")]
    Down,
    #[serde(rename = "rng")]
    Rng,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Passthrough {
    #[default]
    #[serde(rename = "zero")]
    Zero,
    #[serde(rename = "limited")]
    Limited,
    #[serde(rename = "consistent")]
    Consistent,
    #[serde(rename = "full")]
    Full,
}

/// Room-enforced handling (room_handling_*), in frames (sdf is a multiplier).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Handling {
    pub das: f64,
    pub arr: f64,
    pub sdf: f64,
}

impl Default for Handling {
    // src: TETR.IO client OptionsList room_handling_das/arr/sdf defaults (the client has no room-enforced dcd)
    fn default() -> Self {
        Handling {
            das: 10.0,
            arr: 2.0,
            sdf: 6.0,
        }
    }
}

/// Garbage options. Comments give the TETR.IO option name and, where the custom-room UI has one, its range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GarbageRules {
    /// hasgarbage
    pub enabled: bool,
    /// garbagemultiplier / garbageincrease / garbagemargin (UI 0..=100, 0..=1, 0..=100000)
    pub multiplier: Ramp,
    /// garbagecap / garbagecapincrease / garbagecapmargin (UI 1..=40, 0..=1, 0..=100000): lines that may enter per tank
    pub cap: Ramp,
    /// garbagecapmax (UI 1..=40)
    pub cap_max: f64,
    /// garbageabsolutecap (UI 0..=100, 0 = off): segments received at or beyond it are shielded
    pub absolute_cap: u16,
    /// garbageattackcap (0 = off): caps the main attack of a lock
    pub attack_cap: u16,
    /// garbagespeed (UI 1..=600): travel frames
    pub speed: u16,
    /// garbageholesize
    pub hole_size: u8,
    /// messiness_change: chance that the next segment's hole column differs. Mode `quickplay` sets it per floor
    /// (`zenith`), as it does `messiness_inner`, `messiness_center`, `favor` and `phase`: `validate` accepts only the
    /// quick-play preset's values there.
    pub messiness_change: f64,
    /// messiness_inner: chance per line that the hole column changes inside a segment (per floor in `quickplay`).
    pub messiness_inner: f64,
    pub messiness_nosame: bool,
    /// messiness_timeout (UI 0..=3600 frames, 0 = off)
    pub messiness_timeout: u32,
    /// messiness_center: hole columns drawn near the centre (per floor in `quickplay`).
    pub messiness_center: bool,
    /// Not a TETR.IO option but a client-build difference: whether a segment emptied by a cancel (FightLines) draws
    /// against `messiness_change` and rerolls the column. Current clients do (true); the build that recorded
    /// February 2025 replays does not (false: only TakeAllDamage rolls when it empties a segment).
    // src: TETR.IO client (tetrio.js 2026-12) FightLines (`e.amt || (t.impendingdamage.splice(h, 1), e.queued &&
    // m(), t.rngex.nextFloat() < t.setoptions.messiness_change && (a(), …))`); client 2024-04-28 FightLines
    // (`if (t.impendingdamage[0].amt--, !t.impendingdamage[0].amt) { t.impendingdamage.shift().queued && d() }`:
    // no draw); a Feb-2025 Tetra League replay reproduces only without the draw (NOTES.md §1
    // "Real-replay verification")
    pub cancel_reroll: bool,
    /// garbageentry
    pub entry: GarbageEntry,
    /// garbageare (UI 1..=300): frames between continuous / delayed entries
    pub entry_are: u16,
    /// garbagearebump (UI 0..=300): continuous entry hesitation after a blocking line clear
    pub are_bump: u16,
    /// garbagephase (UI 0..=1000): frames per caution / danger phase after travel (per floor in `quickplay`)
    pub phase: u16,
    /// garbagequeue: only the first pending segment progresses
    pub queue: bool,
    /// garbageblocking
    pub blocking: GarbageBlocking,
    /// garbagetargetbonus
    pub target_bonus: TargetBonus,
    /// garbagespecialbonus: +1 for quads and spins that clear garbage
    pub special_bonus: bool,
    /// roundmode
    pub rounding: Rounding,
    /// openerphase (UI 0..=1000 pieces)
    pub opener_phase: u16,
    pub passthrough: Passthrough,
    /// receivemultiplier
    pub receive_multiplier: f64,
    /// cancelmultiplier
    pub cancel_multiplier: f64,
    /// garbagefavor: column reroll weighted by stack height rank (0 = uniform; per floor in `quickplay`)
    pub favor: f64,
    /// usebombs (not implemented: validate() rejects true)
    pub bombs: bool,
}

impl Default for GarbageRules {
    // src: TETR.IO client (tetrio.js 2026-12) room preset "default" (garbagemultiplier 1 +0.008/s after 10800,
    // garbagecap 8, garbagecapmax 40, garbagespeed 20, combo blocking, zero passthrough, roundmode down,
    // openerphase 14, garbagespecialbonus 1) + OptionsList engine defaults for the rest (NOTES.md §2.8)
    fn default() -> Self {
        GarbageRules {
            enabled: true,
            multiplier: Ramp::new(1.0, 0.008, 10800),
            cap: Ramp::new(8.0, 0.0, 0),
            cap_max: 40.0,
            absolute_cap: 0,
            attack_cap: 0,
            speed: 20,
            hole_size: 1,
            messiness_change: 1.0,
            messiness_inner: 0.0,
            messiness_nosame: false,
            messiness_timeout: 0,
            messiness_center: false,
            cancel_reroll: true,
            entry: GarbageEntry::Instant,
            entry_are: 5,
            are_bump: 12,
            phase: 0,
            queue: false,
            blocking: GarbageBlocking::ComboBlocking,
            target_bonus: TargetBonus::None,
            special_bonus: true,
            rounding: Rounding::Down,
            opener_phase: 14,
            passthrough: Passthrough::Zero,
            receive_multiplier: 1.0,
            cancel_multiplier: 1.0,
            favor: 0.0,
            bombs: false,
        }
    }
}

/// Every rule of a game. Comments give the TETR.IO option name and, where the custom-room UI has one, its range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleConfig {
    pub name: String,
    /// gamemode
    pub mode: Mode,
    /// boardwidth (UI 4..=20)
    pub board_width: u8,
    /// boardheight (UI 4..=40)
    pub board_height: u8,
    /// bagtype
    pub bag: BagType,
    /// no_szo: the first piece is not S, Z or O (the first bag is rotated)
    pub no_szo: bool,
    pub kickset: KickSet,
    /// allow180
    pub allow_180: bool,
    /// allow_harddrop
    pub allow_hard_drop: bool,
    /// display_hold (also gates hold)
    pub hold: bool,
    pub infinite_hold: bool,
    /// nextcount
    pub next_count: u8,
    /// g / gincrease / gmargin (UI 0..=20, 0..=1, 0..=100000)
    pub gravity: Ramp,
    /// gravitymay20g
    pub gravity_may_20g: bool,
    /// locktime (frames)
    pub lock_delay: Ramp,
    /// lockresets
    pub lock_resets: u8,
    pub infinite_movement: bool,
    /// are (UI 0..=300)
    pub are: u16,
    /// lineclear_are (UI 0..=300)
    pub line_clear_are: u16,
    /// spinbonuses
    pub spins: SpinRule,
    /// combotable
    pub combo_table: ComboTable,
    /// b2bchaining
    pub b2b_chaining: bool,
    /// b2bcharging (+ b2bcharge_at / b2bcharge_base)
    pub b2b_charging: Option<B2bCharging>,
    /// b2bextras: the non-chaining B2B bonus is +2 for quads and spin doubles or more
    pub b2b_extras: bool,
    /// allclears (+ allclear_*)
    pub all_clear: Option<AllClear>,
    pub garbage: GarbageRules,
    pub clutch: bool,
    /// = !nolockout
    pub lockout: bool,
    /// stock (extra lives)
    pub stock: u8,
    pub infinite_stock: bool,
    /// objective_type / objective_count / objective_time: `Game` ends the game when it is met (40L lines, Blitz time)
    pub objective: Objective,
    /// levels: level progression and level gravity (`Levels`)
    pub levels: Option<Levels>,
    /// zen settings: zen progress, levels and gravity (`Zen`)
    pub zen: Option<Zen>,
    /// manual_allowed: manual targeting
    pub manual_targeting: bool,
    /// new_payback: "payback" targets everyone targeting you
    pub new_payback: bool,
    /// room-enforced handling (room_handling*); None = the player's own
    pub handling: Option<Handling>,
    /// zenith_mods (Quick Play only). Their option deltas are applied by `zenith::with_mods`.
    pub mods: Vec<ZenithMod>,
    /// map: the starting board as TETR.IO writes it, rows top to bottom filling the bottom of the board: `_` empty,
    /// `#` a garbage cell, a piece letter a cell of that piece's colour (whitespace ignored, any case). "" = empty.
    pub map: String,
}

impl RuleConfig {
    /// `zenith_<mod>` flag: Quick Play with `m` active.
    pub fn has_mod(&self, m: ZenithMod) -> bool {
        self.mode == Mode::QuickPlay && self.mods.contains(&m)
    }

    /// Quick Play with the client's `zenith_expert` flag, which the server sets for Expert and for Expert reversed.
    // src: REPLAY option diffs (expert and expert_reversed runs: `zenith_expert: true`)
    pub fn zenith_expert(&self) -> bool {
        self.has_mod(ZenithMod::Expert) || self.has_mod(ZenithMod::ExpertReversed)
    }

    /// Quick Play with a reversed mod: the client's `zenith_mods[0].includes("_reversed")`.
    pub fn reversed(&self) -> bool {
        self.mode == Mode::QuickPlay && self.mods.first().is_some_and(|m| m.is_reversed())
    }

    /// The client's `zenith_volatile` flag, which the server sets for Volatile and for Volatile reversed.
    // src: REPLAY option diffs (volatile and volatile_reversed runs: `zenith_volatile: true`)
    pub fn zenith_volatile(&self) -> bool {
        self.has_mod(ZenithMod::Volatile) || self.has_mod(ZenithMod::VolatileReversed)
    }

    /// The client's `zenith_allspin` flag, which the server sets for All-Spin and for All-Spin reversed.
    // src: REPLAY option diffs (allspin and allspin_reversed runs: `zenith_allspin: true`)
    pub fn zenith_allspin(&self) -> bool {
        self.has_mod(ZenithMod::AllSpin) || self.has_mod(ZenithMod::AllSpinReversed)
    }

    /// The client's `zenith_messy` flag, which the server sets for Messy and for Messy reversed.
    // src: REPLAY option diffs (messy and messy_reversed runs: `zenith_messy: true`)
    pub fn zenith_messy(&self) -> bool {
        self.has_mod(ZenithMod::Messy) || self.has_mod(ZenithMod::MessyReversed)
    }

    /// The starting board of `map`, bottom row first, as cell kinds (0 empty, piece + 1, `GARBAGE_KIND`), or why the
    /// engine refuses the map.
    // src: TETR.IO client LoadMap (`n = n.replace(/[\s\n\r]/g, "").toLowerCase()`, `split("?")`: board ? queue ?
    // hold; `n.length % W != 0 ⇒ return`; `a = T − n.length / W`, cell s on row `a + floor(s / W)`; `"_" ⇒ null,
    // "#" ⇒ "gb", "@" ⇒ "gbd"`, any other character is a cell of that colour; a map taller than the board throws
    // and the catch empties the board)
    pub fn map_rows(&self) -> Result<Vec<[u8; MAX_WIDTH]>, String> {
        let cells: Vec<char> = self
            .map
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let w = self.board_width.max(1) as usize;
        if cells.contains(&'?') {
            return Err(
                "map: the queue and hold parts (\"?\") are not supported (allowed: the board part only)"
                    .to_string(),
            );
        }
        if !cells.len().is_multiple_of(w) {
            return Err(format!(
                "map: {} cells is not a multiple of the board width {w} (the client ignores such a map)",
                cells.len()
            ));
        }
        let rows = cells.len() / w;
        let total = self.board_height as usize + BUFFER_ROWS;
        if rows > total {
            return Err(format!(
                "map: {rows} rows do not fit the board (allowed: up to {total})"
            ));
        }
        let mut out = vec![[0u8; MAX_WIDTH]; rows];
        for (i, &c) in cells.iter().enumerate() {
            out[rows - 1 - i / w][i % w] = match c {
                '_' => 0,
                '#' => GARBAGE_KIND,
                '@' => {
                    return Err(
                        "map: '@' (a perma garbage cell) is not supported (allowed: _, #, z l o s i j t)"
                            .to_string(),
                    )
                }
                // (a map cell is a colour: the I5 has the I's, so '5' is no cell)
                c => match Piece::from_char(c).filter(|&p| p != Piece::I5) {
                    Some(p) => p as u8 + 1,
                    None => {
                        return Err(format!(
                            "map: '{c}' is not a map cell (allowed: _, #, z l o s i j t)"
                        ))
                    }
                },
            };
        }
        Ok(out)
    }
}

impl Default for RuleConfig {
    /// TETR.IO custom-room defaults (Season-2 style room preset "default").
    // src: TETR.IO client (tetrio.js 2026-12) room preset "default" + the values the server adds in custom rooms
    // (b2bcharge_base 3, allclear_b2b_sends true, allclear_b2b_dupes false; NOTES.md §2.3) + OptionsList engine
    // defaults for everything the preset does not set (NOTES.md §2.8)
    fn default() -> Self {
        RuleConfig {
            name: "custom".to_string(),
            mode: Mode::Versus,
            board_width: 10,
            board_height: 20,
            bag: BagType::Bag7,
            no_szo: false,
            kickset: KickSet::SrsPlus,
            allow_180: true,
            allow_hard_drop: true,
            hold: true,
            infinite_hold: false,
            next_count: 5,
            gravity: Ramp::new(0.02, 0.0025, 3600),
            gravity_may_20g: true,
            lock_delay: Ramp::constant(30.0),
            lock_resets: 15,
            infinite_movement: false,
            are: 0,
            line_clear_are: 0,
            spins: SpinRule::AllMiniPlus,
            combo_table: ComboTable::Multiplier,
            b2b_chaining: false,
            b2b_charging: Some(B2bCharging { at: 4, base: 3 }),
            b2b_extras: false,
            all_clear: Some(AllClear {
                garbage: 5.0,
                b2b: 1,
                b2b_sends: true,
                b2b_dupes: false,
                charges: false,
            }),
            garbage: GarbageRules::default(),
            clutch: true,
            lockout: false,
            stock: 0,
            infinite_stock: false,
            objective: Objective::None,
            levels: None,
            zen: None,
            manual_targeting: false,
            new_payback: false,
            handling: None,
            mods: Vec::new(),
            map: String::new(),
        }
    }
}

/// Collects validation messages of the form `<field path>: <value> <reason> (allowed: <range>)`.
struct Problems(Vec<String>);

impl Problems {
    fn range<T: PartialOrd + std::fmt::Display>(&mut self, field: &str, v: T, lo: T, hi: T) {
        if !(v >= lo && v <= hi) {
            self.0.push(format!(
                "{field}: {v} is out of range (allowed: {lo}..={hi})"
            ));
        }
    }

    fn finite_min(&mut self, field: &str, v: f64, lo: f64) {
        if !v.is_finite() || v < lo {
            self.0.push(format!(
                "{field}: {v} is invalid (allowed: a finite number >= {lo})"
            ));
        }
    }

    fn finite(&mut self, field: &str, v: f64) {
        if !v.is_finite() {
            self.0.push(format!(
                "{field}: {v} is invalid (allowed: a finite number)"
            ));
        }
    }

    fn whole(&mut self, field: &str, v: f64) {
        if !v.is_finite() || v < 0.0 || v.fract() != 0.0 {
            self.0.push(format!(
                "{field}: {v} is invalid (allowed: a whole number >= 0)"
            ));
        }
    }

    /// `increase` must be >= 0 unless `may_fall` (a falling ramp would leave `lo` behind: negative gravity stalls
    /// the piece, a negative multiplier or cap means nothing).
    fn ramp(&mut self, field: &str, r: &Ramp, lo: f64, may_fall: bool) {
        self.finite_min(&format!("{field}.base"), r.base, lo);
        if may_fall {
            self.finite(&format!("{field}.increase"), r.increase);
        } else {
            self.finite_min(&format!("{field}.increase"), r.increase, 0.0);
        }
    }
}

impl RuleConfig {
    /// Returns every problem as a human-readable message naming the field, the reason and the allowed range.
    /// Limits are the client's engine clamps and our structural limits; the narrower custom-room UI ranges are
    /// documented on the fields but not enforced (several official presets exceed them). Exception: the gravity,
    /// garbage multiplier and garbage cap increases must be >= 0 (the UI's minimum; the client has no clamp, and a
    /// falling ramp eventually goes below every valid value).
    // src: TETR.IO client (tetrio.js 2026-12) OptionsList min/max/integer (NOTES.md §2.8); MAX_WIDTH / MAX_ROWS (bitboard)
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut p = Problems(Vec::new());
        p.range("board_width", self.board_width as usize, 4, MAX_WIDTH);
        p.range(
            "board_height",
            self.board_height as usize,
            1,
            MAX_ROWS - BUFFER_ROWS,
        );
        p.range("next_count", self.next_count, 1, 6);
        p.ramp("gravity", &self.gravity, 0.0, false);
        // lock_delay may fall: `Game::lock_delay` clamps it at 1 (engine extension, NOTES.md §2.1)
        p.ramp("lock_delay", &self.lock_delay, 1.0, true);
        p.range("lock_resets", self.lock_resets, 0, 30);
        p.range("stock", self.stock, 0, 10);
        if let Some(c) = &self.b2b_charging {
            p.range("b2b_charging.at", c.at, 0, 10);
            p.range("b2b_charging.base", c.base, 0, 10);
        }
        if let Some(a) = &self.all_clear {
            p.whole("all_clear.garbage", a.garbage);
        }
        match self.objective {
            Objective::Lines(n) => p.range("objective.lines", n, 1, u32::MAX),
            Objective::Timed { frames } => p.range("objective.timed.frames", frames, 1, u32::MAX),
            Objective::None => {}
        }
        if let Some(l) = &self.levels {
            p.range("levels.starting", l.starting, 1, u32::MAX);
            p.finite_min("levels.speed", l.speed, f64::MIN_POSITIVE);
            if let Some(n) = l.fixed {
                p.range("levels.fixed", n, 1, u32::MAX);
            }
            p.finite("levels.g_base", l.g_base);
            p.finite("levels.g_speed", l.g_speed);
        }
        if let Some(Zen {
            gravity: ZenGravity::Static(g),
            ..
        }) = self.zen
        {
            p.finite_min("zen.gravity.static", g, 0.0);
        }
        let g = &self.garbage;
        p.ramp("garbage.multiplier", &g.multiplier, 0.0, false);
        p.ramp("garbage.cap", &g.cap, 0.0, false);
        p.finite_min("garbage.cap_max", g.cap_max, 0.0);
        p.range("garbage.speed", g.speed, 1, u16::MAX);
        p.range("garbage.entry_are", g.entry_are, 1, u16::MAX);
        p.range("garbage.hole_size", g.hole_size, 1, self.board_width.max(1));
        p.range("garbage.messiness_change", g.messiness_change, 0.0, 1.0);
        p.range("garbage.messiness_inner", g.messiness_inner, 0.0, 1.0);
        p.finite_min("garbage.receive_multiplier", g.receive_multiplier, 0.0);
        p.finite_min("garbage.cancel_multiplier", g.cancel_multiplier, 0.0);
        p.finite("garbage.favor", g.favor);
        if g.bombs {
            p.0.push(
                "garbage.bombs: true is not supported (allowed: false; bombs are not implemented)"
                    .to_string(),
            );
        }
        if let Some(h) = &self.handling {
            p.finite_min("handling.das", h.das, 0.0);
            p.finite_min("handling.arr", h.arr, 0.0);
            p.finite_min("handling.sdf", h.sdf, 1.0);
        }
        if !self.mods.is_empty() && self.mode != Mode::QuickPlay {
            p.0.push("mods: only allowed with mode \"quickplay\"".to_string());
        }
        // The zenith bag's extras and its I5 follow the cancelling sickness (`cancelstreak`), which the client grows
        // in every mode and the engine tracks only in Quick Play (`zenith::LockState`).
        // src: TETR.IO client PopulateBag case "zenith" (`o = t.cancelstreak`), FightLines (`t.cancelstreak += p`,
        // not gated by zenith)
        if self.bag == BagType::Zenith && self.mode != Mode::QuickPlay {
            p.0.push(
                "bag: \"zenith\" is only allowed with mode \"quickplay\" (the engine tracks the cancelling sickness \
                 that drives its extras and its I5 only in Quick Play)"
                    .to_string(),
            );
        }
        for (i, m) in self.mods.iter().enumerate() {
            if self.mods[..i].contains(m) {
                p.0.push(format!(
                    "mods[{i}]: {m:?} is listed twice (allowed: each mod once)"
                ));
            } else if !ZenithMod::IMPLEMENTED.contains(m) {
                p.0.push(format!(
                    "mods[{i}]: {m:?} is not supported (allowed: every mod but duo and duo_reversed; Duo, which \
                     pairs two players, is not implemented)"
                ));
            } else if m.is_reversed() && self.mods.len() > 1 {
                p.0.push(format!(
                    "mods[{i}]: {m:?} is played alone (allowed: a reversed mod as the only mod)"
                ));
            }
        }
        if let Err(e) = self.map_rows() {
            p.0.push(e);
        }
        // The Zenith receive pipeline runs when an attack's travel ends (`versus::Match`), which is "full" delivery.
        if self.mode == Mode::QuickPlay && g.passthrough != Passthrough::Full {
            p.0.push(
                "garbage.passthrough: mode \"quickplay\" requires \"full\" (Zenith attacks are delivered at the \
                 end of their travel)"
                    .to_string(),
            );
        }
        // Quick Play sets these per floor every frame (`zenith::ZenithState::update` → `GarbageQueue::set_params`),
        // so another value would be ignored: only the quick-play preset's values are accepted.
        // src: TETR.IO client ZenithManager.Update (messiness_change / messiness_inner / messiness_center /
        // garbagefavor / garbagephase recomputed from the floor and the mods)
        if self.mode == Mode::QuickPlay {
            let qp = crate::presets::preset("quick-play")
                .expect("the quick-play preset")
                .garbage;
            for (name, given, allowed) in [
                ("messiness_change", g.messiness_change, qp.messiness_change),
                ("messiness_inner", g.messiness_inner, qp.messiness_inner),
                (
                    "messiness_center",
                    g.messiness_center as u8 as f64,
                    qp.messiness_center as u8 as f64,
                ),
                ("favor", g.favor, qp.favor),
                ("phase", g.phase as f64, qp.phase as f64),
            ] {
                if given != allowed {
                    let show = |v: f64| match name {
                        "messiness_center" => (v != 0.0).to_string(),
                        _ => v.to_string(),
                    };
                    p.0.push(format!(
                        "garbage.{name}: mode \"quickplay\" sets it per floor, {} is ignored (allowed: {}, the \
                         quick-play preset's value)",
                        show(given),
                        show(allowed)
                    ));
                }
            }
        }
        if p.0.is_empty() {
            Ok(())
        } else {
            Err(p.0)
        }
    }
}
