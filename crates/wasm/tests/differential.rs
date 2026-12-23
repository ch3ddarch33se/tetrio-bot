//! The same key trace through the JSON API and through a bare `Controller` + `Match` (driven in the order the
//! `world` module documents) gives identical games, controllers and events, frame by frame.

#[path = "script/mod.rs"]
mod script;

use serde_json::Value;
use tb_engine::presets::preset;
use tb_engine::versus::MatchEvent;
use tb_engine::{Passthrough, RuleConfig};
use tb_wasm::world::World;
use tb_wasm::Api;

use script::{Reference, Style, CLEARER, STACKER};

fn call(api: &mut Api, req: &str) -> Value {
    let v: Value = serde_json::from_str(&api.call(req.as_bytes())).unwrap();
    assert_eq!(v["ok"], true, "{req}: {v}");
    v
}

fn assert_same(w: &World, r: &Reference, frame: usize) {
    let (a, b) = (w.game_match(), &r.m);
    assert_eq!(a.frame(), b.frame(), "frame {frame}");
    assert_eq!(a.finished(), b.finished(), "frame {frame}");
    for p in 0..b.players() {
        let at = |what: &str| format!("frame {frame} seat {p}: {what}");
        let (ga, gb) = (a.game(p), b.game(p));
        assert_eq!(ga.board(), gb.board(), "{}", at("board"));
        for y in 0..gb.board().total_rows() {
            for x in 0..gb.board().width() {
                assert_eq!(
                    ga.cell_kind(x, y),
                    gb.cell_kind(x, y),
                    "{}",
                    at("cell kinds")
                );
            }
        }
        assert_eq!(ga.hash(), gb.hash(), "{}", at("hash"));
        assert_eq!(ga.queue(), gb.queue(), "{}", at("queue"));
        assert_eq!(ga.hold_piece(), gb.hold_piece(), "{}", at("hold"));
        assert_eq!(ga.current(), gb.current(), "{}", at("current"));
        assert_eq!(ga.entry(), gb.entry(), "{}", at("entry"));
        assert_eq!(ga.frame(), gb.frame(), "{}", at("game frame"));
        let stats = |g: &tb_engine::game::Game| {
            (
                g.score(),
                g.pieces(),
                g.lines(),
                g.attack_total(),
                g.sent_total(),
                g.tanked(),
                g.garbage_cleared(),
                g.level(),
                g.stock(),
                g.is_paused(),
            )
        };
        assert_eq!(stats(ga), stats(gb), "{}", at("stats"));
        assert_eq!(ga.combo_state(), gb.combo_state(), "{}", at("combo"));
        assert_eq!(
            ga.garbage().segments(),
            gb.garbage().segments(),
            "{}",
            at("garbage")
        );
        assert_eq!(
            ga.garbage().entering(),
            gb.garbage().entering(),
            "{}",
            at("entering")
        );
        assert_eq!(ga.outcome(), gb.outcome(), "{}", at("outcome"));
        assert_eq!(
            w.controller(p).unwrap().piece(),
            r.ctls[p].piece(),
            "{}",
            at("falling piece")
        );
        assert_eq!(
            (a.rank(p), a.killer(p), a.targets(p), a.strategy(p)),
            (b.rank(p), b.killer(p), b.targets(p), b.strategy(p)),
            "{}",
            at("match seat")
        );
        // every field of the run and of the game's zenith lock state (their Debug forms print floats exactly)
        assert_eq!(
            format!("{:?}", a.zenith(p)),
            format!("{:?}", b.zenith(p)),
            "{}",
            at("zenith run")
        );
        assert_eq!(
            format!("{:?}", ga.zenith()),
            format!("{:?}", gb.zenith()),
            "{}",
            at("zenith lock state")
        );
        assert_eq!(
            (ga.glock(), ga.lock_delay(), ga.gravity()),
            (gb.glock(), gb.lock_delay(), gb.gravity()),
            "{}",
            at("gravity")
        );
    }
}

/// Plays the reference to the end (or `max` frames), then replays its keys through the API, comparing every frame.
/// Returns the reference's events.
fn differential(rules: &RuleConfig, seed: u32, styles: &[Style], max: usize) -> Vec<MatchEvent> {
    let mut r = Reference::new(rules, seed, styles);
    while r.keys.len() < max && r.step() {}
    let mut replay = Reference::new(rules, seed, styles);
    let mut api = Api::new();
    call(
        &mut api,
        &script::match_new_request(rules, seed, styles.len()),
    );
    for (f, keys) in r.keys.iter().enumerate() {
        replay.step();
        assert_eq!(&replay.keys[f], keys, "the reference is deterministic");
        let v = call(&mut api, &script::tick_request(keys));
        assert_eq!(v["frame"], f + 1);
        assert_eq!(
            v["events"],
            serde_json::to_value(&r.events[f]).unwrap(),
            "frame {f} events"
        );
        assert_same(api.world().unwrap(), &replay, f);
    }
    r.events.concat()
}

fn count(events: &[MatchEvent], f: impl Fn(&MatchEvent) -> bool) -> usize {
    events.iter().filter(|e| f(e)).count()
}

#[test]
fn one_seat_forty_lines() {
    let rules = preset("40l").unwrap();
    let mut r = Reference::new(&rules, 9, &[STACKER]);
    while r.keys.len() < 3000 && r.step() {}
    assert!(r.m.game(0).lines() >= 10, "the script clears lines");
    differential(&rules, 9, &[STACKER], 3000);
}

