//! Attack calculation: the damage table and the B2B / combo / surge / all-clear bookkeeping of a lock.
//! Pure and allocation-free; shared by `Game` and the bot's search.

use crate::config::{
    B2bCharging, ComboTable, GarbageBlocking, Mode, RuleConfig, SpinRule, TargetBonus, ZenithMod,
};
use crate::piece::{Piece, Spin};

/// B2B and combo counters; both start at −1 (no chain). The client's `btb` is `b2b + 1`, its `combo` is `combo + 1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ComboState {
    pub b2b: i16,
    pub combo: i16,
    /// Double Hole reversed: the last clear that sent anything cleared garbage rows (TETR.IO `zenith.blighted`).
    pub blighted: bool,
}

impl Default for ComboState {
    fn default() -> Self {
        ComboState {
            b2b: -1,
            combo: -1,
            blighted: false,
        }
    }
}

/// What a lock cleared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Clear {
    pub piece: Piece,
    pub lines: u8,
    pub spin: Spin,
    pub pc: bool,
    pub garbage_cleared: u8,
}

/// Most chunks one lock dispatches: 3 surge parts + the main attack + the all clear.
pub const MAX_EVENTS: usize = 5;

/// Fixed-capacity list of line amounts, in send order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EventList {
    buf: [u16; MAX_EVENTS],
    len: u8,
}

impl EventList {
    pub fn push(&mut self, v: u16) {
        self.buf[self.len as usize] = v;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[u16] {
        &self.buf[..self.len as usize]
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn total(&self) -> u32 {
        self.as_slice().iter().map(|&v| v as u32).sum()
    }
}

/// Which part of a lock's attack a chunk is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChunkKind {
    /// One of the three parts of a released B2B charge.
    Surge,
    #[default]
    Main,
    AllClear,
}

/// One outgoing chunk: each goes through its own cancel (or plain send under blocking "none").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Chunk {
    pub kind: ChunkKind,
    pub amount: u16,
}

/// Fixed-capacity list of chunks in dispatch order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChunkList {
    buf: [Chunk; MAX_EVENTS],
    len: u8,
}

