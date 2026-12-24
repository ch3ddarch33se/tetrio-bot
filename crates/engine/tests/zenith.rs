//! Quick Play 2 / Zenith (NOTES.md §2.9). Expected values are worked out by hand from the TETR.IO client functions
//! cited in `zenith.rs` (QP digest sections in the comments).

use std::sync::Arc;
use std::time::Instant;

use tb_engine::attack::base_attack;
use tb_engine::bag::Bag;
use tb_engine::game::Game;
use tb_engine::garbage;
use tb_engine::movegen::{self, GenOpts, Placement};
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::spawn_state;
use tb_engine::presets::{preset, preset_names};
use tb_engine::versus::{Match, MatchEvent};
use tb_engine::zenith::{
    floor_level, garbage_params, height_multiplier, speed_cap, windup_parts, with_mods,
    ZenithState, FLOOR_DISTANCE,
};
use tb_engine::*;

fn qp() -> RuleConfig {
    preset("quick-play").unwrap()
}

fn qp_with(mods: &[ZenithMod]) -> RuleConfig {
    with_mods(qp(), mods)
}

/// A seat's run and its game, stepped one frame at a time as `versus::Match` does.
struct Seat {
    z: ZenithState,
    g: Game,
    f: u32,
}

impl Seat {
    fn new(rules: RuleConfig) -> Self {
        let rules = Arc::new(rules);
        Seat {
            z: ZenithState::new(&rules),
            g: Game::new(Arc::clone(&rules), 7),
            f: 0,
        }
    }

    fn step(&mut self) {
        self.f += 1;
        self.g.advance_to(self.f);
        self.z.frame(self.f, &mut self.g);
    }

