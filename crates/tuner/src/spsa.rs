//! Simultaneous-perturbation stochastic approximation (Spall) in per-coordinate scale units: at iteration k ≥ 1
//! draw Δ ∈ {±1}^d, compare θ+ = θ + c_k·s∘Δ with θ− = θ − c_k·s∘Δ, and step θ ← θ + a_k·score·s∘Δ, where
//! score ∈ [−1, 1] is how much better θ+ did than θ−; a_k = a / (k + A)^0.602, c_k = c / k^0.101. Every coordinate
//! is clamped to its bounds after each step, and θ± are clamped as well so that only valid weights are played.

use serde::{Deserialize, Serialize};
use tb_bot::Weights;

/// SplitMix64: a 64-bit state that serialises exactly (the checkpoint stores it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A piece seed in 1..=2^31 − 2 (TETR.IO seeds are positive and below 2^31 − 1).
    pub fn seed(&mut self) -> u32 {
        1 + (self.next_u64() % 0x7FFF_FFFE) as u32
    }

    /// Δ ∈ {±1}^d (one draw per coordinate, top bit).
    pub fn signs(&mut self, d: usize) -> Vec<i8> {
        (0..d)
            .map(|_| if self.next_u64() >> 63 == 1 { 1 } else { -1 })
            .collect()
    }
}

/// The gain sequences.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gains {
    pub a: f64,
    pub c: f64,
    /// The stability constant A.
    pub stability: f64,
}

impl Gains {
    pub fn a_k(&self, k: u32) -> f64 {
        self.a / (k as f64 + self.stability).powf(0.602)
    }

    pub fn c_k(&self, k: u32) -> f64 {
        self.c / (k as f64).powf(0.101)
    }
}

/// The parameter space: per-coordinate perturbation scale and inclusive bounds.
pub struct Space {
    pub scales: Vec<f32>,
    pub bounds: Vec<(f32, f32)>,
}

impl Space {
    /// `Weights::fields()` scales and `Weights::bounds()`.
    pub fn weights() -> Space {
        Space {
            scales: Weights::fields().iter().map(|f| f.1).collect(),
            bounds: Weights::bounds().to_vec(),
        }
    }

    pub fn dim(&self) -> usize {
        self.scales.len()
    }

    fn moved(&self, theta: &[f32], delta: &[i8], by: f64) -> Vec<f32> {
        theta
            .iter()
            .enumerate()
            .map(|(i, &t)| {
                let v = t as f64 + by * self.scales[i] as f64 * delta[i] as f64;
                let (lo, hi) = self.bounds[i];
                (v as f32).clamp(lo, hi)
            })
            .collect()
    }

    /// [θ+, θ−] = θ ± c_k·s∘Δ, clamped.
    pub fn perturb(&self, theta: &[f32], delta: &[i8], ck: f64) -> [Vec<f32>; 2] {
        [self.moved(theta, delta, ck), self.moved(theta, delta, -ck)]
    }

