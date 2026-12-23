//! Solo-mode arithmetic: score per lock, Blitz-style levels and their gravity, Zen progress and gravity, and the
//! aggregate statistics. Pure functions; `Game` applies them (NOTES.md §2.3).
// src: TETR.IO client (tetrio.js 2026-12) constants.scoring, AnnounceLines / AnnounceClear (score), LevelLines,
// zen manager (ScoreToZenProgress, UpdateZenGravity), Export (aggregatestats)

use crate::attack::{Clear, ComboState};
use crate::config::{AllClear, Levels, ZenGravity};
use crate::piece::Spin;

/// Points per row of soft drop and of hard drop (not multiplied by the level).
// src: TETR.IO client constants.scoring SOFTDROP 1, HARDDROP 2 (NOTES.md §2.3)
pub const SOFT_DROP: u64 = 1;
pub const HARD_DROP: u64 = 2;

/// All-clear points before the level multiplier.
// src: TETR.IO client constants.scoring ALL_CLEAR 3500, AnnounceClear (`score += ALL_CLEAR × level`,
// NOTES.md §2.3)
pub const ALL_CLEAR: u64 = 3500;

/// Points of one lock before the level multiplier: the clear table (mini first, then spin, then plain), × 1.5 for
/// back-to-back, + 50 per combo step. `before` / `after` are the counters around the lock; the B2B increment `a`
/// is `after.b2b − before.b2b` when the chain grew (a lock that does not grow it has `a = 0`).
// src: TETR.IO client AnnounceLines (`switch(s)` over constants.scoring with `l` = IsSpinMini before `r` = IsSpin;
// case 5 and above only test `r`; `u = allclear_b2b_sends || !(allclear_b2b === a && i)`;
// `(s || a) && btb > 1 && u ⇒ d *= BACKTOBACK_MULTIPLIER`; `combo > 1 ⇒ d += COMBO × (combo − 1)`) (NOTES.md §2.3)
pub fn lock_points(
    all_clear: Option<&AllClear>,
    clear: &Clear,
    before: ComboState,
    after: ComboState,
) -> u64 {
    let n = clear.lines as u64;
    let mut d: f64 = match (clear.lines, clear.spin) {
        (0, Spin::None) => 0.0,
        (0, Spin::Mini) => 100.0,
        (0, Spin::Full) => 400.0,
        (1..=4, Spin::None) => [100.0, 300.0, 500.0, 800.0][n as usize - 1],
        (1..=4, Spin::Mini) => [200.0, 400.0, 800.0, 1600.0][n as usize - 1],
        (1..=4, Spin::Full) => [800.0, 1200.0, 1600.0, 2600.0][n as usize - 1],
        // PENTA 1200 (+400 per extra line); TSPIN_PENTA 3200 (+600 per extra line), minis included
        (_, Spin::None) => 1200.0 + 400.0 * (n - 5) as f64,
        (_, _) => 3200.0 + 600.0 * (n - 5) as f64,
    };
    // Client `btb` is our b2b + 1; `a > 0` without lines only for a line-less spin under All-Spin reversed.
    let a = (after.b2b - before.b2b).max(0) as u8;
    let btb = after.b2b + 1;
    let sends = all_clear.is_none_or(|ac| ac.b2b_sends || !(clear.pc && ac.b2b == a));
    if (clear.lines > 0 || a > 0) && btb > 1 && sends {
        d *= 1.5;
    }
    // client combo = our combo + 1; `combo > 1` ⇔ our combo ≥ 1
    if after.combo >= 1 {
        d += 50.0 * after.combo as f64;
    }
    d as u64
}

/// Lines needed to leave `level`: `levelstaticspeed` with `levelstatic`, else `ceil(level × levelspeed × 5)`
/// evaluated left to right in doubles.
// src: TETR.IO client LevelLines (`Math.ceil(t.stats.level * t.setoptions.levelspeed * 5)`)
pub fn level_lines_needed(levels: &Levels, level: u32) -> u32 {
    match levels.fixed {
        Some(n) => n,
        None => (level as f64 * levels.speed * 5.0).ceil() as u32,
    }
}

