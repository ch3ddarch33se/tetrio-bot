//! TETR.IO's Park–Miller LCG.
// src: triangle.js v4.2.8 engine/utils/rng/index.ts RNG

const MODULUS: u64 = 2147483647;
const MULTIPLIER: u64 = 16807;
const MAX_FLOAT: f64 = 2147483646.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TetrioRng {
    value: u32,
}

impl TetrioRng {
    pub fn new(seed: u32) -> Self {
        let mut v = (seed as u64 % MODULUS) as u32;
        if v == 0 {
            v += 2147483646;
        }
        TetrioRng { value: v }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> u32 {
        self.value = (MULTIPLIER * self.value as u64 % MODULUS) as u32;
        self.value
    }

    /// In [0, 1).
    pub fn next_float(&mut self) -> f64 {
        (self.next() - 1) as f64 / MAX_FLOAT
    }

    /// Fisher–Yates from the back, exactly as TETR.IO's shuffleArray.
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let r = (self.next_float() * (i + 1) as f64).floor() as usize;
            items.swap(i, r);
        }
    }
}
