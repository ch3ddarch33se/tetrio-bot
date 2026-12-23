//! TetrioRng and the eight bag types.

use tb_engine::bag::{Bag, PieceQueue, MIN_QUEUE};
use tb_engine::{BagType, Piece, TetrioRng};

const M: u64 = 2147483647;

/// Independent reference: v_n = seed · 16807^n mod (2^31 − 1), via u128 modular exponentiation.
fn lehmer(seed: u64, n: u32) -> u64 {
    let mut acc: u128 = seed as u128 % M as u128;
    let mut base: u128 = 16807;
    let mut e = n;
    while e > 0 {
        if e & 1 == 1 {
            acc = acc * base % M as u128;
        }
        base = base * base % M as u128;
        e >>= 1;
    }
    acc as u64
}

#[test]
fn rng_first_values_seed_1_and_max() {
    let mut r = TetrioRng::new(1);
    let got: Vec<u32> = (0..5).map(|_| r.next()).collect();
    // The classic MINSTD sequence.
    assert_eq!(got, [16807, 282475249, 1622650073, 984943658, 1144108930]);
    for seed in [1u64, 2147483646] {
        let mut r = TetrioRng::new(seed as u32);
        for n in 1..=1000 {
            assert_eq!(r.next() as u64, lehmer(seed, n), "seed {seed} n {n}");
        }
    }
    // 2147483646 ≡ −1, so its sequence mirrors seed 1.
    let mut r = TetrioRng::new(2147483646);
    assert_eq!(r.next() as u64, M - 16807);
}

#[test]
fn rng_seed_normalisation_and_float_range() {
    // seed % M == 0 ⇒ value += 2147483646.
    for seed in [0u32, 2147483647] {
        assert_eq!(TetrioRng::new(seed).next() as u64, lehmer(2147483646, 1));
    }
    assert_eq!(
        TetrioRng::new(u32::MAX),
        TetrioRng::new((u32::MAX as u64 % M) as u32)
    );
    let mut r = TetrioRng::new(42);
    for _ in 0..10000 {
        let f = r.next_float();
        assert!((0.0..1.0).contains(&f));
    }
    let mut r = TetrioRng::new(1);
    assert_eq!(r.next_float(), (16807.0 - 1.0) / 2147483646.0);
}

#[test]
fn shuffle_matches_triangle() {
    // Reference values printed by triangle.js v4.2.8 RNG(7).shuffleArray([0..10]) and the following nextFloat().
    let mut r = TetrioRng::new(7);
    let mut a: Vec<u32> = (0..10).collect();
    r.shuffle(&mut a);
    assert_eq!(a, [9, 3, 5, 6, 7, 4, 1, 2, 8, 0]);
    assert_eq!(r.next_float(), 0.5428502713729164);
}

const ALL_BAGS: [BagType; 8] = [
    BagType::Bag7,
    BagType::Bag14,
    BagType::Classic,
    BagType::Pairs,
    BagType::TotalMayhem,
    BagType::Bag7Plus1,
    BagType::Bag7Plus2,
    BagType::Bag7PlusX,
];

/// First chunks of each generator: (piece string of the first 40 pieces, chunk sizes), printed by
/// triangle.js v4.2.8 `new rngMap[type](seed).next()` for seeds 12345 and 1.
fn reference(seed: u32, kind: BagType) -> (&'static str, &'static [usize]) {
    use BagType::*;
    match (seed, kind) {
        (12345, Bag7) => (
            "LOSTIJZLOZTISJOSTZJILJSOZITLSZIOLJTLZJSI",
            &[7, 7, 7, 7, 7, 7],
        ),
        (12345, Bag14) => ("ZOLTSJITOJZISLSJLOIZTTOZSLJILTSJZJIZSOOT", &[14, 14, 14]),
        (12345, Classic) => ("ZTZZTIJOLOTLOZOLTLLTOJILOTZTOZJILTOIJISI", &[1; 40]),
        (12345, Pairs) => (
            "LLOOLOOOJOJJJOOJOJLIILILZSZSZSIITTITOOTT",
            &[6, 6, 6, 6, 6, 6, 6],
        ),
        (12345, TotalMayhem) => ("ZJTZZZJITJOLLJTLOZLLTLTLTTOISLTOTTTZTTOZ", &[1; 40]),
        (12345, Bag7Plus1) => ("SLOIJZZTIZTSJLOTJSOOITLZLJIZTSOTOJLSIZTT", &[8, 8, 8, 8, 8]),
        (12345, Bag7Plus2) => ("JLIOSTZZJILSJLZOTOSZIOTJTLLOJLSIZTTOSZJI", &[9, 9, 9, 9, 9]),
        (12345, Bag7PlusX) => (
            "ISOTZLOSJLTJISTIZOLSZIOJJTLTLZSIJOZSILJZ",
            &[10, 9, 8, 8, 7],
        ),
        (1, Bag7) => (
            "OJILSTZTOLJSIZLISOTZJJSLITZOITLOZSJJSOZL",
            &[7, 7, 7, 7, 7, 7],
        ),
        (1, Bag14) => ("ZOSLITITJSJOLZSLJLIIOOSJZTTZJJSSTIZOTOZI", &[14, 14, 14]),
        (1, Classic) => ("ZLTSILZJTSITZSJZSZSJIJIZJSJJOZJOJTOLJTJZ", &[1; 40]),
        (1, Pairs) => (
            "OJJOJOOTOOTTSSLLLSTJJJTTLOOLLOTJTJJTOSSO",
            &[6, 6, 6, 6, 6, 6, 6],
        ),
        (1, TotalMayhem) => ("ZZJSSLZIITOSJZZSIZOZOIITJSZIOITJLZJOIJTO", &[1; 40]),
        (1, Bag7Plus1) => ("IZSZTOJLTLJZISOIJSLITIOZTLJJOSZITLOISLJZ", &[8, 8, 8, 8, 8]),
        (1, Bag7Plus2) => ("IJZOZLZSTOILTJSSZOITLOZSIOJTTJISLJZOLOJL", &[9, 9, 9, 9, 9]),
        (1, Bag7PlusX) => (
            "LIISOOJJTZSSLLTOZJIITLOZSJTSTIOZLJZSIOZL",
            &[10, 9, 8, 8, 7],
        ),
        _ => unreachable!(),
    }
}