/// Gravity (rows per frame) of `level`: `min(2^53 − 2, (1/60) / max(1e-9, g_base − (level − 1)·g_speed)^(level − 1))`.
/// The power is the correctly rounded `powi` below, which equals V8's `Math.pow` on every Blitz level (NOTES.md §2.6).
// src: TETR.IO client LevelLines (`t.g = Math.min(Number.MAX_SAFE_INTEGER − 1, 1/60/Math.pow(Math.max(1e-9,
// levelgbase − (level − 1)·levelgspeed), level − 1))`, NOTES.md §2.6)
pub fn level_gravity(levels: &Levels, level: u32) -> f64 {
    let base = (levels.g_base - (level as f64 - 1.0) * levels.g_speed).max(1e-9);
    (1.0 / 60.0 / powi(base, level.saturating_sub(1))).min(9_007_199_254_740_990.0)
}

/// `x^n` for a positive normal `x`, correctly rounded but for results within ~2^-90 of a rounding midpoint:
/// binary exponentiation in double-double arithmetic (Dekker products, no FMA) on mantissas in [1, 2) with the binary
/// exponent kept apart, so it is the same on every target. Results below the normal range are not exact (the Blitz
/// gravity clamps them). V8's `Math.pow` (node 26) agrees with correct rounding on 99.9% of random integer powers
/// and on every Blitz level 1..=130; the platform `powf` and repeated squaring do not (NOTES.md §2.6).
fn powi(x: f64, n: u32) -> f64 {
    debug_assert!(x.is_normal() && x > 0.0, "powi domain: {x}");
    // (mantissa in [1, 2), exponent)
    let split = |v: f64| {
        let e = ((v.to_bits() >> 52) & 0x7ff) as i64 - 1023;
        (
            f64::from_bits((v.to_bits() & !(0x7ff_u64 << 52)) | (1023_u64 << 52)),
            e,
        )
    };
    // exact a·b = p + err (Dekker / Veltkamp; |a|, |b| < 4)
    let two_prod = |a: f64, b: f64| {
        let halves = |v: f64| {
            let c = 134_217_729.0 * v;
            let hi = c - (c - v);
            (hi, v - hi)
        };
        let p = a * b;
        let ((ah, al), (bh, bl)) = (halves(a), halves(b));
        (p, ((ah * bh - p) + ah * bl + al * bh) + al * bl)
    };
    // double-double product, renormalised to a mantissa in [1, 2) and an exponent
    let mul = |(ah, al, ae): (f64, f64, i64), (bh, bl, be): (f64, f64, i64)| {
        let (p, e) = two_prod(ah, bh);
        let e = e + (ah * bl + al * bh);
        let hi = p + e;
        let lo = e - (hi - p);
        let (m, k) = split(hi);
        let scale = f64::from_bits(((1023 - k) as u64) << 52);
        (m, lo * scale, ae + be + k)
    };
    let (m, e) = split(x);
    let (mut acc, mut sq, mut k) = ((1.0, 0.0, 0i64), (m, 0.0, e), n);
    while k > 0 {
        if k & 1 == 1 {
            acc = mul(acc, sq);
        }
        k >>= 1;
        if k > 0 {
            sq = mul(sq, sq);
        }
    }
    // hi is already the rounded sum hi + lo; scale by 2^e in steps that stay representable
    let (mut r, mut e) = (acc.0 + acc.1, acc.2);
    // |r| is in [1, 2]: beyond these exponents the result is ±inf / ±0 whatever the scaling (and a huge `levels`
    // exponent would otherwise loop ~e / 1000 times)
    if e > 1100 {
        return r * f64::INFINITY;
    }
    if e < -1100 {
        return r * 0.0;
    }
    let step = |k: i64| f64::from_bits(((1023 + k) as u64) << 52);
    while e > 1000 {
        r *= step(1000);
        e -= 1000;
    }
    while e < -1000 {
        r *= step(-1000);
        e += 1000;
    }
    r * step(e)
}

/// Zen progress earned by `points` at zen level `zen_level`: `points / (1e4 + 1e4·(log2(level + 1) − 1))`.
// src: TETR.IO client zen manager ScoreToZenProgress (`e / (1e4 + 1e4 * (Math.log2(s + 1) - 1))`, NOTES.md §2.6)
pub fn zen_progress(points: f64, zen_level: u32) -> f64 {
    points / (1e4 + 1e4 * (log2(zen_level as f64 + 1.0) - 1.0))
}