    fn run_to(&mut self, f: u32) {
        while self.f < f {
            self.step();
        }
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

// NOTES.md §2.9: floor f starts at FloorDistance[f-1]
#[test]
fn floor_thresholds() {
    assert_eq!(floor_level(0.0), 1);
    assert_eq!(floor_level(49.999), 1);
    assert_eq!(floor_level(50.0), 2);
    assert_eq!(floor_level(149.9), 2);
    assert_eq!(floor_level(150.0), 3);
    assert_eq!(floor_level(300.0), 4);
    assert_eq!(floor_level(450.0), 5);
    assert_eq!(floor_level(650.0), 6);
    assert_eq!(floor_level(850.0), 7);
    assert_eq!(floor_level(1100.0), 8);
    assert_eq!(floor_level(1349.0), 8);
    assert_eq!(floor_level(1350.0), 9);
    assert_eq!(floor_level(1650.0), 10);
    assert_eq!(floor_level(99999.0), 10);
    assert_eq!(FLOOR_DISTANCE[10], f64::INFINITY);
    // the run enters floor 1 on its first frame and the gravity grace starts (glock 240; NOTES.md §2.9)
    let mut s = Seat::new(qp());
    assert_eq!(s.z.floor(), 0);
    s.step();
    assert_eq!(s.z.floor(), 1);
    // Fall ran before zthm.Update in frame 1, so glock is still 240 after it
    assert_eq!(s.g.glock(), 240.0);
    assert_eq!(s.g.effective_gravity(), 0.0);
}

// NOTES.md §2.9: decay m(t²+t)/3600 unless locked, demotion refunds 4(t−1), promotion costs 4t and locks decay for
// max(60, 60·(5 − fatigue)) frames
#[test]
fn rank_promotion_decay_and_demotion() {
    let mut s = Seat::new(qp());
    s.z.give_climb_points(4.01);
    s.step(); // f1: decay 3·2/3600 then 4.00833 >= 4 promotes
    assert_eq!(s.z.rank().floor(), 2.0);
    assert!(close(s.z.climb_points(), 4.01 - 6.0 / 3600.0 - 4.0));
    assert_eq!(s.z.rank_locked_until(), 1 + 300);
    assert_eq!(s.z.promotion_fatigue(), 1);
    assert!(close(s.z.rank(), 2.0 + s.z.climb_points() / 8.0));
    let pts = s.z.climb_points();
    s.run_to(300); // locked: no decay
    assert_eq!(s.z.climb_points(), pts);
    s.run_to(301); // t = 2: 3·6/3600 = 0.005
    assert!(close(s.z.climb_points(), pts - 0.005));
    s.run_to(302); // negative: demote to 1 with +4·(2−1)
    assert_eq!(s.z.rank().floor(), 1.0);
    assert!(close(s.z.climb_points(), pts - 0.010 + 4.0));
    // at rank 1 a negative balance is clamped to 0
    let mut s = Seat::new(qp());
    s.step();
    assert_eq!(s.z.climb_points(), 0.0);
    assert_eq!(s.z.rank(), 1.0);
}

#[test]
fn rank_lock_shrinks_with_promotion_fatigue_and_resets() {
    let mut s = Seat::new(qp());
    // each frame: exactly enough for the next promotion plus 0.01 (decay only on frame 1, before the first lock)
    let expected_lock = [300, 240, 180, 120, 60, 60];
    for (k, &lock) in expected_lock.iter().enumerate() {
        let t = k as f64 + 1.0;
        let extra = if k == 0 { 0.01 + 6.0 / 3600.0 } else { 0.0 };
        s.z.give_climb_points(4.0 * t + extra);
        s.step();
        assert_eq!(s.z.rank().floor(), t + 1.0, "promotion {k}");
        assert_eq!(s.z.rank_locked_until(), s.f as i64 + lock, "promotion {k}");
        assert_eq!(s.z.promotion_fatigue(), k as u32 + 1);
    }
    // a promotion that leaves >= 2(t−1) points resets the fatigue (t = 8 after it: 2·7 = 14)
    s.z.give_climb_points(4.0 * 7.0 + 14.0);
    s.step();
    assert_eq!(s.z.rank().floor(), 8.0);
    assert_eq!(s.z.promotion_fatigue(), 0);
}

// NOTES.md §2.9: passive climb 0.25·rank m/s times the speed cap; it stalls 1 m below the next floor; an award
// that would leave the player 0..=2 m below the floor adds 3 m
#[test]
fn passive_climb_stalls_below_a_floor_and_the_cutoff_bump() {
    assert_eq!(speed_cap(0.0), 1.0);
    assert!(close(speed_cap(44.0), 1.0));
    assert!(close(speed_cap(46.0), 0.6 - 0.2 + 0.2));
    assert!(close(speed_cap(46.0), (50.0 - 46.0) / 5.0 - 0.2));
    assert_eq!(speed_cap(49.0), 0.0);
    assert_eq!(speed_cap(49.5), 0.0);
    assert!(close(speed_cap(1640.0), 1.0));

    let mut s = Seat::new(qp());
    s.step();
    assert!(close(s.z.altitude(), 0.25 / 60.0));
    s.z.give_bonus(48.9);
    s.run_to(1200);
    let stalled = s.z.altitude();
    assert!((49.0..49.05).contains(&stalled), "stalled at {stalled}");
    assert_eq!(s.z.bonus_remaining(), 0.0);
    s.run_to(2400);
    assert_eq!(
        s.z.altitude(),
        stalled,
        "no passive climb within 1 m of the floor"
    );
    assert_eq!(s.z.floor(), 1);
    // a clear (unsent, 0 m) lands 0..=2 m below the floor: +3 m
    s.z.award_lines(1, false);
    assert_eq!(s.z.bonus_remaining(), 3.0);
    s.run_to(2600);
    assert!(close(s.z.altitude(), stalled + 3.0) || s.z.altitude() > stalled + 3.0);
    assert_eq!(s.z.floor(), 2);

    // far from a floor: a send climbs 0.25·rank per line and nothing more
    let mut s = Seat::new(qp());
    s.step();
    s.z.award_lines(2, true);
    assert_eq!(s.z.bonus_remaining(), 0.5);
    assert!(close(s.z.climb_points(), 2.05));
    s.z.award_kill();
    assert_eq!(s.z.bonus_remaining(), 0.5 + 3.75);
    // a kill the server marks `wasSnowball` (2025-12 event builds): 8 seconds of climb, 0.25·1·8 = 2 m
    s.z.award_snowball_kill();
    assert_eq!(s.z.bonus_remaining(), 0.5 + 3.75 + 2.0);
}

// NOTES.md §2.9: x = (expert ? .05 : .03)·floor + (messy ? .25 : 0)
#[test]
fn per_floor_garbage_parameters() {
    let normal = qp();
    let p = garbage_params(&normal, 1, 0);
    assert!(close(p.messiness_change, 0.075));
    assert!(close(p.tank_messiness_inner, 0.03));
    assert!(p.messiness_center);
    assert_eq!(p.favor, 30.0);
    assert_eq!(p.phase, 150);
    let p = garbage_params(&normal, 5, 0);
    assert!(p.messiness_center);
    let p = garbage_params(&normal, 6, 0);
    assert!(!p.messiness_center);
    let p = garbage_params(&normal, 10, 0);
    assert!(close(p.messiness_change, 0.75));
    assert!(close(p.tank_messiness_inner, 0.3));
    assert!(!p.messiness_center);
    assert_eq!(p.favor, 3.0);
    assert_eq!(p.phase, 15);

    let expert = qp_with(&[ZenithMod::Expert]);
    let p = garbage_params(&expert, 1, 0);
    assert!(close(p.messiness_change, 0.125));
    assert!(close(p.tank_messiness_inner, 0.05));
    assert!(p.messiness_center);
    assert_eq!(p.favor, -3.0);
    assert_eq!(p.phase, 60);
    let p = garbage_params(&expert, 2, 0);
    assert!(p.messiness_center);
    // .05 × 3 = 0.15000000000000002 in doubles (as in the client): above .15, so not centred
    let p = garbage_params(&expert, 3, 0);
    assert!(!p.messiness_center);
    let p = garbage_params(&expert, 10, 0);
    assert!(close(p.messiness_change, 1.25));
    assert_eq!(p.favor, -30.0);
    assert_eq!(p.phase, 6);

    let messy = qp_with(&[ZenithMod::Messy]);
    let p = garbage_params(&messy, 1, 0);
    assert!(close(p.messiness_change, 0.7));
    assert!(close(p.tank_messiness_inner, 0.28));
    assert!(!p.messiness_center);
    assert_eq!(p.favor, 5.0);
    assert_eq!(p.phase, 150);

    // grace lowers the tank messiness (not under Messy): change − 0.0375·g, inner − 0.015·g, floored at 0
    let p = garbage_params(&normal, 10, 4);
    assert!(close(p.messiness_change, 0.75));
    assert!(close(p.tank_messiness_change, 0.75 - 0.15));
    assert!(close(p.tank_messiness_inner, 0.3 - 0.06));
    let p = garbage_params(&normal, 1, 18);
    assert_eq!(p.tank_messiness_change, 0.0);
    assert_eq!(p.tank_messiness_inner, 0.0);
    let p = garbage_params(&messy, 1, 18);
    assert!(close(p.tank_messiness_change, 0.7));
}

// NOTES.md §2.9: grace += min(18 − grace, amt) per attack entering the queue; −1 every 60·G[floor] frames after it
#[test]
fn targeting_grace_gain_and_decay() {
    // senders at 100 m, above the receiver: height multiplier 1
    let mut s = Seat::new(qp());
    s.run_to(9);
    s.z.receive(1, 3, 100.0, 10, &mut s.g);
    s.step(); // f10: merged and queued
    assert_eq!(s.g.pending_garbage(), 3);
    assert_eq!(s.z.grace(), 3);
    // floor 1: 3.8 s = 228 frames
    s.run_to(237);
    assert_eq!(s.z.grace(), 3);
    s.run_to(238);
    assert_eq!(s.z.grace(), 2);
    s.run_to(465);
    assert_eq!(s.z.grace(), 2);
    s.run_to(466);
    assert_eq!(s.z.grace(), 1);

    // capped at 18; chunks of different senders in one frame are not merged
    let mut s = Seat::new(qp());
    s.run_to(9);
    for sender in 1..=5 {
        s.z.receive(sender, 4, 100.0, 10, &mut s.g);
    }
    s.step();
    assert_eq!(s.g.pending_garbage(), 20);
    assert_eq!(s.z.grace(), 18);
    // above 8 grace an attack is reduced 5% per point: 4 × (1 − 0.05·10) = 2
    s.z.receive(1, 4, 100.0, 11, &mut s.g);
    s.step();
    assert_eq!(s.g.pending_garbage(), 22);
}

// An attack is queued when it arrives (active, cancellable, in caution) and only then travels `garbagespeed` frames;
// the travel's end starts its phases: caution, danger after one phase, spawn after the second.
// src: TETR.IO client AddPendingGarbage (`active = n.active ?? (cid == null)`, status "caution" when delay >= 1),
// IncomingAttack (`WaitFrames(garbagespeed, "incoming-attack-hit")`), IncomingAttackHit (`m(o.id)`)
#[test]
fn an_arriving_attack_travels_after_it_is_queued() {
    let mut s = Seat::new(qp());
    let speed = s.g.rules().garbage.speed as u32;
    let phase = garbage_params(&qp(), 1, 0).phase as u32;
    s.run_to(9);
    s.z.receive(1, 3, 100.0, 10, &mut s.g);
    s.step(); // f10: merged and queued
    let seg = s.g.garbage().segments()[0];
    assert!(seg.active);
    assert_eq!(seg.status, garbage::SegmentStatus::Caution);
    assert_eq!(seg.hit_frame, Some(10 + speed));
    let ready = 10 + speed + 2 * phase;
    s.run_to(10 + speed + phase - 1);
    assert_eq!(
        s.g.garbage().segments()[0].status,
        garbage::SegmentStatus::Caution
    );
    s.run_to(10 + speed + phase);
    assert_eq!(
        s.g.garbage().segments()[0].status,
        garbage::SegmentStatus::Danger
    );
    s.run_to(ready - 1);
    assert!(!s.g.garbage().segments()[0].is_ready());
    s.run_to(ready);
    assert!(s.g.garbage().segments()[0].is_ready());
}

// NOTES.md §2.9: s = 3000, A = 1000 ⇒ c = max(1000, 2000) = 2000, 1 + 0.004·1000²/5000 = 1.8
#[test]
fn receive_height_multiplier() {
    assert!(close(height_multiplier(3000.0, 1000.0), 1.8));
    assert_eq!(
        height_multiplier(500.0, 0.0),
        1.0 + 0.004 * 500.0 * 500.0 / 500.0
    );
    assert_eq!(height_multiplier(1000.0, 1500.0), 1.0);
    assert_eq!(height_multiplier(0.0, 0.0), 1.0);
    // sender above 3500 counts as 3500
    assert!(close(
        height_multiplier(6000.0, 5000.0),
        1.0 + 0.004 * 2500.0 * 2500.0 / 9500.0
    ));
}

// NOTES.md §2.9: a merged attack of 21 lines winds up as 4+4+4+4 (5 dropped); part k enters 60 + 30k frames later and
// the window lasts 120 + 30·4 frames
#[test]
fn windup_split_and_timing() {
    assert_eq!(windup_parts(21, 0.0, false), ([4, 4, 4, 4], 4));
    assert_eq!(windup_parts(9, 0.0, false), ([4, 4, 1, 0], 3));
    assert_eq!(windup_parts(21, 0.0, true), ([8, 8, 5, 0], 3));
    // 4600 m: 16 + floor(1100/500) = 18 ⇒ [4, 4, 5, 5]
    assert_eq!(windup_parts(21, 4600.0, false), ([4, 4, 5, 5], 4));

    let mut s = Seat::new(qp());
    s.run_to(99);
    for _ in 0..5 {
        s.z.receive(1, 4, 100.0, 100, &mut s.g);
    }
    s.z.receive(1, 1, 100.0, 100, &mut s.g);
    s.step(); // f100: 21 merged ⇒ windup
    assert_eq!(s.g.pending_garbage(), 0);
    assert_eq!(s.z.windup_until(), 100 + 240);
    assert_eq!(
        s.z.windup_parts(),
        vec![(160, 4), (190, 4), (220, 4), (250, 4)]
    );
    // the windup parts and their grace
    for (f, pending) in [(159, 0), (160, 4), (189, 4), (190, 8), (220, 12), (250, 16)] {
        s.run_to(f);
        assert_eq!(s.g.pending_garbage(), pending, "frame {f}");
    }
    assert_eq!(s.z.grace(), 16);
    assert!(s.z.windup_parts().is_empty());

    // a second windup inside the window waits for its end and extends it
    let mut s = Seat::new(qp());
    s.run_to(99);
    s.z.receive(1, 8, 100.0, 100, &mut s.g);
    s.step();
    assert_eq!(s.z.windup_until(), 100 + 120 + 60);
    s.z.receive(2, 8, 100.0, 101, &mut s.g);
    s.step();
    assert_eq!(s.z.windup_until(), 280 + 180);
    assert_eq!(
        s.z.windup_parts(),
        vec![(160, 4), (190, 4), (280, 4), (280, 4)]
    );
    // the frames the parts enter at, the deferred ones included, with their phase length
    let d = garbage_params(&qp(), s.z.floor(), s.z.grace()).phase;
    let arrivals = vec![(160, 4, d), (190, 4, d), (340, 4, d), (370, 4, d)];
    assert_eq!(s.z.windup_arrivals(), arrivals);
    s.run_to(280);
    assert_eq!(s.z.windup_parts(), vec![(340, 4), (370, 4)]);
    assert_eq!(s.z.windup_arrivals(), arrivals[2..]);
    s.run_to(370);
    assert_eq!(s.g.pending_garbage(), 16);
    let segs = s.g.garbage().segments();
    assert_eq!(
        segs.iter().map(|g| (g.amount, g.delay)).collect::<Vec<_>>(),
        arrivals.iter().map(|a| (a.1, a.2)).collect::<Vec<_>>()
    );
}

// NOTES.md §2.9: the zenith bag is a 7-bag plus sickness extras (thresholds doubled under Volatile), and the first bag
// generated at a sickness of 40 or more (not doubled) starts with the I5
// src: TETR.IO client PopulateBag case "zenith" (`a = zenith_volatile ? 2 : 1`, `o >= 20 * a && i.push("o")`, …,
// `n = [...s, ...i], o >= 40 && !t.zenith.hasseenI5 && (t.zenith.hasseenI5 = !0, n.unshift("i5"))`)
#[test]
fn sickness_bag_extras() {
    let count = |bag: &[Piece], ps: &[Piece]| bag.iter().filter(|p| ps.contains(p)).count();
    for (streak, volatile, len, o, lj, sz, ti) in [
        (0, false, 7, 1, 2, 2, 2),
        (19, false, 7, 1, 2, 2, 2),
        (20, false, 8, 2, 2, 2, 2),
        (30, false, 9, 2, 3, 2, 2),
        (40, false, 10, 2, 3, 3, 2),
        (50, false, 12, 2, 4, 3, 3),
        (60, false, 13, 2, 4, 4, 3),
        (500, false, 13, 2, 4, 4, 3),
        (39, true, 7, 1, 2, 2, 2),
        (40, true, 8, 2, 2, 2, 2),
        (79, true, 9, 2, 3, 2, 2),
        (120, true, 13, 2, 4, 4, 3),
    ] {
        let level = format!("sickness {streak}, volatile {volatile}");
        for seed in 1..20 {
            let mut bag = Bag::new(BagType::Zenith, seed);
            bag.set_sickness(streak, volatile);
            let mut out = Vec::new();
            bag.next_into(&mut out);
            // the I5 heads the first bag generated at 40 or more, then never again
            if streak >= 40 {
                assert_eq!(out.remove(0), Piece::I5, "{level}");
                let mut again = Vec::new();
                for _ in 0..5 {
                    bag.next_into(&mut again);
                }
                assert!(!again.contains(&Piece::I5), "{level}");
            }
            assert!(!out.contains(&Piece::I5), "{level}");
            assert_eq!(out.len(), len, "{level}");
            assert_eq!(count(&out, &[Piece::O]), o, "level {level}");
            assert_eq!(count(&out, &[Piece::L, Piece::J]), lj, "level {level}");
            assert_eq!(count(&out, &[Piece::S, Piece::Z]), sz, "level {level}");
            assert_eq!(count(&out, &[Piece::T, Piece::I]), ti, "level {level}");
            // the first seven are a whole shuffled bag
            let mut first = out[..7].to_vec();
            first.sort_by_key(|&p| p as u8);
            assert_eq!(first, Piece::ALL.to_vec());
        }
    }
}

// NOTES.md §2.9: unclearable lines and receive-multiplier bumps; targeting factor +1 at 3 / 5 / 7 min (NOTES.md §2.9)
#[test]
fn fatigue_schedule() {
    for volatile in [false, true] {
        let rules = if volatile {
            qp_with(&[ZenithMod::Volatile])
        } else {
            qp()
        };
        let base = rules.garbage.receive_multiplier;
        let bump = if volatile { 0.5 } else { 0.25 };
        let mut s = Seat::new(rules);
        let lines = |s: &Seat| s.g.board().perma_rows().count_ones();
        let checks: [(u32, u32, f64, f64); 16] = [
            (10799, 0, 0.0, 3.0),
            (10800, 0, 0.0, 4.0),
            (18000, 0, 0.0, 5.0),
            (25200, 0, 0.0, 6.0),
            (28799, 0, 0.0, 6.0),
            (28800, 1, 0.0, 6.0),
            (28829, 1, 0.0, 6.0),
            (28830, 2, 0.0, 6.0),
            (32399, 2, 0.0, 6.0),
            (32400, 2, 1.0, 6.0),
            (36060, 5, 1.0, 6.0),
            (39599, 5, 1.0, 6.0),
            (39600, 5, 2.0, 6.0),
            (43260, 8, 2.0, 6.0),
            (43310, 9, 2.0, 6.0),
            (43360, 10, 2.0, 6.0),
        ];
        for (f, n, bumps, tf) in checks {
            s.run_to(f);
            assert_eq!(lines(&s), n, "frame {f}");
            assert!(
                close(s.z.receive_multiplier(), base + bumps * bump),
                "frame {f}"
            );
            assert_eq!(s.z.targeting_factor(), tf, "frame {f}");
        }
        assert_eq!(s.g.board().unclearable_rows(), 0b11_1111_1111);
        s.run_to(50000);
        assert_eq!(lines(&s), 10);
    }
}

// NOTES.md §2.9: option changes per mod
#[test]
fn mod_option_deltas() {
    let base = qp();
    let same_but_mods = |m: ZenithMod| {
        let r = qp_with(&[m]);
        assert_eq!(r.mods, vec![m]);
        let mut r2 = r.clone();
        r2.mods.clear();
        r2
    };
    let mut e = base.clone();
    e.garbage.entry = GarbageEntry::Instant;
    assert_eq!(same_but_mods(ZenithMod::Expert), e);
    let mut e = base.clone();
    e.hold = false;
    assert_eq!(same_but_mods(ZenithMod::NoHold), e);
    let mut e = base.clone();
    e.garbage.receive_multiplier = 2.0;
    e.garbage.cancel_multiplier = 2.0;
    assert_eq!(same_but_mods(ZenithMod::Volatile), e);
    let mut e = base.clone();
    e.spins = SpinRule::AllPlus;
    assert_eq!(same_but_mods(ZenithMod::AllSpin), e);
    let mut e = base.clone();
    e.gravity.increase = 0.001;
    assert_eq!(same_but_mods(ZenithMod::Gravity), e);
    for m in [
        ZenithMod::Messy,
        ZenithMod::DoubleHole,
        ZenithMod::Invisible,
        ZenithMod::InvisibleReversed,
    ] {
        assert_eq!(same_but_mods(m), base);
    }
    let mut e = base.clone();
    e.gravity = Ramp::new(0.0, 0.0, 0);
    assert_eq!(same_but_mods(ZenithMod::GravityReversed), e);
    // every implemented mod that combines with the others
    let combinable: Vec<ZenithMod> = ZenithMod::IMPLEMENTED
        .into_iter()
        .filter(|m| !m.is_reversed())
        .collect();
    let all = qp_with(&combinable);
    all.validate().unwrap();
    assert!(all.has_mod(ZenithMod::Invisible));
    // the mod flags do nothing outside Quick Play
    let custom = RuleConfig {
        mods: vec![ZenithMod::Expert],
        ..RuleConfig::default()
    };
    assert!(!custom.has_mod(ZenithMod::Expert));
    assert!(custom.validate().is_err());

    // the QP-only +1 on a single that does not continue a combo (NOTES.md §2.9), not under Expert
    assert_eq!(base_attack(&base, 1, Spin::None, Piece::I, 0, 0, 0).0, 1.0);
    assert_eq!(base_attack(&base, 2, Spin::None, Piece::I, 0, 0, 0).0, 1.0);
    let expert = qp_with(&[ZenithMod::Expert]);
    assert_eq!(
        base_attack(&expert, 1, Spin::None, Piece::I, 0, 0, 0).0,
        0.0
    );
    assert_eq!(
        base_attack(&RuleConfig::default(), 1, Spin::None, Piece::I, 0, 0, 0).0,
        0.0
    );
}

// Any reversed mod (the client tests `zenith_mods[0].includes("_reversed")`): no QP single bonus, the garbage phase
// table `[75, 75, 75, 75, 75, 75, 75, 60, 45, 30, 15][floor]` (not Expert; 75 for Messy, Volatile and Double Hole
// reversed), no danger targeting-factor change. Gravity reversed: g 0 until the first floor change, then 20 with
// the lock delay `GRLockDelay[floor]`.
// src: TETR.IO client AnnounceLines case 1, ZenithManager.Update (`garbagephase = …`, danger `if (!(zenith_expert ||
// … includes("_reversed")))`, floor change `"gravity_reversed" === zenith_mods[0] && (S.g = 20, locktime =
// fe.GRLockDelay[a])`, `GRLockDelay = [0, 24, 22, 20, 18, 16, 15, 14, 13, 12, 11]`)
#[test]
fn reversed_mods_phase_danger_single_and_gravity() {
    let rev = qp_with(&[ZenithMod::InvisibleReversed]);
    rev.validate().unwrap();
    assert_eq!(base_attack(&rev, 1, Spin::None, Piece::I, 0, 0, 0).0, 0.0);
    let phases: Vec<u16> = (1..=10).map(|f| garbage_params(&rev, f, 0).phase).collect();
    assert_eq!(phases, [75, 75, 75, 75, 75, 75, 60, 45, 30, 15]);

    // a stack in the top five visible rows: danger lowers the targeting factor, not under a reversed mod
    let tall = Board::from_strings(&vec!["#########."; 17]);
    for (rules, factor) in [(qp(), 1.5), (rev.clone(), 3.0)] {
        let mut s = Seat::new(rules);
        s.g.set_board(tall.clone());
        s.run_to(15);
        assert_eq!(s.z.targeting_factor(), factor);
    }

    let grav = qp_with(&[ZenithMod::GravityReversed]);
    grav.validate().unwrap();
    let mut s = Seat::new(grav);
    assert_eq!(s.g.gravity(), 0.0);
    s.step();
    assert_eq!((s.g.gravity(), s.g.lock_delay()), (20.0, 24.0));
    s.z.give_bonus(60.0);
    s.run_to(100);
    assert_eq!(s.z.floor(), 2);
    assert_eq!((s.g.gravity(), s.g.lock_delay()), (20.0, 22.0));
}

// A match that locks placements runs no Controller, so it runs the frame's Fall itself: the gravity grace runs
// down one frame per frame with a piece in play, and 20G (Gravity reversed: gravity 20 from frame 1, glock 240)
// starts once it is gone; a seat whose game already ran the frame (a realtime Controller) is not lowered twice.
// src: TETR.IO client Fall (`r = GetEffectiveGravity() * e`, `glock -= e`), Is20G (`GetEffectiveGravity() >= t`),
// ZenithManager.Update (floor 1 ⇒ `glock = 240`, after the Fall of the frame)
#[test]
fn a_match_runs_the_gravity_grace_down() {
    let mut m = Match::new(Arc::new(qp_with(&[ZenithMod::GravityReversed])), 2, 7);
    m.advance_to(1);
    assert_eq!(m.game(0).glock(), 240.0);
    m.advance_to(61);
    assert_eq!(m.game(0).glock(), 180.0);
    assert_eq!(m.game(0).effective_gravity(), 0.0);
    // seat 1 runs frame 62 ahead of the match, as a Controller does (its own Fall included)
    m.game_mut(1).advance_to(62);
    m.game_mut(1).lower_glock(1.0);
    m.advance_to(62);
    assert_eq!((m.game(0).glock(), m.game(1).glock()), (179.0, 179.0));
    m.advance_to(241);
    assert_eq!(m.game(0).glock(), 0.0);
    assert_eq!(m.game(0).effective_gravity(), 20.0);
    // 20G from here: the next piece spawns at the floor
    let mut ps = Vec::new();
    let g = m.game(0);
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    movegen::generate(g.board(), g.rules(), g.current().unwrap(), opts, &mut ps);
    m.lock(0, ps[0], true).unwrap();
    m.advance_to(m.frame() + 10);
    let g = m.game(0);
    let cur = g.current().unwrap();
    assert_eq!(cur, drop_to_floor(g.board(), g.rules(), cur));
    assert!(cur.y < spawn_state(g.rules(), cur.piece).y);
}

#[test]
fn validate_rejects_duplicate_reversed_and_duo_mods() {
    let errs = qp_with(&[ZenithMod::Expert, ZenithMod::Expert])
        .validate()
        .unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("mods[1]") && e.contains("twice")),
        "{errs:?}"
    );
    for m in [ZenithMod::Duo, ZenithMod::DuoReversed] {
        let errs = qp_with(&[m]).validate().unwrap_err();
        assert!(
            errs.iter()
                .any(|e| e.contains("not supported") && e.contains("duo_reversed")),
            "{errs:?}"
        );
    }
    // every other mod, reversed ones alone
    for m in ZenithMod::IMPLEMENTED {
        assert_eq!(qp_with(&[m]).validate(), Ok(()), "{m:?}");
    }
    // a reversed mod is played alone (the client reads it as `zenith_mods[0]`)
    let errs = qp_with(&[ZenithMod::Messy, ZenithMod::InvisibleReversed])
        .validate()
        .unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("mods[1]") && e.contains("alone")),
        "{errs:?}"
    );
    let mut r = qp();
    r.garbage.passthrough = Passthrough::Zero;
    assert!(r.validate().is_err());
    // the five garbage options Quick Play recomputes per floor: only the preset's values are accepted
    type Edit = fn(&mut RuleConfig);
    let edits: [(&str, Edit); 5] = [
        ("messiness_change", |r| r.garbage.messiness_change = 0.5),
        ("messiness_inner", |r| r.garbage.messiness_inner = 0.5),
        ("messiness_center", |r| r.garbage.messiness_center = true),
        ("favor", |r| r.garbage.favor = 10.0),
        ("phase", |r| r.garbage.phase = 30),
    ];
    for (name, edit) in edits {
        let mut r = qp_with(&[ZenithMod::Messy]);
        edit(&mut r);
        let errs = r.validate().unwrap_err();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].starts_with(&format!(
                "garbage.{name}: mode \"quickplay\" sets it per floor"
            )),
            "{errs:?}"
        );
        // the same values are fine outside Quick Play
        let mut v = preset("tetra-league-s2").unwrap();
        edit(&mut v);
        assert_eq!(v.validate(), Ok(()), "{name}");
    }
    let json =
        serde_json::to_string(&qp_with(&[ZenithMod::NoHold, ZenithMod::DoubleHole])).unwrap();
    assert!(
        json.contains("\"nohold\"") && json.contains("\"doublehole\""),
        "{json}"
    );
}

