//! What a run leaves behind: `DIR/log.csv` (rewritten from the checkpoint) and, when it stops, in the project root
//! the tuned set in `weights.json` (under the preset's key, other keys untouched; only after a final validation that
//! does not show it weaker than the start), the preset's section of `TUNING.md` and the curve plot
//! `tuning/<preset>.svg`. Runs sharing a root write these one at a time (a lock on `tuning/.lock`), every file
//! replaced atomically.

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::path::Path;

use tb_bot::{WeightSets, Weights};

use crate::games::{Check, Validation};
use crate::state::{weights, write_atomic, State};
use crate::tune::{meets_stop, STOP_ELO, STOP_GAMES, STOP_WIN_RATE, VALIDATE_GAMES};

/// Sets `key` to `w` in the weights file at `path` (created if missing). Only that member's text changes: an
/// existing key's value is replaced in place, a new key is appended as the last member. The value is written
/// pretty-printed with the fields in declaration order, as `serde_json::to_string_pretty` lays out the file.
pub(crate) fn update_weights(path: &Path, key: &str, w: &Weights) -> Result<(), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let value = serde_json::to_string_pretty(w)
        .map_err(|e| err(&e))?
        .replace('\n', "\n  ");
    let member = format!(
        "{}: {value}",
        serde_json::to_string(key).map_err(|e| err(&e))?
    );
    let text = match std::fs::read_to_string(path) {
        Ok(text) => {
            serde_json::from_str::<WeightSets>(&text).map_err(|e| err(&e))?;
            let spans = members(&text);
            match (spans.iter().find(|m| m.0 == key), spans.last()) {
                (Some(&(_, a, b)), _) => format!("{}{value}{}", &text[..a], &text[b..]),
                (None, Some(&(_, _, b))) => format!("{},\n  {member}{}", &text[..b], &text[b..]),
                (None, None) => format!("{{\n  {member}\n}}\n"),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => format!("{{\n  {member}\n}}\n"),
        Err(e) => return Err(err(&e)),
    };
    write_atomic(path, &text)
}

/// The members of a JSON object text (valid JSON): (key, byte range of its value).
fn members(text: &str) -> Vec<(String, usize, usize)> {
    let b = text.as_bytes();
    let skip_ws = |mut i: usize| {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        i
    };
    // end (exclusive) of the string starting at the quote `i`
    let string_end = |mut i: usize| {
        i += 1;
        while b[i] != b'"' {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        i + 1
    };
    let mut out = Vec::new();
    let mut i = skip_ws(skip_ws(0) + 1);
    while b[i] == b'"' {
        let key_end = string_end(i);
        let key = serde_json::from_str(&text[i..key_end]).expect("a JSON string");
        let start = skip_ws(skip_ws(key_end) + 1);
        let (mut j, mut depth) = (start, 0usize);
        while depth > 0 || (b[j] != b',' && b[j] != b'}') {
            match b[j] {
                b'"' => {
                    j = string_end(j);
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        let end = text[..j].trim_end().len();
        out.push((key, start, end));
        i = if b[j] == b',' { skip_ws(j + 1) } else { j };
    }
    out
}

/// `doc` with the text between `<!-- tuning:<preset>:start -->` and `<!-- tuning:<preset>:end -->` replaced by
/// `body` (the section is appended when the markers are missing; an empty document gets a title first).
pub(crate) fn replace_section(doc: &str, preset: &str, body: &str) -> String {
    let (start, end) = (
        format!("<!-- tuning:{preset}:start -->"),
        format!("<!-- tuning:{preset}:end -->"),
    );
    let section = format!("{start}\n{body}{end}");
    match (doc.find(&start), doc.find(&end)) {
        (Some(a), Some(b)) if a < b => format!("{}{section}{}", &doc[..a], &doc[b + end.len()..]),
        _ if doc.trim().is_empty() => format!("# Tuning\n\n{section}\n"),
        _ => format!("{}\n\n{section}\n", doc.trim_end()),
    }
}

fn hms(seconds: f64) -> String {
    let s = seconds.round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn validation_line(v: &Validation) -> String {
    let place = v
        .mean_place
        .map_or(String::new(), |p| format!(", mean placement {p:.2}"));
    format!(
        "{} games: win rate {:.3} [{:.3}, {:.3}], Elo {:+.0} [{:+.0}, {:+.0}]{place}",
        v.games, v.win_rate, v.lo, v.hi, v.elo, v.elo_lo, v.elo_hi
    )
}

/// `DIR/log.csv` of a state: a header, then per iteration its row followed by the rows of the validations played
/// after it.
pub fn csv(st: &State) -> String {
    let mut out =
        "kind,k,check,games,score,step,seconds,win_rate,lo,hi,elo,elo_lo,elo_hi,mean_place\n"
            .to_string();
    let mut vs = st.validations.iter().peekable();
    for it in &st.history {
        let _ = writeln!(
            out,
            "iteration,{},,{},{},{},{:.3},,,,,,,",
            it.k, st.settings.games, it.score, it.step, it.seconds
        );
        while let Some(v) = vs.next_if(|v| v.k <= it.k) {
            let _ = writeln!(
                out,
                "validation,{},{},{},,,,{},{},{},{},{},{},{}",
                v.k,
                v.check.name(),
                v.games,
                v.win_rate,
                v.lo,
                v.hi,
                v.elo,
                v.elo_lo,
                v.elo_hi,
                v.mean_place.map_or(String::new(), |p| p.to_string())
            );
        }
    }
    out
}

/// Whether the tuned set goes into weights.json: only after a complete final validation (all `--confirm-games`) at
/// the stop iteration whose 95% interval does not lie below ½ (Err: why not). A final validation cut short (a
/// second STOP file, the cap) is reported but its small sample adopts nothing.
pub fn adopt(st: &State) -> Result<(), String> {
    match st.validations.last() {
        Some(v) if v.check == Check::Final && v.k == st.k => {
            if v.games < st.settings.confirm_games {
                Err(format!(
                    "the final validation was cut short after {} of {} games",
                    v.games, st.settings.confirm_games
                ))
            } else if v.hi < 0.5 {
                Err(format!(
                    "the final validation shows the tuned set weaker than the start (win rate {:.3}, upper bound \
                     {:.3} < 0.5)",
                    v.win_rate, v.hi
                ))
            } else {
                Ok(())
            }
        }
        _ => Err("no final validation of the tuned set".to_string()),
    }
}

/// The confirmation that stopped the run (None unless the criterion ended it at its last iteration).
pub(crate) fn stopping_sample(st: &State) -> Option<&Validation> {
    st.stop
        .as_deref()
        .is_some_and(|s| s.starts_with("criterion met"))
        .then(|| {
            st.validations
                .iter()
                .rev()
                .find(|v| v.k == st.k && meets_stop(v))
        })
        .flatten()
}

/// Games played so far: (tuning, validation).
pub fn games_played(st: &State) -> (u64, u64) {
    (
        st.k as u64 * st.settings.games as u64,
        st.validations.iter().map(|v| v.games as u64).sum(),
    )
}

/// The preset's TUNING.md section (without the markers).
pub fn section(st: &State, threads: usize) -> String {
    let s = &st.settings;
    let g = s.gains();
    let (tuning, validation) = games_played(st);
    let mut md = format!("## `{}`\n\n", s.preset);
    let _ = writeln!(
        md,
        "Settings: {} players, {} nodes per move, {} PPS, {} games per iteration {}; a = {}, c = {}, A = {}; \
         validation {} ({} games, confirmation and final {} games); seed {}; {threads} threads. The run stops at a \
         confirmation (fresh seeds after a periodic check of at least 75%) of at least {STOP_GAMES} games whose win \
         rate is at least {STOP_WIN_RATE} or whose Elo is at least {STOP_ELO:+}.\n",
        s.players,
        s.nodes,
        s.pps,
        s.games,
        if s.players == 1 {
            format!(
                "(each seed played alone by both sides), piece cap {} (line goals and zen)",
                s.max_pieces
            )
        } else {
            format!("(mirrored), adjudication after {} pieces", s.max_pieces)
        },
        s.a,
        s.c,
        s.stability,
        s.validate_every.map_or(
            "whenever it keeps validation at most a fifth of the games".to_string(),
            |v| format!("every {v} iterations")
        ),
        s.validate_games,
        s.confirm_games,
        s.seed
    );
    if s.validate_games < VALIDATE_GAMES || s.confirm_games < STOP_GAMES {
        let _ = writeln!(
            md,
            "Validation sizes below the contract's minimum ({VALIDATE_GAMES} periodic, {STOP_GAMES} final): a test \
             or smoke run, not a tuning result.\n"
        );
    }
    let _ = writeln!(
        md,
        "Wall-clock {}, {} iterations (final a_k = {:.4}, c_k = {:.4}), {} games played ({tuning} tuning, {validation} \
         validation). Stop: {}.\n",
        hms(st.seconds),
        st.k,
        g.a_k(st.k.max(1)),
        g.c_k(st.k.max(1)),
        tuning + validation,
        st.stop.as_deref().unwrap_or("still running")
    );
    match st.validations.last() {
        Some(v) if v.check == Check::Final && v.k == st.k => {
            let cut = if v.games < s.confirm_games {
                format!(
                    " (cut short after {} of {} games)",
                    v.games, s.confirm_games
                )
            } else {
                String::new()
            };
            let _ = writeln!(
                md,
                "Final validation (iteration {}, fresh seeds, tuned against start){cut}: {}.\n",
                v.k,
                validation_line(v)
            );
        }
        _ => md.push_str("No final validation was played.\n\n"),
    }
    if let Some(v) = stopping_sample(st) {
        let _ = writeln!(
            md,
            "Stopping sample (confirmation after iteration {}, the sample that met the stop): {}. It is biased \
             upward: confirmations are retested until one crosses the line, so the final validation above, on fresh \
             seeds, is the number to quote.\n",
            v.k,
            validation_line(v)
        );
    }
    match adopt(st) {
        Ok(()) => {
            let _ = writeln!(
                md,
                "weights.json: the tuned set is stored under `{}`.\n",
                s.preset
            );
        }
        Err(why) => {
            let _ = writeln!(md, "weights.json unchanged: {why}.\n");
        }
    }
    let _ = writeln!(
        md,
        "![{} tuning curve](tuning/{}.svg)\n",
        s.preset, s.preset
    );
    if !st.validations.is_empty() {
        md.push_str(
            "| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |\n\
             |---:|---|---:|---:|---|---:|---|---:|\n",
        );
        let stopping = stopping_sample(st);
        for v in &st.validations {
            let _ = writeln!(
                md,
                "| {} | {}{} | {} | {:.3} | [{:.3}, {:.3}] | {:+.0} | [{:+.0}, {:+.0}] | {} |",
                v.k,
                v.check.name(),
                if stopping.is_some_and(|s| std::ptr::eq(s, v)) {
                    " (stopping sample)"
                } else {
                    ""
                },
                v.games,
                v.win_rate,
                v.lo,
                v.hi,
                v.elo,
                v.elo_lo,
                v.elo_hi,
                v.mean_place.map_or("–".to_string(), |p| format!("{p:.2}"))
            );
        }
        md.push('\n');
    }
    md.push_str(
        "The 10 weights that moved most (in units of their perturbation scale):\n\n\
         | weight | start | tuned | change | change / scale |\n|---|---:|---:|---:|---:|\n",
    );
    for (i, moved) in moved_most(st, 10) {
        let _ = writeln!(
            md,
            "| `{}` | {} | {} | {:+.4} | {moved:+.2} |",
            Weights::fields()[i].0,
            st.start[i],
            st.theta[i],
            st.theta[i] as f64 - st.start[i] as f64,
        );
    }
    md.push('\n');
    md
}

/// The `n` coordinates with the largest |θ − start| / scale: (index, signed change in scale units).
pub(crate) fn moved_most(st: &State, n: usize) -> Vec<(usize, f64)> {
    let mut m: Vec<(usize, f64)> = Weights::fields()
        .iter()
        .enumerate()
        .map(|(i, f)| (i, (st.theta[i] as f64 - st.start[i] as f64) / f.1 as f64))
        .collect();
    m.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
    m.truncate(n);
    m
}

/// Trailing moving average of the batch scores over `window` iterations.
fn moving_average(scores: &[f64], window: usize) -> Vec<f64> {
    (0..scores.len())
        .map(|i| {
            let from = (i + 1).saturating_sub(window);
            scores[from..=i].iter().sum::<f64>() / (i + 1 - from) as f64
        })
        .collect()
}

/// The validation win rate (with its 95% interval) and the batch-score moving average against the iteration.
pub fn svg(st: &State) -> String {
    let (w, h) = (760.0, 410.0);
    let (left, right, top, bottom) = (60.0, 700.0, 56.0, 340.0);
    let kmax = st.k.max(1) as f64;
    let x = |k: f64| left + (right - left) * k / kmax;
    // left axis: win rate 0..1; right axis: batch score −1..1 on the same height
    let y = |p: f64| bottom - (bottom - top) * p.clamp(0.0, 1.0);
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" \
         font-family=\"sans-serif\" font-size=\"12\">\n<rect width=\"{w}\" height=\"{h}\" fill=\"white\"/>\n"
    );
    let window = (st.history.len() / 10).clamp(1, 50);
    let _ = writeln!(
        s,
        "<text x=\"{left}\" y=\"20\" font-size=\"15\">{} tuning</text><text x=\"{left}\" y=\"40\">validation win \
         rate against the start weights (95% Wilson interval); batch score θ+ vs θ−, moving average over {window}</text>",
        st.settings.preset
    );
    for (p, label) in [
        (0.0, "-1"),
        (0.25, "-0.5"),
        (0.5, "0"),
        (0.75, "0.5"),
        (1.0, "1"),
    ] {
        let _ = writeln!(
            s,
            "<line x1=\"{left}\" y1=\"{0}\" x2=\"{right}\" y2=\"{0}\" stroke=\"#ddd\"/>\
             <text x=\"{1}\" y=\"{2}\" text-anchor=\"end\">{p:.2}</text>\
             <text x=\"{3}\" y=\"{2}\">{label}</text>",
            y(p),
            left - 6.0,
            y(p) + 4.0,
            right + 6.0
        );
    }
    let _ = writeln!(
        s,
        "<line x1=\"{left}\" y1=\"{0}\" x2=\"{right}\" y2=\"{0}\" stroke=\"#c33\" stroke-dasharray=\"6 4\"/>\
         <text x=\"{1}\" y=\"{2}\" fill=\"#c33\" text-anchor=\"end\">stop: a {STOP_GAMES}-game confirmation at 0.80 \
         (or +250 Elo)</text>",
        y(0.8),
        right - 4.0,
        y(0.8) - 4.0
    );
    let _ = writeln!(
        s,
        "<rect x=\"{left}\" y=\"{top}\" width=\"{}\" height=\"{}\" fill=\"none\" stroke=\"#333\"/>",
        right - left,
        bottom - top
    );
    for i in 0..=5 {
        let k = (kmax * i as f64 / 5.0).round();
        let _ = writeln!(
            s,
            "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\">{k}</text>",
            x(k),
            bottom + 16.0
        );
    }
    let _ = writeln!(
        s,
        "<text x=\"{}\" y=\"{}\" text-anchor=\"middle\">iteration</text>\
         <text x=\"14\" y=\"{}\" transform=\"rotate(-90 14 {})\" text-anchor=\"middle\" fill=\"#1f5fbf\">win rate</text>\
         <text x=\"{}\" y=\"{}\" transform=\"rotate(90 {} {})\" text-anchor=\"middle\" fill=\"#888\">batch score</text>",
        (left + right) / 2.0,
        bottom + 32.0,
        (top + bottom) / 2.0,
        (top + bottom) / 2.0,
        w - 14.0,
        (top + bottom) / 2.0,
        w - 14.0,
        (top + bottom) / 2.0
    );
    let scores: Vec<f64> = st.history.iter().map(|it| it.score).collect();
    let points: Vec<String> = moving_average(&scores, window)
        .iter()
        .zip(&st.history)
        .map(|(m, it)| format!("{:.1},{:.1}", x(it.k as f64), y((m + 1.0) / 2.0)))
        .collect();
    if !points.is_empty() {
        let _ = writeln!(
            s,
            "<polyline points=\"{}\" fill=\"none\" stroke=\"#888\" stroke-width=\"1.5\"/>",
            points.join(" ")
        );
    }
    for v in &st.validations {
        let (cx, color) = (
            x(v.k as f64),
            if v.check == Check::Periodic {
                "#1f5fbf"
            } else {
                "#d0701a"
            },
        );
        let _ = writeln!(
            s,
            "<line x1=\"{cx:.1}\" y1=\"{:.1}\" x2=\"{cx:.1}\" y2=\"{:.1}\" stroke=\"{color}\"/>\
             <circle cx=\"{cx:.1}\" cy=\"{:.1}\" r=\"3.5\" fill=\"{color}\"><title>iteration {}: {}</title></circle>",
            y(v.lo),
            y(v.hi),
            y(v.win_rate),
            v.k,
            validation_line(v)
        );
    }
    let _ = writeln!(
        s,
        "<text x=\"{left}\" y=\"{}\" fill=\"#1f5fbf\">● periodic validation</text>\
         <text x=\"{}\" y=\"{}\" fill=\"#d0701a\">● confirmation / final ({} games)</text>\
         <text x=\"{}\" y=\"{}\" fill=\"#888\">— batch score (θ+ vs θ−)</text>",
        h - 12.0,
        left + 170.0,
        h - 12.0,
        st.settings.confirm_games,
        left + 420.0,
        h - 12.0
    );
    s.push_str("</svg>\n");
    s
}

/// Writes the tuned set into `<root>/weights.json` (when `adopt` agrees), the preset's section of `<root>/TUNING.md`
/// and `<root>/tuning/<preset>.svg`, holding the lock on `<root>/tuning/.lock` (released when the file closes, also
/// when the process dies).
pub fn write_outputs(root: &Path, st: &State, threads: usize) -> Result<(), String> {
    let preset = &st.settings.preset;
    let dir = root.join("tuning");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let lock_path = dir.join(".lock");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .and_then(|f| f.lock().map(|()| f))
        .map_err(|e| format!("{}: {e}", lock_path.display()))?;
    if adopt(st).is_ok() {
        update_weights(&root.join("weights.json"), preset, &weights(&st.theta))?;
    }
    let md = root.join("TUNING.md");
    let doc = match std::fs::read_to_string(&md) {
        Ok(doc) => doc,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("{}: {e}", md.display())),
    };
    write_atomic(&md, &replace_section(&doc, preset, &section(st, threads)))?;
    write_atomic(&dir.join(format!("{preset}.svg")), &svg(st))?;
    drop(lock);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("tb-tuner-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// On a copy of the project's weights.json, whatever sets it holds (a re-tune adds members): a preset without a
    /// member gets a new last member, an existing member is replaced in place.
    #[test]
    fn weights_update_keeps_the_other_sets() {
        let dir = temp("report_weights");
        let path = dir.join("weights.json");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../weights.json");
        let mut original = std::fs::read_to_string(root).unwrap();
        let mut before: WeightSets = serde_json::from_str(&original).unwrap();
        let names = tb_engine::presets::preset_names();
        let added = match names.iter().find(|n| !before.0.contains_key(**n)) {
            Some(n) => *n,
            // every preset has a member: start from the file without the first preset's one
            None => {
                before.0.remove(names[0]);
                original = serde_json::to_string_pretty(&before).unwrap() + "\n";
                names[0]
            }
        };
        std::fs::write(&path, &original).unwrap();
        let tuned = Weights {
            tsd: 3.25,
            ..Weights::default()
        };
        update_weights(&path, added, &tuned).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let after: WeightSets = serde_json::from_str(&text).unwrap();
        assert_eq!(after.0[added], tuned);
        assert_eq!(after.0.len(), before.0.len() + 1);
        for (k, v) in &before.0 {
            assert_eq!(&after.0[k], v, "{k}");
        }
        // the other members' text is unchanged: the original file is a prefix, the new set the last member
        let cut = original.trim_end().len() - 1;
        assert!(text.starts_with(original[..cut].trim_end()));
        assert!(text.ends_with(&format!(
            "  \"{added}\": {}\n}}\n",
            serde_json::to_string_pretty(&tuned)
                .unwrap()
                .replace('\n', "\n  ")
        )));
        // replacing an existing key in place
        let spans = |t: &str| -> Vec<(String, String)> {
            members(t)
                .into_iter()
                .map(|(k, a, b)| (k, t[a..b].to_string()))
                .collect()
        };
        // a member other than `default` and the one just added (the added one if there is none)
        let key = before
            .0
            .keys()
            .find(|k| *k != "default")
            .map_or(added, |k| k.as_str());
        let retuned = Weights {
            tsd: 2.75,
            ..Weights::default()
        };
        update_weights(&path, key, &retuned).unwrap();
        let replaced = std::fs::read_to_string(&path).unwrap();
        let (old, new) = (spans(&text), spans(&replaced));
        assert_eq!(old.len(), new.len());
        for (o, n) in old.iter().zip(&new) {
            assert_eq!(o.0, n.0);
            assert_eq!(o.1 == n.1, o.0 != key, "{}", o.0);
        }
        let again: WeightSets = serde_json::from_str(&replaced).unwrap();
        assert_eq!(again.0[key], retuned);
        assert_eq!(again.0.get("default"), before.0.get("default"));
        // a missing file
        let fresh = dir.join("new.json");
        update_weights(&fresh, "blitz", &tuned).unwrap();
        let only: WeightSets =
            serde_json::from_str(&std::fs::read_to_string(&fresh).unwrap()).unwrap();
        assert_eq!(only.0.keys().collect::<Vec<_>>(), ["blitz"]);
    }

    #[test]
    fn tuning_md_sections_are_replaced_in_place() {
        let doc = "# Tuning\n\nintro\n\n<!-- tuning:a:start -->\nold a\n<!-- tuning:a:end -->\n\n\
                   <!-- tuning:b:start -->\nold b\n<!-- tuning:b:end -->\n\nfooter\n";
        let new = replace_section(doc, "a", "new a\n");
        assert_eq!(
            new,
            "# Tuning\n\nintro\n\n<!-- tuning:a:start -->\nnew a\n<!-- tuning:a:end -->\n\n\
             <!-- tuning:b:start -->\nold b\n<!-- tuning:b:end -->\n\nfooter\n"
        );
        assert_eq!(replace_section(&new, "a", "new a\n"), new);
        let added = replace_section(doc, "c", "c\n");
        assert!(added.starts_with(doc.trim_end()));
        assert!(added.ends_with("\n\n<!-- tuning:c:start -->\nc\n<!-- tuning:c:end -->\n"));
        assert_eq!(
            replace_section("", "x", "body\n"),
            "# Tuning\n\n<!-- tuning:x:start -->\nbody\n<!-- tuning:x:end -->\n"
        );
    }

    /// A finished state of `preset` with a final validation at an even score.
    fn finished(preset: &str) -> State {
        use crate::games::Outcome;
        use crate::state::Settings;
        let settings = Settings {
            preset: preset.to_string(),
            players: 2,
            nodes: 200,
            pps: 3.0,
            games: 2,
            max_pieces: 100,
            a: 1.0,
            c: 1.0,
            stability: 50.0,
            validate_every: Some(1),
            validate_games: 2,
            confirm_games: 2,
            seed: 1,
        };
        let mut st = State::new(settings, &Weights::default());
        st.k = 1;
        st.theta[0] += 1.0;
        let even = [0.0, 1.0].map(|s| Outcome {
            diff: 2.0 * s - 1.0,
            share: s,
            place: None,
        });
        st.validations
            .push(Validation::new(1, Check::Final, &even, 2));
        st.stop = Some("test".to_string());
        st
    }

    /// Validation sizes below the contract's minimums (100 periodic, 400 final) are accepted for tests and smoke runs,
    /// and the section says so.
    #[test]
    fn small_validations_are_flagged() {
        let note = "below the contract's minimum";
        let mut st = finished("delta");
        assert!(section(&st, 1).contains(note));
        st.settings.validate_games = VALIDATE_GAMES;
        assert!(section(&st, 1).contains(note));
        st.settings.confirm_games = STOP_GAMES;
        assert!(!section(&st, 1).contains(note));
    }

    /// Two runs that stop at the same time in one root both keep their set and section, and a reader never sees a
    /// partly written weights.json.
    #[test]
    fn concurrent_outputs_lose_nothing() {
        let dir = temp("report_race");
        let original = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../weights.json"),
        )
        .unwrap();
        let (a, b) = (finished("alpha"), finished("beta"));
        for round in 0..30 {
            let root = dir.join(round.to_string());
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("weights.json"), &original).unwrap();
            let done = std::sync::atomic::AtomicBool::new(false);
            std::thread::scope(|s| {
                let reader = s.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        let text = std::fs::read_to_string(root.join("weights.json")).unwrap();
                        serde_json::from_str::<WeightSets>(&text).unwrap();
                    }
                });
                let wa = s.spawn(|| write_outputs(&root, &a, 1).unwrap());
                let wb = s.spawn(|| write_outputs(&root, &b, 1).unwrap());
                wa.join().unwrap();
                wb.join().unwrap();
                done.store(true, std::sync::atomic::Ordering::Relaxed);
                reader.join().unwrap();
            });
            let sets: WeightSets =
                serde_json::from_str(&std::fs::read_to_string(root.join("weights.json")).unwrap())
                    .unwrap();
            assert!(
                sets.0.contains_key("alpha") && sets.0.contains_key("beta"),
                "round {round}"
            );
            let md = std::fs::read_to_string(root.join("TUNING.md")).unwrap();
            assert!(
                md.contains("<!-- tuning:alpha:end -->") && md.contains("<!-- tuning:beta:end -->")
            );
        }
    }

    /// The tuned set replaces the preset's weights only after a complete final validation (all `--confirm-games`)
    /// that does not show it weaker than the start.
    #[test]
    fn a_weaker_tuned_set_is_not_adopted() {
        use crate::games::Outcome;
        let mut st = finished("gamma");
        assert_eq!(adopt(&st), Ok(()));
        let (won, lost) = [1.0, 0.0]
            .map(|s| Outcome {
                diff: 2.0 * s - 1.0,
                share: s,
                place: None,
            })
            .into();
        // a final validation cut short (a second STOP) after 10 of 400 games, however good
        st.settings.confirm_games = 400;
        st.validations = vec![Validation::new(1, Check::Final, &[won; 10], 2)];
        assert!(adopt(&st)
            .unwrap_err()
            .contains("cut short after 10 of 400"));
        assert!(
            section(&st, 1).contains("weights.json unchanged: the final validation was cut short")
        );
        st.settings.confirm_games = 40;
        st.validations = vec![Validation::new(1, Check::Final, &[lost; 40], 2)];
        assert!(adopt(&st).unwrap_err().contains("weaker"));
        st.validations.clear();
        assert!(adopt(&st).is_err());
        let dir = temp("report_adopt");
        std::fs::write(dir.join("weights.json"), "{}\n").unwrap();
        write_outputs(&dir, &st, 1).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("weights.json")).unwrap(),
            "{}\n"
        );
        assert!(std::fs::read_to_string(dir.join("TUNING.md"))
            .unwrap()
            .contains("weights.json unchanged"));
    }

    #[test]
    fn moving_average_trails() {
        assert_eq!(
            moving_average(&[1.0, -1.0, 1.0, 1.0], 2),
            [1.0, 0.0, 0.0, 1.0]
        );
    }
}