/// Gravity of a Zen gravity mode at progress `p` (clamped to [0, 1]); "subzero" also means infinite movement and
/// a 999999999-frame lock delay (realtime stepper), every other mode a 30-frame lock delay.
// src: TETR.IO client zen manager UpdateZenGravity (`a(.78,.21,.86,.43)` = bezier-easing, NOTES.md §2.6)
pub fn zen_gravity(mode: ZenGravity, p: f64) -> f64 {
    let e = || zen_easing(p.clamp(0.0, 1.0));
    match mode {
        ZenGravity::Subzero | ZenGravity::Off => 0.0,
        ZenGravity::Relaxed => 0.015 + 0.035 * e(),
        ZenGravity::Engaging => 0.05 + 0.2 * e(),
        ZenGravity::Spicy => 0.25 + 2.25 * e(),
        ZenGravity::Static(g) => g,
    }
}

/// Attack per minute: `attack / (frames / 3600)`, frames 0 counting as 1 minute.
// src: TETR.IO client Export (`apm: attack / (frame / 3600 || 1)`)
pub fn apm(attack: u32, frames: u32) -> f64 {
    attack as f64 / or_one(frames as f64 / 3600.0)
}

/// Pieces per second: `pieces / (frames / 60)`, frames 0 counting as 1 second.
// src: TETR.IO client Export (`pps: piecesplaced / (frame / 60 || 1)`)
pub fn pps(pieces: u32, frames: u32) -> f64 {
    pieces as f64 / or_one(frames as f64 / 60.0)
}

/// Versus score: `(attack + garbage cleared) / max(1, pieces) × pieces / max(1, seconds) × 100`.
// src: TETR.IO client Export (`vsscore: i * (piecesplaced / n) * 100`, `i = (attack + cleared) / max(1, pieces)`,
// `n = max(1, frame / 60)`)
pub fn vs(attack: u32, garbage_cleared: u32, pieces: u32, frames: u32) -> f64 {
    let i = (attack + garbage_cleared) as f64 / (pieces.max(1)) as f64;
    i * (pieces as f64 / (frames as f64 / 60.0).max(1.0)) * 100.0
}

/// JS `x || 1` for a number.
fn or_one(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        x
    }
}

/// bezier-easing `BezierEasing(.78, .21, .86, .43)` as bundled in the client: an 11-sample table stored in a
/// Float32Array, 4 Newton iterations (slope >= .001), else bisection (|error| <= 1e-7, at most 10 steps).
// src: TETR.IO client bezier-easing module (`kSampleStepSize .1`, `Float32Array(11)`, NEWTON_MIN_SLOPE .001,
// SUBDIVISION_PRECISION 1e-7, SUBDIVISION_MAX_ITERATIONS 10)
fn zen_easing(x: f64) -> f64 {
    const X1: f64 = 0.78;
    const Y1: f64 = 0.21;
    const X2: f64 = 0.86;
    const Y2: f64 = 0.43;
    const STEP: f64 = 0.1;
    let a = |p1: f64, p2: f64| 1.0 - 3.0 * p2 + 3.0 * p1;
    let b = |p1: f64, p2: f64| 3.0 * p2 - 6.0 * p1;
    let c = |p1: f64| 3.0 * p1;
    let bezier = |t: f64, p1: f64, p2: f64| ((a(p1, p2) * t + b(p1, p2)) * t + c(p1)) * t;
    let slope = |t: f64, p1: f64, p2: f64| 3.0 * a(p1, p2) * t * t + 2.0 * b(p1, p2) * t + c(p1);
    if x == 0.0 || x == 1.0 {
        return x;
    }
    let mut samples = [0f64; 11];
    for (i, s) in samples.iter_mut().enumerate() {
        *s = bezier(i as f64 * STEP, X1, X2) as f32 as f64;
    }
    let mut start = 0.0;
    let mut i = 1;
    while i != 10 && samples[i] <= x {
        start += STEP;
        i += 1;
    }
    i -= 1;
    let guess = start + (x - samples[i]) / (samples[i + 1] - samples[i]) * STEP;
    let s = slope(guess, X1, X2);
    let t = if s >= 0.001 {
        let mut t = guess;
        for _ in 0..4 {
            let s = slope(t, X1, X2);
            if s == 0.0 {
                break;
            }
            t -= (bezier(t, X1, X2) - x) / s;
        }
        t
    } else if s == 0.0 {
        guess
    } else {
        let (mut lo, mut hi, mut n) = (start, start + STEP, 0);
        loop {
            let mid = lo + (hi - lo) / 2.0;
            let err = bezier(mid, X1, X2) - x;
            if err > 0.0 {
                hi = mid;
            } else {
                lo = mid;
            }
            n += 1;
            if err.abs() <= 1e-7 || n >= 10 {
                break mid;
            }
        }
    };
    bezier(t, Y1, Y2)
}