#[test]
fn two_seats_exchange_garbage_zero_passthrough() {
    let rules = script::versus_rules();
    let ev = differential(&rules, script::VERSUS_SEED, &[STACKER, CLEARER], 3000);
    for p in 0..2u8 {
        assert!(
            count(
                &ev,
                |e| matches!(e, MatchEvent::Attack { from, .. } if *from == p)
            ) > 0,
            "seat {p} sends"
        );
        assert!(
            count(
                &ev,
                |e| matches!(e, MatchEvent::Tank { player, .. } if *player == p)
            ) > 0,
            "seat {p} tanks"
        );
    }
    assert_eq!(count(&ev, |e| matches!(e, MatchEvent::Ko { .. })), 1);
}

/// Full passthrough: attacks travel invisibly and are handed over by `deliver_next_frame` before the ticks.
#[test]
fn two_seats_exchange_garbage_full_passthrough() {
    let mut rules = script::versus_rules();
    rules.garbage.passthrough = Passthrough::Full;
    let ev = differential(&rules, 77, &[STACKER, CLEARER], 3000);
    assert!(count(&ev, |e| matches!(e, MatchEvent::Attack { .. })) > 0);
    assert!(count(&ev, |e| matches!(e, MatchEvent::Tank { .. })) > 0);
}

/// Royale: three seats, targeting and its re-rolls.
#[test]
fn three_seats_royale() {
    let rules = preset("royale").unwrap();
    let ev = differential(&rules, 5, &[STACKER, CLEARER, STACKER], 2000);
    assert!(count(&ev, |e| matches!(e, MatchEvent::Target { .. })) > 0);
}

/// Per seat: (lines sent, lines tanked, most targeting grace held). Grace is granted when a chunk leaves the Zenith
/// receive pipeline and enters the garbage queue.
fn quick_play_summary(
    rules: &RuleConfig,
    seed: u32,
    styles: &[Style],
    max: usize,
) -> Vec<(u32, u32, u32)> {
    let mut r = Reference::new(rules, seed, styles);
    let mut grace = vec![0; styles.len()];
    while r.keys.len() < max && r.step() {
        for (p, g) in grace.iter_mut().enumerate() {
            *g = (*g).max(r.m.zenith(p).unwrap().grace());
        }
    }
    (0..styles.len())
        .map(|p| (r.m.game(p).sent_total(), r.m.game(p).tanked(), grace[p]))
        .collect()
}

/// One scripted Quick Play game (`script::quick_play_games`), compared frame by frame to its KO: both seats send,
/// receive through the Zenith pipeline and tank.
fn quick_play(game: usize) {
    let (rules, seed, styles) = script::quick_play_games().swap_remove(game);
    assert!(rules.validate().is_ok());
    let ev = differential(&rules, seed, &styles, QP_FRAMES);
    assert_eq!(
        count(&ev, |e| matches!(e, MatchEvent::Ko { .. })),
        1,
        "played to a KO"
    );
    for (p, (sent, tanked, grace)) in quick_play_summary(&rules, seed, &styles, QP_FRAMES)
        .into_iter()
        .enumerate()
    {
        assert!(
            sent > 0 && tanked > 0 && grace > 0,
            "seat {p}: sent {sent}, tanked {tanked}, grace {grace}"
        );
    }
}

/// Quick Play: every attack travels, is drawn a target, goes through the receiver's Zenith pipeline (height
/// multiplier, sickness, grace, merging) and is tanked; altitude, climb speed and floors move every frame.
#[test]
fn two_seats_quick_play() {
    quick_play(0);
}

/// Quick Play with every implemented mod but Gravity (`zenith::with_mods`: the mods and the options they change).
#[test]
fn two_seats_quick_play_with_mods() {
    assert_eq!(script::quick_play_games()[1].0.mods.len(), 7);
    quick_play(1);
}

/// Quick Play with a reversed mod alone: Volatile reversed (Last Stand) on its 14-row board.
#[test]
fn two_seats_quick_play_reversed_mod() {
    let rules = &script::quick_play_games()[2].0;
    assert_eq!(rules.mods, [tb_engine::ZenithMod::VolatileReversed]);
    assert_eq!(rules.board_height, 14);
    quick_play(2);
}

/// Quick Play from a starting map: Double Hole reversed (Damnation) with `rules.map`; the blight comes and goes.
#[test]
fn two_seats_quick_play_from_a_starting_map() {
    let (rules, seed, styles) = script::quick_play_games().swap_remove(3);
    assert_eq!(rules.mods, [tb_engine::ZenithMod::DoubleHoleReversed]);
    assert_eq!(rules.map, script::MAP);
    let mut r = Reference::new(&rules, seed, &styles);
    let mut blighted = [false; 2];
    r.step();
    for p in 0..2 {
        assert_eq!(
            r.m.game(p).board().garbage_rows(),
            3,
            "the map's garbage rows"
        );
    }
    while r.keys.len() < QP_FRAMES && r.step() {
        for (p, b) in blighted.iter_mut().enumerate() {
            *b |= r.m.game(p).combo_state().blighted;
        }
    }
    assert_eq!(blighted, [true, true]);
    quick_play(3);
}

/// Tetra League from a starting map.
#[test]
fn two_seats_versus_from_a_starting_map() {
    let rules = RuleConfig {
        map: script::MAP.to_string(),
        ..script::versus_rules()
    };
    let mut r = Reference::new(&rules, 3, &[STACKER, CLEARER]);
    r.step();
    assert_eq!(r.m.game(0).board().garbage_rows(), 3);
    let ev = differential(&rules, 3, &[STACKER, CLEARER], 3000);
    assert_eq!(count(&ev, |e| matches!(e, MatchEvent::Ko { .. })), 1);
    assert!(count(&ev, |e| matches!(e, MatchEvent::Tank { .. })) > 0);
}

const QP_FRAMES: usize = 6000;