// fatigue and wound lines: unclearable rows are skipped by line clears and all-clear detection; garbage enters
// above them. A closed wound row is full (client: hole cells "gb", the rest "gbd"); it opens later.
// src: TETR.IO client AnnounceLines (wound `PushLine({pos: "gbd", neg: "gb", …})`), ProgressActor "wound_timer"
#[test]
fn unclearable_rows_on_the_board() {
    let mut b = Board::new(10, 20);
    b.insert_unclearable_row(true);
    assert_eq!(b.row(0), 0x3FF);
    assert!(b.all_clear());
    assert_eq!(b.clear_lines(), (0, 0));
    assert_eq!(b.row(0), 0x3FF);
    // a wound row goes above the perma rows, garbage above every unclearable row
    let at = b.insert_unclearable_row(false);
    assert_eq!(at, 1);
    assert_eq!(b.row(1), 0x3FF);
    let at = b.insert_garbage_row(b.hole_mask(5, 1));
    assert_eq!(at, 2);
    assert_eq!(b.unclearable_rows(), 0b011);
    assert_eq!(b.perma_rows(), 0b001);
    assert!(!b.all_clear());
    // a second fatigue line enters at the bottom
    b.insert_unclearable_row(true);
    assert_eq!(b.perma_rows(), 0b011);
    assert_eq!(b.unclearable_rows(), 0b111);
    assert_eq!(b.row(2), 0x3FF);
    // the wound opens: an ordinary garbage row with its hole
    b.open_unclearable_row(2, 1 << 3);
    assert_eq!(b.unclearable_rows(), 0b011);
    assert_eq!(b.row(2), 0x3FF & !(1 << 3));
    // filling the opened row's hole clears it; the perma rows stay
    let mut full = Board::new(10, 20);
    full.insert_unclearable_row(true);
    full.insert_garbage_row(full.hole_mask(0, 1));
    full.place(&[(0, 0), (0, 1), (0, 2), (0, 3)], 0, 1);
    let (lines, _) = full.clear_lines();
    assert_eq!(lines, 1);
    assert_eq!(full.perma_rows(), 1);
}

/// Placement score of a greedy bot: lines cleared first, then few holes and a low top (ties broken at random).
fn greedy_score(board: &Board, rules: &RuleConfig, p: Placement) -> i32 {
    let cs = tb_engine::piece::cells(rules.kickset, p.state.piece, p.state.rot);
    let mut b = board.clone();
    b.place(cs, p.state.x, p.state.y);
    let top = cs
        .iter()
        .map(|&(_, dy)| (p.state.y + dy) as i32)
        .max()
        .unwrap_or(0);
    let (lines, _) = b.clear_lines();
    let mut holes = 0;
    for x in 0..b.width() as i32 {
        let h = (0..b.height() as i32).rev().find(|&y| b.occupied(x, y));
        if let Some(h) = h {
            holes += (0..h).filter(|&y| !b.occupied(x, y)).count() as i32;
        }
    }
    100 * lines as i32 - 8 * holes - top - b.stack_height() as i32
}

/// A legal placement for every seat that has a piece (random, or the greedy bot's best); returns the locks made.
fn play_step(m: &mut Match, rng: &mut u64, placements: &mut Vec<Placement>, greedy: bool) -> u32 {
    let mut locks = 0;
    for p in 0..m.players() {
        let g = m.game(p);
        let Some(cur) = g.current() else { continue };
        if g.outcome().is_some() {
            continue;
        }
        let opts = GenOpts {
            twenty_g: g.rules().gravity_may_20g && g.gravity() >= g.board().height() as f64,
            no_soft_drop: false,
        };
        movegen::generate(g.board(), g.rules(), cur, opts, placements);
        if placements.is_empty() {
            continue;
        }
        *rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut pick = placements[(*rng >> 33) as usize % placements.len()];
        if greedy {
            let best = |q: &Placement| greedy_score(g.board(), g.rules(), *q);
            let top = placements.iter().map(best).max().unwrap();
            let ties: Vec<Placement> = placements
                .iter()
                .copied()
                .filter(|q| best(q) == top)
                .collect();
            pick = ties[(*rng >> 33) as usize % ties.len()];
        }
        m.lock(p, pick, true).expect("generated placement");
        locks += 1;
    }
    locks
}