/// FreeBSD `e_log2.c` (the implementation behind V8's `Math.log2`), ported so Zen progress is bit-identical on
/// every target. Domain: finite x > 0 (the callers pass level + 1 >= 2).
fn log2(x: f64) -> f64 {
    let ivln2hi = f64::from_bits(0x3ff7_1547_6520_0000);
    let ivln2lo = f64::from_bits(0x3de7_05fc_2eef_a200);
    let lg = [
        0x3FE5_5555_5555_5593,
        0x3FD9_9999_9997_FA04,
        0x3FD2_4924_9422_9359,
        0x3FCC_71C5_1D8E_78AF,
        0x3FC7_4664_96CB_03DE,
        0x3FC3_9A09_D078_C69F,
        0x3FC2_F112_DF3E_5244,
    ]
    .map(f64::from_bits);
    debug_assert!(x.is_finite() && x >= f64::MIN_POSITIVE, "log2 domain: {x}");
    let bits = x.to_bits();
    let (mut hx, lx) = ((bits >> 32) as i32, bits as u32);
    if hx == 0x3ff0_0000 && lx == 0 {
        return 0.0;
    }
    let mut k = (hx >> 20) - 1023;
    hx &= 0x000f_ffff;
    let i = (hx + 0x95f64) & 0x10_0000;
    // normalize x or x/2
    let x = f64::from_bits((((hx | (i ^ 0x3ff0_0000)) as u32 as u64) << 32) | lx as u64);
    k += i >> 20;
    let y = k as f64;
    let f = x - 1.0;
    let hfsq = 0.5 * f * f;
    // k_log1p(f)
    let s = f / (2.0 + f);
    let z = s * s;
    let w = z * z;
    let t1 = w * (lg[1] + w * (lg[3] + w * lg[5]));
    let t2 = z * (lg[0] + w * (lg[2] + w * (lg[4] + w * lg[6])));
    let r = s * (hfsq + (t2 + t1));
    let hi = f64::from_bits((f - hfsq).to_bits() & 0xffff_ffff_0000_0000);
    let lo = (f - hi) - hfsq + r;
    let mut val_hi = hi * ivln2hi;
    let mut val_lo = (lo + hi) * ivln2lo + lo * ivln2hi;
    let w = y + val_hi;
    val_lo += (y - w) + val_hi;
    val_hi = w;
    val_lo + val_hi
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The port agrees with the platform log2 to within one ulp on the Zen domain and is exact on powers of two.
    #[test]
    fn log2_port() {
        for n in 1..=100_000u32 {
            let x = n as f64;
            let (ours, std) = (log2(x), x.log2());
            assert!(
                ours.to_bits().abs_diff(std.to_bits()) <= 1,
                "log2({x}): {ours} vs {std}"
            );
        }
        for k in 0..60 {
            assert_eq!(log2((1u64 << k) as f64), k as f64);
        }
    }

    /// Easing endpoints, symmetry-free spot checks against a direct Newton solve of the curve.
    #[test]
    fn easing_follows_the_curve() {
        assert_eq!(zen_easing(0.0), 0.0);
        assert_eq!(zen_easing(1.0), 1.0);
        for i in 1..100 {
            let x = i as f64 / 100.0;
            // solve bx(t) = x by bisection to 1e-15, then by(t)
            let bx = |t: f64| {
                3.0 * (1.0 - t) * (1.0 - t) * t * 0.78 + 3.0 * (1.0 - t) * t * t * 0.86 + t * t * t
            };
            let by = |t: f64| {
                3.0 * (1.0 - t) * (1.0 - t) * t * 0.21 + 3.0 * (1.0 - t) * t * t * 0.43 + t * t * t
            };
            let (mut lo, mut hi) = (0.0, 1.0);
            for _ in 0..200 {
                let m = (lo + hi) / 2.0;
                if bx(m) < x {
                    lo = m;
                } else {
                    hi = m;
                }
            }
            assert!((zen_easing(x) - by(lo)).abs() < 1e-6, "x {x}");
        }
    }
}
