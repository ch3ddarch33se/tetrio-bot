//! Piece randomizers (one per TETR.IO bag type) and the buffered piece queue.
// src: triangle.js v4.2.8 engine/queue/rng/*.ts, engine/queue/index.ts

use crate::config::BagType;
use crate::piece::Piece;
use crate::rng::TetrioRng;

/// The queue always holds at least this many upcoming pieces (zenith bag: see `ZENITH_REFILL`).
pub const MIN_QUEUE: usize = 14;

/// The zenith bag refills only while fewer than this many pieces are queued, right before a piece is taken, so its
/// extras follow the cancelling sickness at that moment.
// src: TETR.IO client PullFromBag (`zenith === bagtype && (e = 6)`; `for (; bag.length < e;) PopulateBag()`, then
// `bag.shift()`; NOTES.md §2.9)
pub(crate) const ZENITH_REFILL: usize = 6;

/// Extra pieces added to the n-th 7+x bag (0 afterwards).
// src: triangle.js v4.2.8 engine/queue/rng/bag7-x.ts #extraPieceCount
const EXTRA_PIECE_COUNT: [usize; 4] = [3, 2, 1, 1];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bag {
    kind: BagType,
    rng: TetrioRng,
    /// Bags generated so far (7+x-bag).
    id: usize,
    /// Leftover extra pieces (7+x-bag).
    extra: Vec<Piece>,
    /// Last generated index (classic).
    last_generated: Option<usize>,
    /// Zenith bag: the cancelling sickness (`cancelstreak`) and the `zenith_volatile` flag the next bags are
    /// generated with, and whether the I5 was dealt (`zenith.hasseenI5`).
    sickness: u32,
    volatile: bool,
    i5_seen: bool,
}

impl Bag {
    pub fn new(kind: BagType, seed: u32) -> Self {
        Bag {
            kind,
            rng: TetrioRng::new(seed),
            id: 0,
            extra: Vec::new(),
            last_generated: None,
            sickness: 0,
            volatile: false,
            i5_seen: false,
        }
    }

    /// Sets the cancelling sickness (`cancelstreak`) and the `zenith_volatile` flag the next zenith bags are
    /// generated with.
    pub fn set_sickness(&mut self, streak: u32, volatile: bool) {
        self.sickness = streak;
        self.volatile = volatile;
    }

    fn random_piece(&mut self) -> Piece {
        Piece::ALL[(self.rng.next_float() * 7.0).floor() as usize]
    }

    /// Appends the next generated chunk (a whole bag, or one piece for classic / total mayhem).
    pub fn next_into(&mut self, out: &mut Vec<Piece>) {
        let start = out.len();
        match self.kind {
            // src: bag7.ts
            BagType::Bag7 => out.extend_from_slice(&Piece::ALL),
            // src: bag14.ts
            BagType::Bag14 => {
                out.extend_from_slice(&Piece::ALL);
                out.extend_from_slice(&Piece::ALL);
            }
            // src: bag7-1.ts (the extra piece is drawn before the shuffle)
            BagType::Bag7Plus1 => {
                out.extend_from_slice(&Piece::ALL);
                let p = self.random_piece();
                out.push(p);
            }
            // src: bag7-2.ts
            BagType::Bag7Plus2 => {
                out.extend_from_slice(&Piece::ALL);
                let a = self.random_piece();
                let b = self.random_piece();
                out.extend_from_slice(&[a, b]);
            }
            // src: bag7-x.ts (refill the extra pool with a shuffled 7 when it runs short; take from its front)
            BagType::Bag7PlusX => {
                let n = EXTRA_PIECE_COUNT.get(self.id).copied().unwrap_or(0);
                self.id += 1;
                if self.extra.len() < n {
                    self.extra = Piece::ALL.to_vec();
                    self.rng.shuffle(&mut self.extra);
                }
                out.extend_from_slice(&Piece::ALL);
                out.extend(self.extra.drain(..n));
            }
            // src: classic.ts (8-sided roll; a repeat or the 8th face rerolls once with 7 sides)
            BagType::Classic => {
                let mut index = (self.rng.next_float() * 8.0).floor() as usize;
                if Some(index) == self.last_generated || index >= 7 {
                    index = (self.rng.next_float() * 7.0).floor() as usize;
                }
                self.last_generated = Some(index);
                out.push(Piece::ALL[index]);
                return;
            }
            // src: pairs.ts (shuffle 7, then shuffle three copies each of the first two)
            BagType::Pairs => {
                let mut s = Piece::ALL;
                self.rng.shuffle(&mut s);
                out.extend_from_slice(&[s[0], s[0], s[0], s[1], s[1], s[1]]);
            }
            // A shuffled 7-bag, then the extras for the sickness level (≥ 20 O; ≥ 30 L/J; ≥ 40 S/Z; ≥ 50 L/J and T/I;
            // ≥ 60 S/Z; the thresholds double under Volatile), shuffled among themselves. The first bag generated at a
            // sickness of 40 or more (not doubled) starts with the I5, once per run; it draws nothing from the RNG.
            // src: TETR.IO client PopulateBag case "zenith" (`o = t.cancelstreak, a = zenith_volatile ? 2 : 1`,
            // `o >= 20 * a && i.push("o")`, …, `n = [...s, ...i], o >= 40 && !t.zenith.hasseenI5 &&
            // (t.zenith.hasseenI5 = !0, n.unshift("i5"))`; NOTES.md §2.9)
            BagType::Zenith => {
                if self.sickness >= 40 && !self.i5_seen {
                    self.i5_seen = true;
                    out.push(Piece::I5);
                }
                let start = out.len();
                out.extend_from_slice(&Piece::ALL);
                self.rng.shuffle(&mut out[start..]);
                let level = self.sickness / if self.volatile { 2 } else { 1 };
                let mut extras = [Piece::O; 6];
                let mut n = 0;
                if level >= 20 {
                    n = 1;
                }
                let draws = [
                    (30, Piece::L, Piece::J),
                    (40, Piece::S, Piece::Z),
                    (50, Piece::L, Piece::J),
                    (50, Piece::T, Piece::I),
                    (60, Piece::S, Piece::Z),
                ];
                for (min, a, b) in draws {
                    if level >= min {
                        extras[n] = if self.rng.next_float() < 0.5 { a } else { b };
                        n += 1;
                    }
                }
                if n > 0 {
                    self.rng.shuffle(&mut extras[..n]);
                }
                out.extend_from_slice(&extras[..n]);
                return;
            }
            // src: random.ts
            BagType::TotalMayhem => {
                let p = self.random_piece();
                out.push(p);
                return;
            }
        }
        self.rng.shuffle(&mut out[start..]);
    }
}