/// How one 8-bot match ended.
#[derive(Debug, PartialEq)]
struct MatchEnd {
    frame: u32,
    ranks: Vec<Option<u8>>,
    altitudes: Vec<f64>,
    locks: u32,
    chunks: Vec<u16>,
    tanked: u32,
}

/// One 8-bot match of greedy bots (5 pieces per second) to the end.
fn run_match(seed: u32) -> MatchEnd {
    let mut m = Match::new(Arc::new(qp()), 8, seed);
    m.record_events(true);
    let mut rng = seed as u64;
    let mut placements = Vec::new();
    let mut locks = 0;
    while !m.finished() && m.frame() < 200_000 {
        locks += play_step(&mut m, &mut rng, &mut placements, true);
        let f = m.frame() + 12;
        m.advance_to(f);
    }
    let (mut chunks, mut tanked) = (Vec::new(), 0);
    for e in m.events() {
        match e {
            MatchEvent::Attack { amount, .. } => chunks.push(amount),
            MatchEvent::Tank { lines, .. } => tanked += lines,
            _ => {}
        }
    }
    MatchEnd {
        frame: m.frame(),
        ranks: (0..8).map(|p| m.rank(p)).collect(),
        altitudes: (0..8).map(|p| m.zenith(p).unwrap().altitude()).collect(),
        locks,
        chunks,
        tanked,
    }
}

#[test]
fn eight_bot_quick_play_match_is_deterministic() {
    let a = run_match(12345);
    assert_eq!(a, run_match(12345));
    let mut ranks: Vec<u8> = a
        .ranks
        .iter()
        .map(|r| r.expect("every seat ranked"))
        .collect();
    ranks.sort();
    assert_eq!(ranks, (1..=8).collect::<Vec<u8>>());
    assert!(a.altitudes.iter().all(|&alt| alt > 0.0));
    assert!(a.locks > 8 && a.frame < 200_000);
    // attacks travel in chunks of at most 4 (NOTES.md §2.9) and some of them were tanked
    assert!(!a.chunks.is_empty() && a.chunks.iter().all(|&c| (1..=4).contains(&c)));
    assert!(a.tanked > 0);
}

/// Throughput: 8-bot Quick Play matches with random legal placements, 20 000 locks.
/// `cargo test -p tb-engine --release --test zenith -- --ignored --nocapture`
#[test]
#[ignore]
fn quick_play_throughput() {
    let rules = Arc::new(qp());
    let mut placements = Vec::new();
    let (mut locks, mut seed, mut rng) = (0u32, 1u32, 99u64);
    let start = Instant::now();
    while locks < 20_000 {
        let mut m = Match::new(Arc::clone(&rules), 8, seed);
        seed += 1;
        while !m.finished() && locks < 20_000 {
            locks += play_step(&mut m, &mut rng, &mut placements, false);
            let f = m.frame() + 12;
            m.advance_to(f);
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "quick play 8 bots: {locks} locks in {secs:.3} s = {:.0} locks/s ({} matches)",
        locks as f64 / secs,
        seed - 1
    );
}

/// Hard-drops seat `s`'s current piece straight down at frame `f` on an empty board (no clear, no spin).
fn plain_drop(g: &mut Game, f: u32) {
    g.set_board(Board::new(10, 20));
    let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, f, true);
}

// Every garbage line that rises lowers the cancelling sickness by 3 and restarts the stale clock, for continuous
// entry (ProcessGarbageARE) and delayed entry ("push-garbage-line") as for instant entry (TakeAllDamage).
// src: TETR.IO client ProcessGarbageARE (`y() || (…, cancelstreak = max(0, cancelstreak − 3), lasttanktime = frame,
// zenith.staletime = frame, zenith.stalepieces = 0, …)`), "push-garbage-line" timer (the same) (NOTES.md §2.9)
#[test]
fn entering_garbage_lowers_the_sickness() {
    for entry in [GarbageEntry::Continuous, GarbageEntry::Delayed] {
        let mut rules = qp();
        rules.garbage.entry = entry;
        let mut s = Seat::new(rules);
        // the stale clock: +5 at frame 1800
        s.run_to(1800);
        assert_eq!(s.g.zenith().unwrap().cancel_streak(), 5);
        s.z.receive(1, 2, 0.0, 1801, &mut s.g);
        s.run_to(1801);
        let pending = s.g.pending_garbage();
        assert!(pending >= 2, "{pending}");
        // ready after both phases (150 frames each on floor 1); a non-clearing lock tanks it
        s.run_to(2201);
        plain_drop(&mut s.g, 2201);
        assert_eq!(s.g.tanked(), pending);
        assert_eq!(s.g.board().garbage_rows(), 0, "{entry:?}: still entering");
        let z = s.g.zenith().unwrap();
        assert_eq!((z.cancel_streak(), z.stale_frame()), (5, 2201));
        let mut risen = 0;
        while risen < pending {
            s.step();
            let rows = s.g.board().garbage_rows() as u32;
            if rows > risen {
                risen = rows;
                let z = s.g.zenith().unwrap();
                assert_eq!(
                    z.cancel_streak(),
                    5u32.saturating_sub(3 * rows),
                    "{entry:?}"
                );
                assert_eq!((z.stale_frame(), z.stale_pieces()), (s.f, 0), "{entry:?}");
            }
            assert!(s.f < 2300, "{entry:?}: the lines never rose");
        }
    }
}

// All-Spin tracks every spin, minis included (IsSpin is set with ROTATION_SPIN for minis too): two line-less T-spin
// minis in a row are a dupe and push a wound line; a line-less mini between two equal clears breaks the repeat.
// src: TETR.IO client AnnounceLines (`(s || r) && zenith_allspin`, r = IsSpin(); `n = l ? "mini" : r ? "spin" :
// "none"`, dupe when `lastclearcount === s && ("none" both || same spin and piece)`), _InternalRotate (`flags |=
// ROTATION_SPIN | ("mini" === c && ROTATION_MINI)`), IsSpinMini (NOTES.md §2.9)
#[test]
fn all_spin_tracks_line_less_minis() {
    let rules = Arc::new(qp_with(&[ZenithMod::AllSpin]));
    let seed = (1..)
        .find(|&s| Game::new(Arc::clone(&rules), s).current().unwrap().piece == Piece::T)
        .unwrap();
    let mut g = Game::new(Arc::clone(&rules), seed);
    let mini = |g: &mut Game, f: u32| {
        g.set_board(Board::new(10, 20));
        let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        g.lock(s, Spin::Mini, f, true);
    };
    mini(&mut g, 1);
    assert_eq!(
        g.zenith().unwrap().last_clear(),
        Some((0, Piece::T, Spin::Mini))
    );
    let mut f = 2;
    while g.current().unwrap().piece != Piece::T {
        plain_drop(&mut g, f);
        f += 1;
    }
    assert!(g.zenith().unwrap().wounds().is_empty());
    mini(&mut g, f);
    assert_eq!(
        g.zenith().unwrap().wounds().len(),
        1,
        "the second mini is a dupe"
    );
    assert_eq!(g.board().unclearable_rows(), 1);

    // single, line-less mini, single: the second single is not a dupe
    let mut g = Game::new(Arc::clone(&rules), seed);
    clear_single(&mut g, 1, Spin::None);
    mini(&mut g, 2);
    clear_single(&mut g, 3, Spin::None);
    assert!(g.zenith().unwrap().wounds().is_empty());
    assert_eq!(g.board().unclearable_rows(), 0);
    // without the mini the repeat is a dupe
    let mut g = Game::new(Arc::clone(&rules), seed);
    clear_single(&mut g, 1, Spin::None);
    clear_single(&mut g, 2, Spin::None);
    assert_eq!(g.zenith().unwrap().wounds().len(), 1);
}

/// Locks the current piece (rotation 0) at frame `f` with `spin` as a single that completes the bottom clearable
/// row; a block above at x = 9 keeps it from being an all clear. The board's unclearable rows (closed wounds) stay
/// below it.
fn clear_single(g: &mut Game, f: u32, spin: Spin) -> tb_engine::game::LockResult {
    let cur = g.current().unwrap();
    let cs = piece::cells(g.rules().kickset, cur.piece, 0);
    let (dx, dy) = (
        -cs.iter().map(|c| c.0).min().unwrap(),
        -cs.iter().map(|c| c.1).min().unwrap(),
    );
    let mut row = 0x3ffu32;
    for c in cs.iter().filter(|c| c.1 + dy == 0) {
        row &= !(1 << (c.0 + dx));
    }
    let bottom: String = (0..10)
        .map(|x| if row >> x & 1 != 0 { '#' } else { '.' })
        .collect();
    let mut b = Board::from_strings(&[".........#", bottom.as_str()]);
    let wounds = g.board().unclearable_rows().count_ones();
    for _ in 0..wounds {
        b.insert_unclearable_row(false);
    }
    g.set_board(b);
    let s = PieceState {
        piece: cur.piece,
        rot: 0,
        x: dx,
        y: dy + wounds as i8,
    };
    let res = g.lock(s, spin, f, true);
    assert_eq!(res.lines, 1);
    res
}

// A wound row is full while closed. The clear that runs its countdown out leaves it closed (and unclearable); the
// next ProgressActors opens it: here the one at the end of the next frame (a hard drop at F runs in the loop of
// frame F + 1, before its ProgressActors).
// src: TETR.IO client AnnounceLines (`am.ClearLines(s)` only counts down), ClearLines, ProgressActor "wound_timer"
// (`amt <= 0` ⇒ the row flips), frame loop (`… am.ProgressActors() …`), PushLine (ends with `am.ProgressActors()`)
#[test]
fn an_expired_wound_opens_at_the_next_progress_actors() {
    let rules = Arc::new(qp_with(&[ZenithMod::AllSpin]));
    let mut g = Game::new(rules, 1);
    clear_single(&mut g, 1, Spin::None);
    clear_single(&mut g, 2, Spin::None);
    assert_eq!(g.zenith().unwrap().wounds().len(), 1);
    assert_eq!((g.board().unclearable_rows(), g.board().row(0)), (1, 0x3ff));
    let n = g.zenith().unwrap().wounds()[0].clears_left as u32;
    // non-dupe singles: the spin alternates
    for k in 0..n {
        let spin = if k % 2 == 0 { Spin::Mini } else { Spin::None };
        clear_single(&mut g, 3 + k, spin);
    }
    let last = 2 + n;
    assert_eq!(g.zenith().unwrap().wounds()[0].clears_left, 0);
    assert_eq!((g.board().unclearable_rows(), g.board().row(0)), (1, 0x3ff));
    assert_eq!(g.next_event(), Some(last + 1));
    g.advance_to(last + 1);
    assert!(g.zenith().unwrap().wounds().is_empty());
    assert_eq!(g.board().unclearable_rows(), 0);
    assert_eq!(g.board().row(0).count_ones(), 9);
}