impl ChunkList {
    fn push(&mut self, c: Chunk) {
        self.buf[self.len as usize] = c;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[Chunk] {
        &self.buf[..self.len as usize]
    }

    /// Sum of all chunk amounts.
    pub fn total(&self) -> u32 {
        self.as_slice().iter().map(|c| c.amount as u32).sum()
    }

    /// The non-zero amounts in order.
    pub fn amounts(&self) -> EventList {
        let mut out = EventList::default();
        for c in self.as_slice().iter().filter(|c| c.amount > 0) {
            out.push(c.amount);
        }
        out
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AttackEvents {
    /// Chunks in dispatch order: surge parts (non-zero only), the main attack (present when the lock cleared
    /// lines or attacks, possibly 0: a 0-line fight can still spend cancel-only budgets), the all clear.
    pub chunks: ChunkList,
    /// Total surge released (before the 3-way split), 0 if none.
    pub surge: u16,
    /// Old B2B value when this lock broke a chain of B2B >= 0.
    pub b2b_broken_from: Option<i16>,
    /// "combo blocking" and the lock cleared lines or attacked: no garbage enters on this lock.
    pub blocks_entry: bool,
}

/// Receives a lock's chunks in the client's order and rounds attack values (TETR.IO `AutoRound`, which draws from
/// the garbage RNG under "rng" rounding, interleaved with the cancels of earlier chunks).
pub trait AttackSink {
    fn round(&mut self, x: f64) -> u16;
    /// One chunk; `garbage_bonus` is the stored defensive target bonus in effect for it.
    fn dispatch(&mut self, _chunk: Chunk, _garbage_bonus: f64) {}
}

/// A rounding closure is a sink that ignores the dispatches.
impl<F: FnMut(f64) -> u16> AttackSink for F {
    fn round(&mut self, x: f64) -> u16 {
        self(x)
    }
}

/// fdlibm `log1p` (s_log1p.c), the classic implementation of V8's `Math.log1p`. Ported so the attack values are
/// identical on every platform (the platform libm may differ in the last ulp) and bit-identical to current V8 on
/// every input the attack formula uses in practice (see the unit test).
fn log1p(x: f64) -> f64 {
    // fdlibm's constants, given by their bit patterns.
    let ln2_hi = f64::from_bits(0x3fe6_2e42_fee0_0000);
    let ln2_lo = f64::from_bits(0x3dea_39ef_3579_3c76);
    let lp = [
        0x3FE5_5555_5555_5593,
        0x3FD9_9999_9997_FA04,
        0x3FD2_4924_9422_9359,
        0x3FCC_71C5_1D8E_78AF,
        0x3FC7_4664_96CB_03DE,
        0x3FC3_9A09_D078_C69F,
        0x3FC2_F112_DF3E_5244,
    ]
    .map(f64::from_bits);
    debug_assert!(x.is_finite() && x >= 0.0, "log1p domain: {x}");
    let hi = |v: f64| (v.to_bits() >> 32) as u32;
    let with_hi = |v: f64, h: u32| f64::from_bits((h as u64) << 32 | (v.to_bits() & 0xffff_ffff));
    let hx = hi(x);
    let mut k: i32 = 1;
    let (mut f, mut c, mut hu) = (0.0, 0.0, 0u32);
    if hx < 0x3FDA_827A {
        // 0 <= x < 0.41422
        if hx < 0x3e20_0000 {
            // x < 2^-29
            return if hx < 0x3c90_0000 { x } else { x - x * x * 0.5 };
        }
        k = 0;
        f = x;
        hu = 1;
    }
    if k != 0 {
        let mut u;
        if hx < 0x4340_0000 {
            u = 1.0 + x;
            hu = hi(u);
            k = (hu >> 20) as i32 - 1023;
            c = if k > 0 { 1.0 - (u - x) } else { x - (u - 1.0) };
            c /= u;
        } else {
            u = x;
            hu = hi(u);
            k = (hu >> 20) as i32 - 1023;
            c = 0.0;
        }
        hu &= 0x000f_ffff;
        if hu < 0x6a09e {
            u = with_hi(u, hu | 0x3ff0_0000);
        } else {
            k += 1;
            u = with_hi(u, hu | 0x3fe0_0000);
            hu = (0x0010_0000 - hu) >> 2;
        }
        f = u - 1.0;
    }
    let kf = k as f64;
    let hfsq = 0.5 * f * f;
    if hu == 0 {
        if f == 0.0 {
            return if k == 0 {
                0.0
            } else {
                c += kf * ln2_lo;
                kf * ln2_hi + c
            };
        }
        let r = hfsq * (1.0 - (2.0 / 3.0) * f);
        return if k == 0 {
            f - r
        } else {
            kf * ln2_hi - ((r - (kf * ln2_lo + c)) - f)
        };
    }
    let s = f / (2.0 + f);
    let z = s * s;
    let r = z
        * (lp[0] + z * (lp[1] + z * (lp[2] + z * (lp[3] + z * (lp[4] + z * (lp[5] + z * lp[6]))))));
    if k == 0 {
        f - (hfsq - s * (hfsq + r))
    } else {
        kf * ln2_hi - ((hfsq - (s * (hfsq + r) + (kf * ln2_lo + c))) - f)
    }
}

/// Attack of one clear before the multiplier, and the target bonus `e` ("defensive": returned, not added).
/// `b2b` = the B2B level the bonus is computed for (client `btb − 1`, 0 = no bonus); `combo` = our combo counter
/// after this lock, clamped at 0; `enemies` = number of players targeting the attacker.
// src: TETR.IO client (tetrio.js 2026-12) AnnounceLines (`constants.garbage`, B2B, combo and target bonus steps;
// NOTES.md §2.3: mini quad 4, minis with 5+ lines use the spin value) — triangle.js v4.2.8 garbageCalcV2 otherwise
pub fn base_attack(
    rules: &RuleConfig,
    lines: u8,
    spin: Spin,
    piece: Piece,
    b2b: u32,
    combo: u32,
    enemies: u8,
) -> (f64, f64) {
    let n = lines as f64;
    let mut g: f64 = match (lines, spin) {
        (0, _) => 0.0,
        // single, double, triple, quad; the mini values are the same (TSPIN_MINI_* = 0, 1, 2, 4)
        (1..=4, Spin::None | Spin::Mini) => [0.0, 1.0, 2.0, 4.0][lines as usize - 1],
        (1..=4, Spin::Full) => [2.0, 4.0, 6.0, 10.0][lines as usize - 1],
        // penta 5 (+1 per extra line); spin penta 12 (+2 per extra line), minis included
        (_, Spin::None) => 5.0 + (n - 5.0),
        (_, _) => 12.0 + 2.0 * (n - 5.0),
    };
    // Quick Play (not Expert): a non-spin single that does not continue a combo (client combo 1) sends 1 more.
    // src: TETR.IO client AnnounceLines case 1 (`zenith && !zenith_expert && !reversed mod && 1 === stats.combo ⇒
    // h++`; NOTES.md §2.9)
    if lines == 1
        && spin == Spin::None
        && combo == 0
        && rules.combo_table != ComboTable::None
        && rules.mode == Mode::QuickPlay
        && !rules.has_mod(ZenithMod::Expert)
        && !rules.reversed()
    {
        g += 1.0;
    }
    if spin != Spin::None && rules.spins == SpinRule::Handheld && piece != Piece::T {
        g /= 2.0;
    }
    // (the client's `(lines || a) && btb > 1`: a B2B increment without lines only exists under All-Spin reversed,
    // see `resolve`)
    if lines > 0 && b2b > 0 {
        g += b2b_bonus(rules, lines, spin, b2b);
    }
    if combo > 0 {
        let table: &[f64] = match rules.combo_table {
            ComboTable::Multiplier => {
                g *= 1.0 + 0.25 * combo as f64;
                if combo > 1 {
                    g = log1p(combo as f64 * 1.25).max(g);
                }
                &[0.0]
            }
            ComboTable::None => &[0.0],
            ComboTable::ClassicGuideline => &[0., 1., 1., 2., 2., 3., 3., 4., 4., 4., 5.],
            ComboTable::ModernGuideline => &[0., 1., 1., 2., 2., 2., 3., 3., 3., 3., 3., 3., 4.],
        };
        g += table[(combo as usize - 1).min(table.len() - 1)];
    }
    let mut defensive = 0.0;
    if lines > 0 && rules.garbage.target_bonus != TargetBonus::None {
        let bonus = match enemies {
            0 | 1 => 0.0,
            2 => 1.0,
            3 => 3.0,
            4 => 5.0,
            5 => 7.0,
            _ => 9.0,
        };
        // src: TETR.IO client AnnounceLines (`"offensive" === garbagetargetbonus ? h += e : garbagebonus = e × mult`)
        if rules.garbage.target_bonus == TargetBonus::Offensive {
            g += bonus;
        } else {
            defensive = bonus;
        }
    }
    (g, defensive)
}

/// The B2B bonus at B2B level `b2b` (client `btb − 1`, > 0).
// src: TETR.IO client AnnounceLines (`b2bchaining` ⇒ BACKTOBACK_BONUS × (floor(1 + log1p((btb − 1) × .8)) + …), else
// BACKTOBACK_BONUS × (`b2bextras && (4 === s || s >= 2 && r)` ? 2 : 1))
fn b2b_bonus(rules: &RuleConfig, lines: u8, spin: Spin, b2b: u32) -> f64 {
    if rules.b2b_chaining {
        let l = log1p(b2b as f64 * 0.8);
        (1.0 + l).floor() + if b2b == 1 { 0.0 } else { (1.0 + l % 1.0) / 3.0 }
    } else if rules.b2b_extras && (lines == 4 || (lines >= 2 && spin != Spin::None)) {
        2.0
    } else {
        1.0
    }
}

fn js_round(x: f64) -> f64 {
    // JS Math.round: halves round toward +infinity.
    (x + 0.5).floor()
}

/// One lock's B2B / combo update and attack, dispatching each chunk to `sink` in the client's order (surge parts,
/// main attack, all clear). `garbage_bonus` is the stored defensive target bonus: a line clear under "defensive"
/// replaces it (after the surge parts, before the main attack). `multiplier` = garbage multiplier at the lock.
/// `clear.lines` is the scored line count (`LockResult::scored_lines`). All-Spin reversed: a line-less spin with
/// the B2B above `b2bcharge_at` charges it (and earns the B2B bonus), and a spin with the B2B (after the lock) above
/// it sends one more line. Double Hole reversed: no B2B increment; a clear of garbage rows blights (`st.blighted`), a
/// blighted clear sends 1.75 times as much, a clear without garbage rows lifts the blight with one more line, any other
/// clear sends nothing.
// src: TETR.IO client (tetrio.js 2026-12) ClearLines → AnnounceLines → AnnounceClear (NOTES.md §2.3); AnnounceLines
// (`"allspin_reversed" === zenith_mods[0]` ⇒ `!s && c && btb > b2bcharge_at && a++` before the B2B update, `(s ||
// a) && btb > 1` ⇒ B2B bonus, `c && btb − 1 > b2bcharge_at && _++` after the attack cap; `"doublehole_reversed" ===
// zenith_mods[0]` ⇒ `a = 0` before the B2B update and, after the attack cap, `blighted && (_ = AutoRound(1.75 · _))`,
// `o ? blighted = true : blighted && s ? (blighted = false, _++) : _ = 0`, `o` = garbage rows cleared)
pub fn resolve(
    rules: &RuleConfig,
    st: &mut ComboState,
    garbage_bonus: &mut f64,
    clear: &Clear,
    multiplier: f64,
    enemies: u8,
    sink: &mut dyn AttackSink,
) -> AttackEvents {
    let mut out = AttackEvents::default();
    let emit = |out: &mut AttackEvents, sink: &mut dyn AttackSink, kind, amount, bonus| {
        let chunk = Chunk { kind, amount };
        out.chunks.push(chunk);
        sink.dispatch(chunk, bonus);
    };
    let lines = clear.lines;
    let is_spin = clear.spin != Spin::None;
    let all_clear = rules.all_clear.filter(|_| clear.pc);
    let ac_b2b = all_clear.map_or(0, |a| a.b2b as i32);
    let warlock = rules.has_mod(ZenithMod::AllSpinReversed);
    let damnation = rules.has_mod(ZenithMod::DoubleHoleReversed);
    let charge_at = rules.b2b_charging.unwrap_or_default().at as i32;
    // B2B increment `a`
    let old_btb = st.b2b as i32 + 1;
    let mut a = ac_b2b;
    if warlock && lines == 0 && is_spin && old_btb > charge_at {
        a += 1;
    }
    if lines > 0 {
        // NOTES.md §2.3: no combo with combotable "none"
        if rules.combo_table != ComboTable::None {
            st.combo += 1;
        }
        if lines >= 4 || is_spin {
            a += 1;
        }
        if let Some(ac) = all_clear {
            if !ac.b2b_dupes {
                a = ac_b2b.max(a - ac_b2b);
            }
            if ac.charges {
                // (with charging off the engine default `b2bcharge_at` applies)
                a = a.max(charge_at + 1 - old_btb);
            }
        }
    } else {
        st.combo = -1;
    }
    if damnation {
        a = 0;
    }
    let mut btb = old_btb;
    if a > 0 {
        btb += a;
    } else if lines > 0 {
        if let Some(B2bCharging { at, base }) = rules.b2b_charging {
            if btb > at as i32 {
                let n = ((btb - at as i32 + base as i32) as f64 * multiplier).floor();
                let third = js_round(n / 3.0);
                out.surge = n as u16;
                for part in [third, third, n - 2.0 * third] {
                    if part > 0.0 {
                        emit(
                            &mut out,
                            sink,
                            ChunkKind::Surge,
                            part as u16,
                            *garbage_bonus,
                        );
                    }
                }
            }
        }
        if old_btb > 0 {
            out.b2b_broken_from = Some(st.b2b);
        }
        btb = 0;
    }
    st.b2b = (btb - 1) as i16;

    // `allclear_b2b_sends || !(isAC && a === allclear_b2b)`
    let sends = all_clear.is_none_or(|ac| ac.b2b_sends || a != ac_b2b);
    let b2b_level = if sends && btb > 1 && (lines > 0 || a > 0) {
        btb - 1
    } else {
        0
    };
    let (mut h, e) = base_attack(
        rules,
        lines,
        clear.spin,
        clear.piece,
        b2b_level as u32,
        st.combo.max(0) as u32,
        enemies,
    );
    if lines == 0 && b2b_level > 0 {
        h += b2b_bonus(rules, lines, clear.spin, b2b_level as u32);
    }
    if lines > 0 && rules.garbage.target_bonus == TargetBonus::Defensive {
        *garbage_bonus = e * multiplier;
    }
    // NOTES.md §2.3: special bonus after rounding; attack cap on the main attack only
    let mut main = sink.round(h * multiplier) as u32;
    if rules.garbage.special_bonus && clear.garbage_cleared > 0 && (lines == 4 || is_spin) {
        main += 1;
    }
    if rules.garbage.attack_cap > 0 {
        main = main.min(rules.garbage.attack_cap as u32);
    }
    if damnation {
        if st.blighted {
            main = sink.round(1.75 * main as f64) as u32;
        }
        if clear.garbage_cleared > 0 {
            st.blighted = true;
        } else if st.blighted && lines > 0 {
            st.blighted = false;
            main += 1;
        } else {
            main = 0;
        }
    }
    if warlock && is_spin && btb - 1 > charge_at {
        main += 1;
    }
    let fights = lines > 0 || main > 0;
    if fights {
        emit(&mut out, sink, ChunkKind::Main, main as u16, *garbage_bonus);
    }
    out.blocks_entry = fights && rules.garbage.blocking == GarbageBlocking::ComboBlocking;
    if let Some(ac) = all_clear {
        let v = sink.round(ac.garbage * multiplier);
        emit(&mut out, sink, ChunkKind::AllClear, v, *garbage_bonus);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    fn parse(v: &[(String, String)]) -> Vec<(f64, u64)> {
        v.iter()
            .map(|(x, y)| {
                let x = f64::from_bits(u64::from_str_radix(x, 16).unwrap());
                (x, u64::from_str_radix(y, 16).unwrap())
            })
            .collect()
    }

    /// Against V8's Math.log1p (node 26; fixture = hex bits of x and log1p(x)): bit-exact on the attack-formula
    /// domain (b2b 1..=1000 times 0.8, combo 1..=139 times 1.25), within one ulp elsewhere (modern V8 is
    /// correctly rounded, fdlibm is not always).
    #[test]
    fn log1p_matches_v8() {
        let data: BTreeMap<String, Vec<(String, String)>> =
            serde_json::from_str(include_str!("../tests/fixtures/log1p_v8.json")).unwrap();
        let exact = parse(&data["exact"]);
        assert_eq!(exact.len(), 1139);
        for (x, y) in exact {
            assert_eq!(super::log1p(x).to_bits(), y, "log1p({x})");
        }
        for (x, y) in parse(&data["near"]) {
            assert!(super::log1p(x).to_bits().abs_diff(y) <= 1, "log1p({x})");
        }
    }
}