/// Upcoming pieces, refilled one generated chunk at a time so that at least `MIN_QUEUE` are buffered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PieceQueue {
    bag: Bag,
    pieces: Vec<Piece>,
}

impl PieceQueue {
    /// The client's start: with a starting map (`map`: a non-empty map option) LoadMap first populates the bag until
    /// it holds at least seven pieces, then game init populates it once more; `no_szo` then rotates that whole bag
    /// while it starts with S, Z or O (at most once per piece in it), before the queue is filled further. Populating
    /// adds one generated chunk, or seven pieces for classic / total mayhem.
    // src: TETR.IO client (tetrio.js 2026-12) game init (`this.options.map && this.self.bm.LoadMap(this.options.map)`,
    // …, `this.self.bam.PopulateBag(); const n = this.S.bag; if (this.options.no_szo && n.length) { const e = new
    // Set(["s","z","o"]); for (let t = 0; t < n.length && e.has(n[0]); t++) n.push(n.shift()) }`), LoadMap (`for
    // (t.bag.unshift.apply(t.bag, o ?? []); t.bag.length < 7;) e.bam.PopulateBag()`), PopulateBag (`classic` /
    // `total mayhem`: `for (s = 0; s < 7; s++)`)
    pub fn new(kind: BagType, seed: u32, no_szo: bool, map: bool) -> Self {
        let mut q = PieceQueue {
            bag: Bag::new(kind, seed),
            pieces: Vec::with_capacity(MIN_QUEUE + 14),
        };
        if map {
            while q.pieces.len() < 7 {
                q.populate();
            }
        }
        q.populate();
        if no_szo {
            for _ in 0..q.pieces.len() {
                if !matches!(q.pieces[0], Piece::S | Piece::Z | Piece::O) {
                    break;
                }
                q.pieces.rotate_left(1);
            }
        }
        q.refill();
        q
    }

    /// The client's PopulateBag: one generated chunk, seven pieces for classic and total mayhem.
    fn populate(&mut self) {
        let chunks = match self.bag.kind {
            BagType::Classic | BagType::TotalMayhem => 7,
            _ => 1,
        };
        for _ in 0..chunks {
            self.bag.next_into(&mut self.pieces);
        }
    }

    fn refill(&mut self) {
        let min = if self.bag.kind == BagType::Zenith {
            ZENITH_REFILL
        } else {
            MIN_QUEUE
        };
        while self.pieces.len() < min {
            self.bag.next_into(&mut self.pieces);
        }
    }

    /// Sets the cancelling sickness and the `zenith_volatile` flag for the zenith bag's extras and its I5 (no effect
    /// on other bag types).
    pub fn set_sickness(&mut self, streak: u32, volatile: bool) {
        self.bag.set_sickness(streak, volatile);
    }

    /// Upcoming pieces, next first (at least `MIN_QUEUE` long; zenith bag: at least `ZENITH_REFILL − 1`).
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    /// Removes and returns the next piece. The zenith bag refills before taking it, every other type after.
    pub fn pop(&mut self) -> Piece {
        if self.bag.kind == BagType::Zenith {
            self.refill();
            return self.pieces.remove(0);
        }
        let p = self.pieces.remove(0);
        self.refill();
        p
    }
}