// The Exile (Invisible reversed) starts with three one-line garbage segments, active and ready, whose hole columns
// are the last three of a shuffled column list (garbage RNG): each line uses its own column, draws nothing and
// leaves the queue's current column unset.
// src: TETR.IO client game init (`"invisible_reversed" === zenith_mods[0]` ⇒ `e = rngex.shuffleArray([0 … W − 1]);
// for (t = 0; t < 3; t++) atm.AddGarbageToQueue(1, "spawn", e.pop(), false, 0)`), AddGarbageToQueue
// (`impendingdamage.push({amt, status: "spawn", active: true, column, delay, queued})`), TakeAllDamage (`r =
// lastcolumn; if (null != s.column) r = s.column; else if (null === r || rngex < inner) …`)
#[test]
fn the_exile_starts_with_three_spawn_lines() {
    let rules = qp_with(&[ZenithMod::InvisibleReversed]);
    let entry_are = rules.garbage.entry_are as u32;
    let mut seat = Seat::new(rules);
    let mut cols: Vec<u8> = (0..10).collect();
    tb_engine::rng::TetrioRng::new(7).shuffle(&mut cols);
    let popped = [cols[9], cols[8], cols[7]];
    let segs = seat.g.garbage().segments();
    assert_eq!(segs.len(), 3);
    for (s, c) in segs.iter().zip(popped) {
        assert!(
            s.is_ready() && s.amount == 1 && s.column == Some(c),
            "{s:?}"
        );
    }
    seat.run_to(1);
    let s = movement::drop_to_floor(seat.g.board(), seat.g.rules(), seat.g.current().unwrap());
    seat.g.lock(s, Spin::None, 1, true);
    // (continuous entry: tanked at the lock, the lines rise `garbageare` frames apart)
    seat.run_to(1 + 3 * entry_are);
    // each line enters at the bottom: the first one ends up highest
    for (y, c) in popped.iter().rev().enumerate() {
        assert_eq!(seat.g.board().row(y), 0x3ff & !(1 << c), "row {y}");
    }
    assert_eq!(seat.g.garbage().last_column(), None);
    assert!(seat.g.garbage().segments().is_empty());
}

// The Tyrant (Expert reversed): the server sends `zenith_expert` with it (Expert's messiness, favor and phase) and,
// as for Expert, no `garbageentry`, so entry is the client default "instant"; the altitude decays instead of
// climbing (floored at the floor's start, the bonus queue still applies); from 3600 frames after the last floor
// change the receive multiplier grows 0.005 per second; the targeting grace decays on its own table; the fatigue
// follows its own timeline (grace keeps the messiness at 21600, receive multiplier +0.25 at 25200, a third permanent
// line at 28860, maximal messiness at 39600, in effect from the next frame); a kill gives 8 seconds of climb.
// src: TETR.IO client ZenithManager.Update (`"expert_reversed" === zenith_mods[0] ? altitude = max(FloorDistance[a −
// 1], o − .05 · (a ** 2 + a + 10) / 60) : altitude += …`; `e − lastfloorchange > 3600 && (receivemultiplier += .005
// / 60)`; `r = 60 · TargetingGraceRevEx[a]`; `maxmessy && (messiness_change = 1, messiness_inner = 1)`; fatigue `d =
// zenithFatigueRevEx`), TargetingGraceRevEx `[0, 1, .9, …]`, constants.zenithFatigueRevEx, TakeAllDamage (`zenith_messy
// || gracestillmessy || …` keeps the messiness), AwardKill (`8 : 15`), OptionsList (`garbageentry: {default:
// "instant", …}`); replay option diff (expert_reversed: `garbageentry : "continuous" -> "<default>"`,
// `zenith_expert: true`)
#[test]
fn the_tyrant_expert_reversed() {
    let rules = qp_with(&[ZenithMod::ExpertReversed]);
    assert_eq!(rules.validate(), Ok(()));
    assert_eq!(rules.garbage.entry, GarbageEntry::Instant);
    let p = garbage_params(&rules, 3, 0);
    assert_eq!((p.favor, p.phase), (-9.0, 48));
    assert!(close(p.messiness_change, 2.5 * 0.15));

    let mut s = Seat::new(rules.clone());
    s.run_to(1);
    assert_eq!(s.z.altitude(), 0.0);
    s.z.give_bonus(0.04);
    s.step();
    assert!(close(s.z.altitude(), 0.04));
    s.step();
    assert!(close(s.z.altitude(), 0.04 - 0.05 * 12.0 / 60.0));
    let before = s.z.bonus_remaining();
    s.z.award_kill();
    assert!(close(s.z.bonus_remaining() - before, 2.0));

    // grace: floor 1 decays one point per second
    let mut s = Seat::new(rules.clone());
    s.run_to(9);
    s.z.receive(1, 3, 100.0, 10, &mut s.g);
    s.step();
    assert_eq!(s.z.grace(), 3);
    s.run_to(69);
    assert_eq!(s.z.grace(), 3);
    s.run_to(70);
    assert_eq!(s.z.grace(), 2);

    // receive multiplier drift and the fatigue timeline
    let mut s = Seat::new(rules.clone());
    s.run_to(3601);
    assert_eq!(s.z.receive_multiplier(), 1.0);
    let mut rm = 1.0;
    s.run_to(21479);
    for _ in 3602..=21479 {
        rm += 0.005 / 60.0;
    }
    assert!(close(s.z.receive_multiplier(), rm));
    // (one line, bumped by the stale sickness: a windup whose parts enter at 21540, 21570 and 21600)
    s.z.receive(1, 1, 100.0, 21480, &mut s.g);
    s.run_to(21599);
    let p = s.g.garbage().params();
    assert!(s.z.grace() > 0 && p.tank_messiness_change < p.messiness_change);
    s.run_to(21600);
    let p = s.g.garbage().params();
    assert!(s.z.grace() > 0 && p.tank_messiness_change == p.messiness_change);
    s.run_to(25200);
    for _ in 21480..=25200 {
        rm += 0.005 / 60.0;
    }
    assert!(close(s.z.receive_multiplier(), rm + 0.25));
    s.run_to(28859);
    assert_eq!(s.g.board().unclearable_rows().count_ones(), 2);
    s.run_to(28860);
    assert_eq!(s.g.board().unclearable_rows().count_ones(), 3);
    s.run_to(39600);
    assert!(s.g.garbage().params().messiness_change < 1.0);
    s.run_to(39601);
    let p = s.g.garbage().params();
    assert_eq!(
        (
            p.messiness_change,
            p.tank_messiness_change,
            p.tank_messiness_inner
        ),
        (1.0, 1.0, 1.0)
    );
    assert!(!p.messiness_center);
}

// The Tyrant's `maxmessy` fatigue at frame 39600 changes the garbage options only from the next update: the client's
// Update computes the messiness before it runs that frame's fatigue, so a tank in frame 39601 still uses the floor's
// messiness (Expert: change 2.5 · .05 · floor, inner .05 · floor, centred holes on floors 1-5), and messiness 1 holds
// from frame 39601's update on.
// src: TETR.IO client ZenithManager.Update (`… this.S.zenith.maxmessy && (messiness_change = 1, messiness_inner = 1),
// messiness_center = messiness_inner <= .15 && a <= 5, …` before `for (const [t, n] of d) if (e === t) … case
// "maxmessy": this.S.zenith.maxmessy = !0`)
#[test]
fn the_tyrant_max_messy_from_the_next_update() {
    let mut rules = qp_with(&[ZenithMod::ExpertReversed]);
    rules.garbage.entry = GarbageEntry::Instant;
    let mut s = Seat::new(rules.clone());
    s.run_to(39500);
    s.g.receive_active(8, 1, 39500, 0);
    s.run_to(39600);
    let floor_params = garbage_params(&rules, s.z.floor(), 0);
    assert!(floor_params.messiness_change < 1.0);
    let tank = |mut g: Game| {
        let at = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        g.lock(at, Spin::None, 39601, true).tanked
    };
    let max_params = garbage::GarbageParams {
        messiness_change: 1.0,
        tank_messiness_change: 1.0,
        tank_messiness_inner: 1.0,
        messiness_center: false,
        ..floor_params
    };
    let with = |g: &Game, p: &garbage::GarbageParams| {
        let mut g = g.clone();
        g.set_garbage_params(p);
        g
    };
    let want = tank(with(&s.g, &floor_params));
    assert_eq!(want.len(), 8);
    assert_ne!(tank(with(&s.g, &max_params)), want);
    assert_eq!(tank(s.g.clone()), want);
    s.step();
    assert_eq!(tank(s.g.clone()), tank(with(&s.g, &max_params)));
}

// What a Quick Play match is decided by (`Match::rank`): whatever the mod, no run ends below the
// `least_final_altitude` it had at any frame before; only under Expert reversed does a run lose height at all.
#[test]
fn a_run_ends_no_lower_than_its_least_final_altitude() {
    let mods = ZenithMod::IMPLEMENTED.map(|m| vec![m]);
    for mods in mods.into_iter().chain([vec![]]) {
        let mut s = Seat::new(qp_with(&mods));
        let mut fell = false;
        for f in 0..6000 {
            if f % 500 == 0 {
                s.z.give_bonus(37.0); // a burst of climbing, through three floors in the end
            }
            let (height, least) = (s.z.altitude(), s.z.least_final_altitude());
            s.step();
            fell |= s.z.altitude() < height;
            assert!(s.z.altitude() >= least, "{mods:?}, frame {f}");
            assert!(s.z.least_final_altitude() >= least, "{mods:?}, frame {f}");
        }
        assert!(s.z.floor() >= 3, "{mods:?}: floor {}", s.z.floor());
        assert_eq!(fell, mods == [ZenithMod::ExpertReversed], "{mods:?}");
    }
}

// The server relays half (rounded down) of what a Tyrant (Expert reversed) player sends, still in chunks of <= 4.
// src: TETR.IO client Offence (server: `let o = n; "expert_reversed" !== zenith_mods[0] && "duo_reversed" !==
// zenith_mods[0] || (o = Math.floor(o / 2)); const a = zenith ? 4 : 1 / 0; for (; o > 0;) { … amt: min(o, a) … }`)
#[test]
fn the_tyrant_sends_half() {
    let rules = Arc::new(qp_with(&[ZenithMod::ExpertReversed]));
    let mut m = (1..)
        .map(|s| Match::new(Arc::clone(&rules), 2, s))
        .find(|m| m.game(0).current().unwrap().piece == Piece::I)
        .unwrap();
    m.record_events(true);
    let row = ".#########";
    m.game_mut(0)
        .set_board(Board::from_strings(&[row, row, row, row]));
    let g = m.game(0);
    let mut placements = Vec::new();
    let cur = g.current().unwrap();
    movegen::generate(
        g.board(),
        g.rules(),
        cur,
        GenOpts::default(),
        &mut placements,
    );
    let quad = *placements
        .iter()
        .find(|q| {
            piece::cells(g.rules().kickset, q.state.piece, q.state.rot)
                .iter()
                .all(|c| q.state.x + c.0 == 0 && (q.state.y + c.1) < 4)
        })
        .unwrap();
    let res = m.lock(0, quad, true).unwrap();
    let sent: u32 = res.fights.as_slice().iter().map(|f| f.sent as u32).sum();
    assert!(sent >= 4, "{sent}");
    m.advance_to(m.frame() + 1);
    let relayed: Vec<u16> = m
        .events()
        .into_iter()
        .filter_map(|e| match e {
            MatchEvent::Attack { amount, .. } => Some(amount),
            _ => None,
        })
        .collect();
    assert_eq!(relayed.iter().map(|&a| a as u32).sum::<u32>(), sent / 2);
    assert!(relayed.iter().all(|&a| a <= 4));
}