    /// θ ← clamp(θ + g·s∘Δ) with g = a_k·score; returns the length of the applied step in scale units.
    pub fn update(&self, theta: &mut [f32], delta: &[i8], g: f64) -> f64 {
        let new = self.moved(theta, delta, g);
        let len = new
            .iter()
            .zip(theta.iter())
            .zip(&self.scales)
            .map(|((&n, &o), &s)| ((n as f64 - o as f64) / s as f64).powi(2))
            .sum::<f64>()
            .sqrt();
        theta.copy_from_slice(&new);
        len
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    fn space(scales: &[f32]) -> Space {
        Space {
            scales: scales.to_vec(),
            bounds: vec![(f32::NEG_INFINITY, f32::INFINITY); scales.len()],
        }
    }

    #[test]
    fn weight_space_matches_the_fields() {
        let s = Space::weights();
        assert_eq!(s.dim(), Weights::fields().len());
        assert_eq!(s.bounds.len(), s.dim());
        let w = Weights::default();
        for (i, &(lo, hi)) in s.bounds.iter().enumerate() {
            assert!(
                lo <= w.get(i) && w.get(i) <= hi,
                "{}",
                Weights::fields()[i].0
            );
            assert!(s.scales[i] > 0.0);
        }
    }

    #[test]
    fn a_winning_plus_side_moves_theta_toward_it_by_a_k_scales() {
        let sp = space(&[0.5, 2.0, 0.1]);
        let theta = vec![1.0f32, -3.0, 0.25];
        let delta = [1i8, -1, 1];
        let g = Gains {
            a: 0.8,
            c: 1.0,
            stability: 4.0,
        };
        let [plus, minus] = sp.perturb(&theta, &delta, g.c_k(1));
        assert!(close(&plus, &[1.5, -5.0, 0.35]), "{plus:?}");
        assert!(close(&minus, &[0.5, -1.0, 0.15]), "{minus:?}");
        let mut t = theta.clone();
        // score +1: θ+ won every game
        let len = sp.update(&mut t, &delta, g.a_k(1) * 1.0);
        let ak = 0.8 / 5f64.powf(0.602);
        for i in 0..3 {
            let moved = (t[i] - theta[i]) as f64;
            let want = ak * sp.scales[i] as f64 * delta[i] as f64;
            assert!((moved - want).abs() < 1e-6, "{i}: {moved} vs {want}");
            // toward θ+, away from θ−
            assert!((t[i] - plus[i]).abs() < (theta[i] - plus[i]).abs());
            assert!((t[i] - minus[i]).abs() > (theta[i] - minus[i]).abs());
        }
        assert!((len - ak * 3f64.sqrt()).abs() < 1e-6);
        // score −1 moves the other way
        let mut u = theta.clone();
        sp.update(&mut u, &delta, -g.a_k(1));
        assert!((u[1] - theta[1]) * (t[1] - theta[1]) < 0.0);
    }

    #[test]
    fn steps_and_perturbations_are_clamped() {
        let sp = Space {
            scales: vec![0.1, 1.0],
            bounds: vec![(0.0, 1.0), (0.0, f32::INFINITY)],
        };
        let mut theta = vec![0.97f32, 0.3];
        let [plus, minus] = sp.perturb(&theta, &[1, -1], 1.0);
        assert_eq!(plus, [1.0, 0.0]);
        assert!(close(&minus, &[0.87, 1.3]), "{minus:?}");
        let len = sp.update(&mut theta, &[1, -1], 0.5);
        assert_eq!(theta, [1.0, 0.0]);
        // the applied step, not the requested one: 0.03 / 0.1 and 0.3 / 1
        assert!(
            (len - (0.3f64 * 0.3 + 0.3 * 0.3).sqrt()).abs() < 1e-5,
            "{len}"
        );
    }

    #[test]
    fn signs_are_balanced_and_deterministic() {
        let (mut a, mut b) = (Rng(7), Rng(7));
        let s = a.signs(10_000);
        assert_eq!(s, b.signs(10_000));
        let plus = s.iter().filter(|&&x| x == 1).count();
        assert!((4_800..5_200).contains(&plus), "{plus}");
        assert!(s.iter().all(|&x| x == 1 || x == -1));
        let seeds: Vec<u32> = (0..1000).map(|_| a.seed()).collect();
        assert!(seeds.iter().all(|&x| (1..0x7FFF_FFFF).contains(&x)));
    }

    /// Batches of Bernoulli games whose win probability follows a quadratic strength f(θ) = −Σ((θ_i − t_i)/s_i)²:
    /// SPSA must bring θ from 3 scale units off in every coordinate to within half a unit on average.
    #[test]
    fn converges_on_a_noisy_quadratic() {
        let scales = [0.5f32, 2.0, 0.05, 1.0, 0.3, 4.0, 0.1, 1.5];
        let target = [1.0f32, -2.0, 0.3, 0.0, 5.0, 10.0, -0.4, 2.0];
        let sp = space(&scales);
        let d = sp.dim();
        let strength = |th: &[f32]| -> f64 {
            -(0..d)
                .map(|i| ((th[i] - target[i]) as f64 / scales[i] as f64).powi(2))
                .sum::<f64>()
        };
        let err = |th: &[f32]| -> f64 {
            (0..d)
                .map(|i| ((th[i] - target[i]) as f64 / scales[i] as f64).abs())
                .sum::<f64>()
                / d as f64
        };
        let mut rng = Rng(12345);
        let mut theta: Vec<f32> = (0..d)
            .map(|i| target[i] + 3.0 * scales[i] * if i % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        assert!((err(&theta) - 3.0).abs() < 1e-4);
        let g = Gains {
            a: 1.0,
            c: 1.0,
            stability: 50.0,
        };
        for k in 1..=3000 {
            let delta = rng.signs(d);
            let [p, m] = sp.perturb(&theta, &delta, g.c_k(k));
            // logistic win probability on the strength difference, 16 games
            let pr = 1.0 / (1.0 + (-(strength(&p) - strength(&m)) * 0.1).exp());
            let wins = (0..16)
                .filter(|_| (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64 <= pr)
                .count() as f64;
            let score = (2.0 * wins - 16.0) / 16.0;
            sp.update(&mut theta, &delta, g.a_k(k) * score);
        }
        assert!(err(&theta) < 0.5, "{theta:?}: {}", err(&theta));
    }
}