fn chunks(kind: BagType, seed: u32) -> (String, Vec<usize>) {
    let mut bag = Bag::new(kind, seed);
    let (mut out, mut sizes) = (Vec::new(), Vec::new());
    while out.len() < 40 {
        let before = out.len();
        bag.next_into(&mut out);
        sizes.push(out.len() - before);
    }
    (out[..40].iter().map(|p| p.to_char()).collect(), sizes)
}

#[test]
fn every_bag_type_matches_triangle() {
    for seed in [12345, 1] {
        for kind in ALL_BAGS {
            let (s, sizes) = chunks(kind, seed);
            let (es, esizes) = reference(seed, kind);
            assert_eq!(s, es, "{kind:?} seed {seed}");
            assert_eq!(sizes, esizes, "{kind:?} seed {seed}");
        }
    }
}

fn count(ps: &[Piece]) -> [usize; 7] {
    let mut c = [0; 7];
    for &p in ps {
        c[p as usize] += 1;
    }
    c
}

#[test]
fn bag_multiset_properties() {
    for seed in [1u32, 7, 99, 2147483646, u32::MAX] {
        let mut out = Vec::new();
        let mut b7 = Bag::new(BagType::Bag7, seed);
        let mut b14 = Bag::new(BagType::Bag14, seed);
        let mut pairs = Bag::new(BagType::Pairs, seed);
        let mut plus_x = Bag::new(BagType::Bag7PlusX, seed);
        for i in 0..50 {
            out.clear();
            b7.next_into(&mut out);
            assert_eq!(count(&out), [1; 7]);
            out.clear();
            b14.next_into(&mut out);
            assert_eq!(count(&out), [2; 7]);
            out.clear();
            pairs.next_into(&mut out);
            let mut c: Vec<usize> = count(&out).into_iter().filter(|&n| n > 0).collect();
            c.sort();
            assert_eq!(c, [3, 3]);
            out.clear();
            plus_x.next_into(&mut out);
            assert_eq!(out.len(), 7 + [3, 2, 1, 1].get(i).copied().unwrap_or(0));
            assert!(count(&out).iter().all(|&n| n >= 1));
        }
    }
}

#[test]
fn queue_is_deterministic_and_buffered() {
    for kind in ALL_BAGS {
        let mut a = PieceQueue::new(kind, 4242, false, false);
        let mut b = PieceQueue::new(kind, 4242, false, false);
        let (s, _) = chunks(kind, 4242);
        let mut popped = String::new();
        for _ in 0..200 {
            assert!(a.pieces().len() >= MIN_QUEUE);
            assert_eq!(a.pieces(), b.pieces());
            let p = a.pop();
            assert_eq!(p, b.pop());
            popped.push(p.to_char());
        }
        assert_eq!(&popped[..40], s, "{kind:?}");
        assert_ne!(
            PieceQueue::new(kind, 4243, false, false).pieces(),
            PieceQueue::new(kind, 4242, false, false).pieces(),
            "{kind:?}"
        );
    }
}

/// `no_szo` rotates the client's first bag (one chunk; seven pieces for classic and total mayhem) while it starts
/// with S, Z or O; everything after that bag is untouched.
// src: TETR.IO client SetOptions (`PopulateBag(); if (no_szo && n.length) for (let t = 0; t < n.length &&
// e.has(n[0]); t++) n.push(n.shift())`), PopulateBag
#[test]
fn no_szo_rotates_the_first_bag() {
    let szo = |p: Piece| matches!(p, Piece::S | Piece::Z | Piece::O);
    for (kind, first) in [
        (BagType::Bag7, 7),
        (BagType::Bag14, 14),
        (BagType::Pairs, 6),
        (BagType::Classic, 7),
    ] {
        let mut rotated = 0;
        for seed in 1..200 {
            let plain = PieceQueue::new(kind, seed, false, false).pieces().to_vec();
            let got = PieceQueue::new(kind, seed, true, false).pieces().to_vec();
            let k = plain[..first].iter().take_while(|&&p| szo(p)).count();
            let mut want = plain[..first].to_vec();
            want.rotate_left(k % first);
            assert_eq!(got[..first], want[..], "{kind:?} seed {seed}");
            assert_eq!(
                got[first..],
                plain[first..got.len()],
                "{kind:?} seed {seed}"
            );
            rotated += (k > 0) as u32;
        }
        assert!(rotated > 0, "{kind:?}: no seed starts with S/Z/O");
    }
    // a bag of only S/Z/O pieces is rotated once per piece and stays as it was
    let all_szo = (1..2000)
        .find(|&s| {
            PieceQueue::new(BagType::Pairs, s, false, false).pieces()[..6]
                .iter()
                .all(|&p| szo(p))
        })
        .expect("a pairs bag of two S/Z/O pieces");
    assert_eq!(
        PieceQueue::new(BagType::Pairs, all_szo, true, false).pieces(),
        PieceQueue::new(BagType::Pairs, all_szo, false, false).pieces()
    );
}