// Last Stand (Volatile reversed): the server sends `zenith_volatile` with it (receive multiplier 3, board height 14);
// favor 50 with centred holes, phase 75; the hole column is known one reroll ahead (two columns drawn at the start,
// the current one first), and the first line of each tank keeps the current column (its messiness draw is still
// made); grace grows by a third of an attack; cancels climb nothing (AwardLines(0)); the fatigue raises the receive
// multiplier by 0.75.
// src: TETR.IO client game init (`"volatile_reversed" === zenith_mods[0]` ⇒ `garbageahead.push(2 + floor(rngex ×
// (ColumnWidth − 4)))`, `t = 2 + floor(rngex × (ColumnWidth − 5)); t >= garbageahead[0] && t++`, `lastcolumn =
// garbageahead[0]`), attack manager a() (`garbageahead.shift()` first, `garbageahead.push(n), lastcolumn =
// garbageahead[0]` last), TakeAllDamage (`null === r || rngex < h` ⇒ `!haschangedcolumn && ("volatile_reversed" !==
// zenith_mods[0] || 0 !== n) && (r = a(), …)`), IncomingAttack / u() (`AwardHasBeenAttacked(volatile_reversed ?
// floor(amt / 3) : amt)`), FightLines (`(zenith_expert || volatile_reversed || duo_reversed) && (n = 0)`),
// ZenithManager.Update (`volatile_reversed && (garbagefavor = 50, messiness_center = true)`, fatigue
// `receivemultiplier += t · (zenith_volatile ? volatile_reversed ? 3 : 2 : 1)`); REPLAY option diff (volatile_reversed:
// boardheight 14, receivemultiplier 3, zenith_volatile)
#[test]
fn last_stand_volatile_reversed() {
    let rules = qp_with(&[ZenithMod::VolatileReversed]);
    assert_eq!(rules.validate(), Ok(()));
    assert!(rules.zenith_volatile() && rules.reversed());
    assert_eq!(
        (rules.board_height, rules.garbage.receive_multiplier),
        (14, 3.0)
    );
    let p = garbage_params(&rules, 3, 0);
    assert_eq!((p.favor, p.messiness_center, p.phase), (50.0, true, 75));

    // the two columns ahead, then a tank of two lines with inner messiness 1
    let mut rng = tb_engine::rng::TetrioRng::new(7);
    let ahead0 = 2 + (rng.next_float() * 6.0).floor() as u8;
    let mut ahead1 = 2 + (rng.next_float() * 5.0).floor() as u8;
    if ahead1 >= ahead0 {
        ahead1 += 1;
    }
    let mut g = Game::new(Arc::new(rules.clone()), 7);
    assert_eq!(g.garbage().last_column(), Some(ahead0));
    g.receive_active(2, 1, 0, 0);
    g.set_garbage_params(&garbage::GarbageParams {
        tank_messiness_inner: 1.0,
        tank_messiness_change: 0.0,
        ..p
    });
    let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    let res = g.lock(s, Spin::None, 1, true);
    let cols: Vec<u8> = res.tanked.iter().map(|l| l.column).collect();
    assert_eq!(cols, [ahead0, ahead1]);
    assert_eq!(g.garbage().last_column(), Some(ahead1));

    // a third of an attack as grace; Volatile's windup threshold (16 lines)
    let mut s = Seat::new(rules.clone());
    s.run_to(9);
    s.z.receive(1, 5, 100.0, 10, &mut s.g);
    s.step();
    assert_eq!((s.g.pending_garbage(), s.z.grace()), (15, 5));
    assert_eq!(s.z.windup_until(), 0);
    // cancels give only the 0.05 climb points of AwardLines(0)
    let s0 = movement::drop_to_floor(s.g.board(), s.g.rules(), s.g.current().unwrap());
    let mut res = s.g.lock(s0, Spin::None, 11, true);
    res.fights = garbage::FightList::default();
    res.fights.push(garbage::Fight {
        sent: 0,
        cancelled: 3,
    });
    let before = s.z.climb_points();
    s.z.on_lock(&res);
    assert!(close(s.z.climb_points() - before, 0.05));

    let mut s = Seat::new(rules);
    s.run_to(32400);
    assert!(close(s.z.receive_multiplier(), 3.75));
}

// Asceticism (No Hold reversed): no hold, one next piece, the total-mayhem bag, mini-only spins; every pushed line
// (not a fatigue line) gets a second hole next to its column, on the current side: the side starts random and changes
// with the floor's chance before each push (the draw is made every time); at a wall the second hole goes inward.
// src: TETR.IO client game init (`"nohold_reversed" === zenith_mods[0] ⇒ garbageside = floor(2 × rngex)`), PushLine
// (`"nohold_reversed" === zenith_mods[0]` ⇒ `rngex < RevNoHoldHoleSideChangeChance[stats.zenith.floor] &&
// (garbageside = (garbageside + 1) % 2)`; `n = [...C][0]; s = 0 === n ? 1 : n === ColumnWidth − 1 ? n − 1 : 1 ===
// garbageside ? n + 1 : n − 1; C.add(s)`), `RevNoHoldHoleSideChangeChance = [.1, .1, .15, .2, .25, .3, .35, .4, .45,
// .5, .55]`; REPLAY option diff (nohold_reversed: bagtype "total mayhem", display_hold false, nextcount 1,
// spinbonuses "mini-only", display_shadow false)
#[test]
fn asceticism_nohold_reversed() {
    let rules = qp_with(&[ZenithMod::NoHoldReversed]);
    assert_eq!(rules.validate(), Ok(()));
    assert_eq!(
        (rules.bag, rules.hold, rules.next_count, rules.spins),
        (BagType::TotalMayhem, false, 1, SpinRule::MiniOnly)
    );
    let chances: Vec<f64> = (0..=10)
        .map(|f| garbage_params(&rules, f, 0).hole_side_change)
        .collect();
    assert_eq!(
        chances,
        [0.1, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.45, 0.5, 0.55]
    );
    assert_eq!(garbage_params(&qp(), 3, 0).hole_side_change, 0.0);

    let side0 = (tb_engine::rng::TetrioRng::new(7).next_float() * 2.0).floor() as u8;
    for (chance, flips) in [(0.0, false), (1.0, true)] {
        let mut instant = rules.clone();
        instant.garbage.entry = GarbageEntry::Instant;
        let mut g = Game::new(Arc::new(instant.clone()), 7);
        g.receive_active(6, 1, 0, 0);
        g.set_garbage_params(&garbage::GarbageParams {
            hole_side_change: chance,
            ..garbage_params(&instant, 1, 0)
        });
        let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        let res = g.lock(s, Spin::None, 1, true);
        assert_eq!(res.tanked.len(), 6);
        let mut side = side0;
        for l in &res.tanked {
            if flips {
                side ^= 1;
            }
            let c = l.column;
            let second = match c {
                0 => 1,
                9 => 8,
                _ if side == 1 => c + 1,
                _ => c - 1,
            };
            assert_eq!(l.holes, 1 << c | 1 << second, "{l:?} side {side}");
        }
    }
}

// The Warlock (All-Spin reversed): the server sends `zenith_allspin` with it (wounds, sickness factor .002), spins
// "all+", B2B charge base 3, no gravity increase; ten one-line spawn segments at the start; messiness +.3. A clear
// without a spin is scored as a single (attack, B2B, awards; the line count itself stays); a line-less spin above the
// charge threshold charges the B2B, earns the B2B bonus and one more line, as does every spin while the B2B (after
// it) is above the threshold.
// src: TETR.IO client game init (`"allspin_reversed" === zenith_mods[0]` ⇒ `e = rngex.shuffleArray([0 … W − 1]);
// for (t = 0; t < 10; t++) AddGarbageToQueue(1, "spawn", e.pop(), false, 0)`), AnnounceLines (`stats.lines += s`
// first; `c = r || "t" !== type && l`; allspin_reversed: `s && !c && (s = 1)`, `!s && c && btb > b2bcharge_at &&
// a++`; `(s || a) && btb > 1` ⇒ B2B bonus; `allspin_reversed && c && btb − 1 > b2bcharge_at && _++` after the B2B
// update), ZenithManager.Update (`allspin_reversed && (t += .3)`), AddPendingGarbage (`zenith_allspin ? .002`);
// REPLAY option diff (allspin_reversed: spinbonuses "all+", b2bcharge_base 3, no gincrease, zenith_allspin)
#[test]
fn the_warlock_scoring_and_start() {
    use tb_engine::attack::{resolve, Clear, ComboState};
    let rules = qp_with(&[ZenithMod::AllSpinReversed]);
    assert_eq!(rules.validate(), Ok(()));
    assert!(rules.zenith_allspin() && rules.reversed());
    assert_eq!(rules.spins, SpinRule::AllPlus);
    assert_eq!(rules.b2b_charging, Some(B2bCharging { at: 4, base: 3 }));
    assert_eq!(rules.gravity, Ramp::constant(qp().gravity.base));
    let p = garbage_params(&rules, 3, 0);
    assert!(close(p.tank_messiness_inner, 0.39));
    assert!(close(p.messiness_change, 2.5 * 0.39));

    // ten spawn segments, columns popped from the end of a shuffled list
    let mut cols: Vec<u8> = (0..10).collect();
    tb_engine::rng::TetrioRng::new(7).shuffle(&mut cols);
    let g = Game::new(Arc::new(rules.clone()), 7);
    let segs: Vec<Option<u8>> = g.garbage().segments().iter().map(|s| s.column).collect();
    let popped: Vec<Option<u8>> = cols.iter().rev().map(|&c| Some(c)).collect();
    assert_eq!(segs, popped);

    // a non-spin quad scores as a single: no B2B, no attack
    let rules = Arc::new(rules);
    let seed = (1..)
        .find(|&s| Game::new(Arc::clone(&rules), s).current().unwrap().piece == Piece::I)
        .unwrap();
    let mut g = Game::new(Arc::clone(&rules), seed);
    let row = ".#########";
    g.set_board(Board::from_strings(&[".........#", row, row, row, row]));
    let mut placements = Vec::new();
    let cur = g.current().unwrap();
    movegen::generate(
        g.board(),
        g.rules(),
        cur,
        GenOpts::default(),
        &mut placements,
    );
    let quad = placements
        .iter()
        .find(|q| {
            piece::cells(g.rules().kickset, q.state.piece, q.state.rot)
                .iter()
                .all(|c| q.state.x + c.0 == 0 && (q.state.y + c.1) < 4)
        })
        .unwrap();
    let res = g.lock(quad.state, Spin::None, 1, true);
    assert_eq!((res.lines, res.scored_lines, res.b2b), (4, 1, -1));
    assert_eq!(res.raw_attack.total(), 0);
    assert_eq!(g.lines(), 4);

    // B2B charging by spins: client btb 5 (> b2bcharge_at 4)
    let spin = |lines: u8, b2b: i16| {
        let mut st = ComboState {
            b2b,
            combo: -1,
            blighted: false,
        };
        let clear = Clear {
            piece: Piece::T,
            lines,
            spin: Spin::Full,
            pc: false,
            garbage_cleared: 0,
        };
        let ev = resolve(&rules, &mut st, &mut 0.0, &clear, 1.0, 0, &mut |x: f64| {
            x as u16
        });
        (st.b2b, ev.chunks.total())
    };
    // line-less: +1 B2B, the B2B bonus 1, +1
    assert_eq!(spin(0, 4), (5, 2));
    // at the threshold nothing changes
    assert_eq!(spin(0, 3), (3, 0));
    // a T-spin single: 2 + B2B bonus 1 + 1
    assert_eq!(spin(1, 4), (5, 4));
    // client btb 4 before, 5 after: the B2B bonus, then btb − 1 = 4 is not above 4
    assert_eq!(spin(1, 3), (4, 3));
    // the score of a line-less spin with a B2B increment is multiplied by 1.5
    let clear = Clear {
        piece: Piece::T,
        lines: 0,
        spin: Spin::Full,
        pc: false,
        garbage_cleared: 0,
    };
    let before = ComboState {
        b2b: 4,
        combo: -1,
        blighted: false,
    };
    let after = ComboState {
        b2b: 5,
        combo: -1,
        blighted: false,
    };
    assert_eq!(scoring::lock_points(None, &clear, before, after), 600);

    // sickness factor .002: sickness 5 bumps one line to 1.05 (× 6.75 rounded down: 7, not 6)
    let mut r = (*rules).clone();
    r.garbage.rounding = Rounding::Down;
    r.garbage.receive_multiplier = 6.75;
    let mut s = Seat::new(r);
    s.run_to(1800);
    assert_eq!(s.g.zenith().unwrap().cancel_streak(), 5);
    let spawn = s.g.pending_garbage();
    s.z.receive(1, 1, 100.0, 1801, &mut s.g);
    s.step();
    assert_eq!(s.g.pending_garbage() - spawn, 7);
}

