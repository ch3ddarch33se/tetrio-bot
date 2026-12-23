//! `ln` and `exp` from IEEE-754 basic operations only (+, −, ×, ÷ and exact bit manipulation), so that they give
//! the same bits on every target. std's `ln` / `ln_1p` / `exp` / `cos` call the platform's libm: macOS and the
//! wasm32 build disagree in the last bits for many arguments (measured, NOTES.md §3.9), which would let the arena
//! (wasm) and the native tools pick different moves for the same observation. Accuracy: a few ulp.

/// ln 2 split so that `k · LN2_HI` is exact for |k| < 2^11 (Cody–Waite reduction).
// src: fdlibm e_exp.c / e_log.c ln2_hi, ln2_lo
const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fee0_0000);
const LN2_LO: f64 = f64::from_bits(0x3dea_39ef_3579_3c76);

/// Natural logarithm of a finite `x > 0` (normal numbers; 0 and subnormals give −∞).
pub(crate) fn ln(x: f64) -> f64 {
    let bits = x.to_bits();
    let e = (bits >> 52) as i64 - 1023;
    if e == -1023 {
        return f64::NEG_INFINITY;
    }
    // x = m · 2^e with m in [1, 2); keep m below √2 so that s stays small.
    let mut m = f64::from_bits(bits & ((1 << 52) - 1) | 1023 << 52);
    let mut e = e as f64;
    if m > std::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1.0;
    }
    // ln m = 2 atanh s, s = (m − 1) / (m + 1), |s| < 0.172: s^2k+1 / (2k+1) < 2^-53 by k = 10.
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut sum = 0.0;
    for k in (0..11).rev() {
        sum = sum * s2 + 1.0 / (2 * k + 1) as f64;
    }
    (2.0 * s * sum + e * LN2_LO) + e * LN2_HI
}

/// e^x for finite `x` (0 below −745, +∞ above 709.8).
pub(crate) fn exp(x: f64) -> f64 {
    if x < -745.0 {
        return 0.0;
    }
    if x > 709.78 {
        return f64::INFINITY;
    }
    // x = k ln 2 + r, |r| <= ln 2 / 2: r^n / n! < 2^-53 by n = 14.
    let k = (x / std::f64::consts::LN_2 + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    let r = (x - k as f64 * LN2_HI) - k as f64 * LN2_LO;
    let mut sum = 1.0;
    for n in (1..15).rev() {
        sum = 1.0 + sum * r / n as f64;
    }
    // 2^k in two steps so that k down to −1075 stays representable.
    let half = k / 2;
    sum * pow2(half) * pow2(k - half)
}

/// 2^k for −1022 <= k <= 1023.
fn pow2(k: i64) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(a: f64, b: f64) -> f64 {
        ((a - b) / b).abs()
    }

    #[test]
    fn close_to_std() {
        let mut x = 1e-300;
        while x < 1e300 {
            for f in [1.0, 1.37, 1.414, 1.4143, 1.9999] {
                let v = x * f;
                assert!(
                    rel(ln(v), v.ln()) < 4e-16 || (ln(v) - v.ln()).abs() < 4e-16,
                    "{v}"
                );
            }
            x *= 1.7;
        }
        for b in 0..20_000 {
            let v = 1.0 + b as f64;
            assert!((ln(v) - v.ln()).abs() <= 4e-16 * v.ln().max(1.0), "{v}");
        }
        assert_eq!(ln(1.0), 0.0);
        let mut x = -708.0;
        while x < 709.0 {
            assert!(rel(exp(x), x.exp()) < 1e-15, "{x}");
            x += 0.0137;
        }
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(exp(-800.0), 0.0);
    }
}