// The Warlock: every spin and every clear is checked for a repeat; a dupe is two clears without a spin in a row, or
// two spins (minis included) with the same scored lines in a row; it pushes twenty wound lines and turns the clutch
// off for the rest of the game. Above 800 m the lines climb nothing until five garbage lines were cleared. Every 15
// frames the targeting factor follows the garbage rows (not the fatigue lines): `max(0, 2.5 − rows / 2)` more.
// src: TETR.IO client AnnounceLines (allspin_reversed dupe: `"none" === lastclearspin && "none" === n ||
// lastclearcount === s && "none" !== lastclearspin && "none" !== n`; `n = allspin_reversed ? 20 : 1` wound lines,
// `allspin_reversed && (setoptions.clutch = false)`), Lock (`_InternalLockout`: `nolockout` aside, a lock above the
// field survives only with a line clear and the clutch), ZenithManager.AwardLines (`altitude >= 800 &&
// stats.garbage.cleared < 5 && allspin_reversed && (n = false)`, `GiveClimbPts((e + .05) · (n ? 1 : 0))`),
// ZenithManager.Update (`e % 15 == 0 && [messy_reversed, doublehole_reversed, allspin_reversed]` ⇒ `e =
// CountGarbageLinesNoPerma(); e !== garbagerowcount && (targetingfactor += max(0, 2.5 − .5e) − max(0, 2.5 − .5 ·
// garbagerowcount), garbagerowcount = e)`)
#[test]
fn the_warlock_dupes_clutch_climb_and_garbage_rows() {
    let mut rules = qp_with(&[ZenithMod::AllSpinReversed]);
    rules.lockout = true;
    let rules = Arc::new(rules);
    let mut g = Game::new(Arc::clone(&rules), 3);
    clear_single(&mut g, 1, Spin::None);
    assert!(g.zenith().unwrap().wounds().is_empty());
    assert!(g.clutch());
    clear_single(&mut g, 2, Spin::None);
    assert!(!g.clutch());
    let w = g.zenith().unwrap().wounds();
    assert_eq!(w.len(), 20);
    assert!(w.iter().all(|w| w.clears_left == 5));
    assert_eq!(g.board().unclearable_rows(), (1 << 20) - 1);
    // the next clear locks above the visible field (on the wound rows): without the clutch it tops out
    let res = clear_single(&mut g, 3, Spin::Mini);
    assert!(res.topout && g.is_dead());

    // spins: the same scored lines twice in a row is a dupe, whatever the piece or spin kind
    let mut g = Game::new(Arc::clone(&rules), 3);
    clear_single(&mut g, 1, Spin::Mini);
    clear_single(&mut g, 2, Spin::None);
    clear_single(&mut g, 3, Spin::Full);
    assert!(g.zenith().unwrap().wounds().is_empty());
    clear_single(&mut g, 4, Spin::Mini);
    assert_eq!(g.zenith().unwrap().wounds().len(), 20);

    // climb points above 800 m need five cleared garbage lines
    let mut s = Seat::new((*rules).clone());
    s.z.give_bonus(900.0);
    s.run_to(400);
    assert!(s.z.altitude() >= 800.0);
    let before = s.z.climb_points();
    s.z.award_lines(2, false);
    assert_eq!(s.z.climb_points(), before);
    let s0 = movement::drop_to_floor(s.g.board(), s.g.rules(), s.g.current().unwrap());
    let mut res = s.g.lock(s0, Spin::None, 401, true);
    res.garbage_cleared = 5;
    res.fights = garbage::FightList::default();
    s.z.on_lock(&res);
    let before = s.z.climb_points();
    s.z.award_lines(2, false);
    assert!(close(s.z.climb_points() - before, 2.05));

    // the targeting factor follows the garbage rows every 15 frames (four rows: 0.5 instead of 2.5)
    let mut s = Seat::new((*rules).clone());
    s.run_to(14);
    let rows = ["GGGGGGGGG.", "........G.", "GGGG.GGGGG", "GGGGG.GGGG"];
    s.g.set_board(Board::from_strings(&rows));
    s.step();
    assert_eq!(s.z.targeting_factor(), 1.0);
    s.g.set_board(Board::new(10, 20));
    s.run_to(29);
    assert_eq!(s.z.targeting_factor(), 1.0);
    s.step();
    assert_eq!(s.z.targeting_factor(), 3.0);
}

// Loaded Dice (Messy reversed): the server sends `zenith_messy` with it and a line-clear ARE of 70 frames (and a
// starting map, see `RuleConfig::map`); the messiness grows by 1 instead of Messy's .25 (so every reroll chance is
// certain), the grace never lowers it, favor −25, phase 75, and the targeting factor follows the garbage rows.
// src: TETR.IO client ZenithManager.Update (`zenith_messy && (t += "messy_reversed" === zenith_mods[0] ? 1 : .25)`,
// `garbagefavor = … − (zenith_messy ? 25 : 0)`, garbagephase 75, `garbagerowcount`), TakeAllDamage (`zenith_messy ||
// … (d = max(0, d − .0375 · grace), …)`); REPLAY option diff (messy_reversed: lineclear_are 70, map, zenith_messy)
#[test]
fn loaded_dice_messy_reversed() {
    let rules = qp_with(&[ZenithMod::MessyReversed]);
    assert_eq!(rules.validate(), Ok(()));
    assert!(rules.zenith_messy() && rules.reversed());
    assert_eq!(rules.line_clear_are, 70);
    let p = garbage_params(&rules, 3, 10);
    assert!(close(p.messiness_change, 2.5 * 1.09) && close(p.tank_messiness_inner, 1.09));
    assert!(close(p.tank_messiness_change, p.messiness_change));
    assert_eq!((p.favor, p.messiness_center, p.phase), (-1.0, false, 75));

    let mut s = Seat::new(rules);
    s.run_to(14);
    s.g.set_board(Board::from_strings(&["GGGGGGGGG.", "GGGGGGGG.G"]));
    s.step();
    assert_eq!(s.z.targeting_factor(), 3.0 + 1.5 - 2.5);
}

// Damnation (Double Hole reversed): garbage cap 2, spins "T-spins+", no gravity increase (and a starting map); the
// server does not send `zenith_doublehole`. Every pushed line has 6 or 7 random holes instead of its column; after
// every lock the board is refilled to four garbage rows (fatigue lines aside) with such lines; the B2B never grows;
// a clear of garbage rows blights the player (its attack is kept, and multiplied by 1.75 while blighted); a clear of
// other rows while blighted lifts the blight with one more line; any other clear sends nothing.
// src: TETR.IO client PushLine (`"doublehole_reversed" === zenith_mods[0]` ⇒ `n = rngex < .5 ? 7 : 6; s =
// rngex.shuffleArray([0 … W − 1]); C.clear(); n times C.add(s.pop())`), ZenithManager.AfterLineClear (`e = 4 −
// CountGarbageLinesNoPerma(); for (t < e) PushLine({column: floor(rngex × ColumnWidth())})`, called at the end of
// every ClearLines), AnnounceLines (`"doublehole_reversed" === zenith_mods[0] && (a = 0)`; after the attack cap:
// `blighted && (_ = AutoRound(1.75 · _))`, `o ? blighted = true : blighted && s ? (blighted = false, _++) : _ =
// 0`); REPLAY option diff (doublehole_reversed: garbagecap 2, spinbonuses "T-spins+", no gincrease, map)
#[test]
fn damnation_doublehole_reversed() {
    use tb_engine::attack::{resolve, Clear, ComboState};
    let rules = qp_with(&[ZenithMod::DoubleHoleReversed]);
    assert_eq!(rules.validate(), Ok(()));
    assert!(rules.reversed() && !rules.has_mod(ZenithMod::DoubleHole));
    assert_eq!(
        (rules.garbage.cap.base, rules.spins, rules.gravity.increase),
        (2.0, SpinRule::TSpinsPlus, 0.0)
    );
    assert_eq!(garbage_params(&rules, 3, 0).phase, 75);

    // the first lock on an empty board refills four lines
    let mut rng = tb_engine::rng::TetrioRng::new(7);
    let mut expected = Vec::new();
    for _ in 0..4 {
        rng.next_float();
        let n = if rng.next_float() < 0.5 { 7 } else { 6 };
        let mut cols: Vec<u8> = (0..10).collect();
        rng.shuffle(&mut cols);
        let holes = cols[10 - n..].iter().fold(0u32, |m, &c| m | 1 << c);
        expected.push(0x3ff & !holes);
    }
    let rules = Arc::new(rules);
    let mut g = Game::new(Arc::clone(&rules), 7);
    plain_drop(&mut g, 1);
    let rows: Vec<u32> = (0..4).rev().map(|y| g.board().row(y)).collect();
    assert_eq!(rows, expected);
    assert_eq!(g.board().garbage_rows_no_perma(), 4);
    let after = g.garbage().rng();
    let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, 2, true);
    assert_eq!(g.garbage().rng(), after);

    // blight: T-spin doubles (4 lines of attack before the combo)
    let mut st = ComboState::default();
    let mut tsd = |garbage_cleared: u8| {
        let clear = Clear {
            piece: Piece::T,
            lines: 2,
            spin: Spin::Full,
            pc: false,
            garbage_cleared,
        };
        let ev = resolve(&rules, &mut st, &mut 0.0, &clear, 1.0, 0, &mut |x: f64| {
            x as u16
        });
        (ev.chunks.total(), st.b2b, st.blighted)
    };
    assert_eq!(tsd(2), (4, -1, true));
    // combo 1: 4 × 1.25 = 5, × 1.75 = 8.75
    assert_eq!(tsd(2), (8, -1, true));
    // combo 2: 6 × 1.75 = 10.5, + 1 for the lift
    assert_eq!(tsd(0), (11, -1, false));
    assert_eq!(tsd(0), (0, -1, false));
}

/// A Quick Play seat whose current piece is the I5: the stale clock raises the cancelling sickness to 40 by frame
/// 14400 (+5 every 1800 frames without a sickness-reducing action), then pieces are dropped until the zenith bag's
/// next refill has dealt the I5. Returns the seat and how many pieces were dealt before it.
fn seat_with_i5(rules: RuleConfig) -> (Seat, u32) {
    let mut s = Seat::new(rules);
    s.run_to(14400);
    assert_eq!(s.g.zenith().unwrap().cancel_streak(), 40);
    for _ in 0..20 {
        if s.g.current().unwrap().piece == Piece::I5 {
            let dealt = s.g.dealt();
            return (s, dealt);
        }
        s.step();
        plain_drop(&mut s.g, s.f);
    }
    panic!("no I5 within 20 pieces");
}

/// Locks the current piece (an I or the I5) upright in `column`, clearing the `rows` rows above a bottom row that
/// keeps the board from being empty (no all clear).
fn upright_clear(g: &mut Game, f: u32, column: i8, rows: usize) -> tb_engine::game::LockResult {
    let cur = g.current().unwrap();
    assert!(matches!(cur.piece, Piece::I | Piece::I5));
    let well: String = (0..10)
        .map(|x| if x == column { '.' } else { '#' })
        .collect();
    let bottom: String = (0..10)
        .map(|x| {
            if x == column || x == (column + 5) % 10 {
                '#'
            } else {
                '.'
            }
        })
        .collect();
    let mut strings = vec![well.as_str(); rows];
    strings.push(&bottom);
    g.set_board(Board::from_strings(&strings));
    // rotation 1: the I's and the I5's cells are in box column 2, from the box's top row down
    let s = PieceState {
        piece: cur.piece,
        rot: 1,
        x: column - 2,
        y: rows as i8,
    };
    g.lock(s, Spin::None, f, true)
}

// The zenith bag deals the I5 once per run, first in the first bag it generates at a cancelling sickness of 40 or
// more (not doubled under Volatile, whose extras thresholds double). The I5 spawns flat, centred like the I, and is
// drawn in the I's colour.
// src: TETR.IO client PopulateBag case "zenith" (`o >= 40 && !t.zenith.hasseenI5 && (t.zenith.hasseenI5 = !0,
// n.unshift("i5"))`), PullFromBag (refill while fewer than 6 are queued), Next (spawn), `tetrominoes_color.i5 = "i"`
// and the lock's `t.board[m][u] = GetPieceColor(n)`
#[test]
fn the_zenith_bag_deals_the_i5_once_at_sickness_40() {
    for rules in [qp(), qp_with(&[ZenithMod::Volatile])] {
        let (mut s, dealt) = seat_with_i5(rules);
        let cur = s.g.current().unwrap();
        assert_eq!(
            cur,
            PieceState {
                piece: Piece::I5,
                rot: 0,
                x: 2,
                y: 23
            }
        );
        assert!(dealt > 1);
        s.step();
        plain_drop(&mut s.g, s.f);
        let i_kind = Piece::I as u8 + 1;
        assert!((2..7).all(|x| s.g.cell_kind(x, 0) == i_kind));
        assert_eq!(s.g.board().row(0), 0b111_1100);
        // never again, the sickness staying at 40 or more
        for _ in 0..60 {
            s.step();
            assert_ne!(s.g.current().unwrap().piece, Piece::I5);
            plain_drop(&mut s.g, s.f);
        }
        assert!(s.g.zenith().unwrap().cancel_streak() >= 40);
        assert!(!s.g.queue().contains(&Piece::I5));
    }
}

// A five-line clear (the upright I5) counts as a quad in Quick Play: the attack, B2B and sickness of a quad, while
// the line total counts five.
// src: TETR.IO client AnnounceLines (`t.stats.lines += s` first, then `t.setoptions.zenith && 5 === s && (s = 4)`,
// case 4: QUAD attack and score, `cancelstreak = max(0, cancelstreak − 3)`)
#[test]
fn a_five_line_clear_counts_as_a_quad() {
    let (mut s, _) = seat_with_i5(qp());
    s.step();
    let res = upright_clear(&mut s.g, s.f, 9, 5);
    assert_eq!((res.piece, res.lines, res.scored_lines), (Piece::I5, 5, 4));
    assert!(!res.pc);
    assert_eq!(res.raw_attack.total(), 4);
    assert_eq!(res.b2b, 0);
    assert_eq!(s.g.lines(), 5);
    assert_eq!(s.g.zenith().unwrap().cancel_streak(), 37);
}

// The quad column bucket reads the client's x, the centre of the box (box x + 2 for the I5), + 1 in rotation 1: an
// upright I5 quad in column 4 counts as column 5, the column of an upright I quad in column 5, so a third distinct
// column (the −4) is not reached.
// src: TETR.IO client AnnounceLines case 4 (`const n = t.falling.x + (1 === t.falling.r ? 1 : 0)`,
// `columnsicknessbuckets_i`: a third distinct column ⇒ `cancelstreak = max(0, cancelstreak − 4)`), `tetrominoes.i5`
// (`dx: 2`)
#[test]
fn an_i5_quad_column_is_its_box_centre() {
    let (mut s, _) = seat_with_i5(qp());
    assert!(s.g.hold());
    let quad_i = |s: &mut Seat, column: i8| {
        for _ in 0..30 {
            s.step();
            if s.g.current().unwrap().piece == Piece::I {
                let res = upright_clear(&mut s.g, s.f, column, 4);
                assert_eq!(res.lines, 4);
                return;
            }
            plain_drop(&mut s.g, s.f);
        }
        panic!("no I");
    };
    quad_i(&mut s, 5);
    quad_i(&mut s, 3);
    s.step();
    assert!(s.g.hold());
    assert_eq!(s.g.current().unwrap().piece, Piece::I5);
    let before = s.g.zenith().unwrap().cancel_streak();
    s.step();
    let res = upright_clear(&mut s.g, s.f, 4, 5);
    assert_eq!(res.scored_lines, 4);
    assert_eq!(s.g.zenith().unwrap().cancel_streak(), before - 3);
}

// The realtime controller picks the I5 up at its spawn: the box one row higher than a tetromino's, at the same
// fractional .04 (the client's centre row B − 2.04 for every piece).
// src: TETR.IO client FallingManager.Next (`[l, c] = [Math.ceil(W/2) − 1 + a, B − 2.04 + r]`)
#[test]
fn the_controller_spawns_the_i5_one_row_higher() {
    use tb_engine::realtime::{Controller, Handling};
    let (mut s, _) = seat_with_i5(qp());
    let mut ctl = Controller::new(s.g.rules(), Handling::default());
    assert!(ctl.tick(&mut s.g, &[]).is_none());
    assert_eq!(ctl.falling().unwrap(), s.g.current().unwrap());
    let y = ctl.piece().unwrap().y;
    assert!((23.0..23.05).contains(&y), "{y}");
}

// Only the zenith bag deals the I5, and validate() allows that bag only in Quick Play (tests/config.rs
// `the_zenith_bag_needs_quick_play`): no other preset ever deals one.
// src: TETR.IO client PopulateBag (the I5 only in case "zenith")
#[test]
fn presets_outside_quick_play_never_deal_the_i5() {
    let all: Vec<(&str, RuleConfig)> = preset_names()
        .into_iter()
        .map(|n| (n, preset(n).unwrap()))
        .filter(|(_, r)| r.mode != Mode::QuickPlay)
        .collect();
    assert!(all.iter().all(|(_, r)| r.bag != BagType::Zenith));
    for (name, rules) in all {
        let (w, h) = (rules.board_width, rules.board_height);
        let mut g = Game::new(Arc::new(rules), 11);
        let mut dealt = 0;
        for f in (1..20_000).step_by(100) {
            g.advance_to(f);
            assert!(!g.queue().contains(&Piece::I5), "{name}");
            let Some(cur) = g.current() else { continue };
            assert_ne!(cur.piece, Piece::I5, "{name}");
            g.set_board(Board::new(w, h));
            let s = movement::drop_to_floor(g.board(), g.rules(), cur);
            g.lock(s, Spin::None, f, true);
            dealt += 1;
        }
        assert!(dealt > 50, "{name}: {dealt}");
    }
}

// A wound whose countdown ran out opens at the next `ProgressActors`. Besides a pushed line and the end of the frame,
// the client runs it on every successful shift, before the piece moves: with no ARE, a shift of the next piece in the
// frame of the expiring clear opens the wound at once; a rotation does not.
// src: TETR.IO client _InternalShift (`IsLegalAtPos(e.type, e.x + lastshift, e.y, e.r) ? (am.ProgressActors(), e.x =
// e.x + lastshift, …)`), ProgressActor "wound_timer" (`"clears"`: `t = amt <= 0`; the row flips `"gb" → null, else →
// "gb"`), ClearLines (`zenith_allspin && lastclearwasdupe` ⇒ no countdown), frame loop (`am.ProgressActors()` near
// the end of the frame)
#[test]
fn a_shift_opens_an_expired_wound_at_once() {
    use tb_engine::piece::cells;
    use tb_engine::realtime::{Controller, Handling, Key, KeyEvent};
    const FULL: u32 = 0x3ff;
    /// Fills the row of the current piece's lowest cells (dropped from spawn) around them: dropping it clears one
    /// line.
    fn prepare_single(g: &mut Game) -> PieceState {
        let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        let cs = cells(g.rules().kickset, s.piece, s.rot);
        let y = cs.iter().map(|c| s.y + c.1).min().unwrap();
        let own = cs
            .iter()
            .filter(|c| s.y + c.1 == y)
            .fold(0, |r, c| r | 1u32 << (s.x + c.0));
        let mut b = g.board().clone();
        b.set_row(y as usize, FULL & !own, false);
        g.set_board(b);
        s
    }
    let key = |key, down, subframe| KeyEvent {
        key,
        down,
        subframe,
        hoisted: false,
    };
    for (second, opens) in [(Key::Right, true), (Key::RotateCw, false)] {
        let mut g = Game::new(Arc::new(qp_with(&[ZenithMod::AllSpin])), 7);
        // two plain singles: a dupe, one wound line (countdown 5, the dupe itself does not count); then four spin
        // singles of different pieces count it down to 1
        let spins = [
            Spin::None,
            Spin::None,
            Spin::Full,
            Spin::Full,
            Spin::Full,
            Spin::Full,
        ];
        for spin in spins {
            let s = prepare_single(&mut g);
            assert_eq!(g.lock(s, spin, 0, true).lines, 1);
        }
        let w = g.zenith().unwrap().wounds().to_vec();
        assert_eq!((w.len(), w[0].clears_left), (1, 1), "{w:?}");
        assert_eq!(g.board().row(0), FULL);
        // the controller hard-drops a plain single (no dupe after a spin: the wound expires), then the next piece
        // spawns at once and is shifted or rotated, then hard-dropped, all in the same frame
        prepare_single(&mut g);
        let mut ctl = Controller::new(g.rules(), Handling::default());
        let events = [
            key(Key::HardDrop, true, 0.1),
            key(Key::HardDrop, false, 0.15),
            key(second, true, 0.2),
            key(second, false, 0.25),
            key(Key::HardDrop, true, 0.3),
        ];
        let q = ctl.tick(&mut g, &events).expect("the first hard drop");
        let res = g.lock(q.state, q.spin, q.frame, q.hard);
        assert_eq!(res.lines, 1);
        assert_eq!(g.zenith().unwrap().wounds()[0].clears_left, 0);
        assert_eq!(
            g.board().row(0),
            FULL,
            "closed until the next ProgressActors"
        );
        ctl.after_lock(&g, &res);
        ctl.resume(&mut g).expect("the second hard drop");
        let row = if opens { FULL & !w[0].holes } else { FULL };
        assert_eq!(g.board().row(0), row, "{second:?}");
        assert_eq!(g.zenith().unwrap().wounds().is_empty(), opens);
    }
}

/// A revive destroys the board and every actor on it, the wound timers included: no stale wound may later open
/// a row of the fresh board. Two plain singles under All-Spin are a dupe (one wound row); the next piece then locks
/// out (all its cells above the visible field) and the game revives 90 frames later (infinite stock).
// src: TETR.IO client ReviveFromStockLoss → DestroyBoard (`impendingdamage = []`, cells emptied,
// `am.DestroyAllActors()`), AnnounceLines (wound push), _InternalLockout
#[test]
fn a_revive_destroys_the_wounds() {
    use tb_engine::piece::cells;
    const FULL: u32 = 0x3ff;
    let mut r = qp_with(&[ZenithMod::AllSpin]);
    r.infinite_stock = true;
    r.lockout = true;
    assert!(r.validate().is_ok());
    let mut g = Game::new(Arc::new(r), 7);
    for _ in 0..2 {
        let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        let cs = cells(g.rules().kickset, s.piece, s.rot);
        let y = cs.iter().map(|c| s.y + c.1).min().unwrap();
        let own = cs
            .iter()
            .filter(|c| s.y + c.1 == y)
            .fold(0, |m, c| m | 1u32 << (s.x + c.0));
        let mut b = g.board().clone();
        b.set_row(y as usize, FULL & !own, false);
        g.set_board(b);
        assert_eq!(g.lock(s, Spin::None, 0, true).lines, 1);
    }
    assert_eq!(g.zenith().unwrap().wounds().len(), 1);
    assert_eq!(g.board().unclearable_rows(), 1);
    // a stack up to the top visible row (column 9 open, so nothing clears) under the wound row's neighbours
    let h = g.board().height();
    let mut b = g.board().clone();
    for y in 1..h {
        b.set_row(y, FULL & !(1 << 9), false);
    }
    g.set_board(b);
    let s = movement::drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    let lowest = cells(g.rules().kickset, s.piece, s.rot)
        .iter()
        .map(|c| s.y + c.1)
        .min()
        .unwrap();
    assert!(lowest as usize >= h, "the lock must be a lock out");
    g.lock(s, Spin::None, 10, true);
    assert!(g.current().is_none() && !g.is_dead());
    g.advance_to(10 + 90);
    assert!(g.current().is_some(), "revived");
    assert!(g.board().is_empty());
    assert!(g.zenith().unwrap().wounds().is_empty());
}
