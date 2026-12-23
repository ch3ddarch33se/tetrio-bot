//! Piece movement, rotation with kicks, and spin detection on the integer grid.

use crate::board::Board;
use crate::config::{KickSet, RuleConfig, SpinRule};
use crate::kicks::{corner_table, kick_list};
use crate::kicks_data::ADDITIONAL_OFFSETS;
use crate::piece::{cells, Piece, PieceState, Spin};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RotDir {
    Cw,
    Ccw,
    Flip,
}

/// A successful rotation. `kick_index` 0 = in place, otherwise 1 + the index in the kick list;
/// `(dx, dy)` is the kick used in table coordinates (dy positive = down), (0, 0) in place.
/// `fin_or_tst`: the rotation used the 4th entry of its kick list (`kick_index == 4`); it upgrades a mini T-spin to
/// a full one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rotated {
    pub state: PieceState,
    pub kick_index: u8,
    pub dx: i8,
    pub dy: i8,
    pub fin_or_tst: bool,
}

/// A cell as the falling piece sees the matrix: occupied, out of bounds, or in the topmost row. The client's falling
/// y always has a fraction (spawn `this.B-2.04+r`, kicks `Math.floor(n)+.1+r+u`, in-place rotations `n+u`, falls
/// `a%1==0&&(a+=1e-6)`, push-ups and the clutch `y-=1`), so a cell in top-down row 0 sits at y in (−1, 0), which
/// IsOccupied refuses before rounding up; IsLegalAtPos, the corner test and ARS's centre-column scan all read it.
// src: TETR.IO client (tetrio.js 2026-12) IsOccupied `n<0||n>=e.W||(s<0||s>=e.T||(s=Math.ceil(s),void 0===
// t.board[s]||null!==t.board[s][n]))`, IsLegalAtPos `r(n+(e-c.dx),s+(t-c.dy))`
#[inline]
fn blocked(board: &Board, x: i32, y: i32) -> bool {
    y >= board.total_rows() as i32 - 1 || board.occupied(x, y)
}

/// The falling piece at `s` overlaps a `blocked` cell.
#[inline]
pub fn collides(board: &Board, rules: &RuleConfig, s: PieceState) -> bool {
    cells(rules.kickset, s.piece, s.rot)
        .iter()
        .any(|&(dx, dy)| blocked(board, s.x as i32 + dx as i32, s.y as i32 + dy as i32))
}

#[inline]
fn moved(board: &Board, rules: &RuleConfig, s: PieceState, dx: i8, dy: i8) -> Option<PieceState> {
    let t = PieceState {
        x: s.x + dx,
        y: s.y + dy,
        ..s
    };
    (!collides(board, rules, t)).then_some(t)
}

/// Move left (dx = −1) or right (dx = +1) if the target is legal.
// src: triangle.js v4.2.8 engine/utils/tetromino/index.ts moveLeft/moveRight
#[inline]
pub fn try_shift(board: &Board, rules: &RuleConfig, s: PieceState, dx: i8) -> Option<PieceState> {
    moved(board, rules, s, dx, 0)
}

#[inline]
pub fn try_down(board: &Board, rules: &RuleConfig, s: PieceState) -> Option<PieceState> {
    moved(board, rules, s, 0, -1)
}

pub fn drop_to_floor(board: &Board, rules: &RuleConfig, mut s: PieceState) -> PieceState {
    while let Some(t) = try_down(board, rules, s) {
        s = t;
    }
    s
}

/// Rotate with kicks: the in-place position first, then each kick `(dx, dy)` at `(x + dx, y − dy)`; first legal wins.
/// Flip (180) is refused unless `allow_180`. Under ARS a kicked L/J/T rotation must also pass the centre-column
/// rule (`centre_column_allows`).
// src: TETR.IO client (tetrio.js 2026-12) ComputeKick (same order as triangle.js v4.2.8 utils/kicks/index.ts performKick)
pub fn try_rotate(
    board: &Board,
    rules: &RuleConfig,
    s: PieceState,
    dir: RotDir,
) -> Option<Rotated> {
    let delta = match dir {
        RotDir::Cw => 1,
        RotDir::Ccw => 3,
        RotDir::Flip if rules.allow_180 => 2,
        RotDir::Flip => return None,
    };
    let to = (s.rot + delta) & 3;
    let target = PieceState { rot: to, ..s };
    if !collides(board, rules, target) {
        return Some(Rotated {
            state: target,
            kick_index: 0,
            dx: 0,
            dy: 0,
            fin_or_tst: false,
        });
    }
    let centre_rule =
        rules.kickset == KickSet::Ars && matches!(s.piece, Piece::L | Piece::J | Piece::T);
    for (i, &(dx, dy)) in kick_list(rules.kickset, s.piece, s.rot, to)
        .iter()
        .enumerate()
    {
        let t = PieceState {
            x: s.x + dx,
            y: s.y - dy,
            ..target
        };
        if !collides(board, rules, t) && (!centre_rule || centre_column_allows(board, s)) {
            return Some(Rotated {
                state: t,
                kick_index: i as u8 + 1,
                dx,
                dy,
                // src: TETR.IO client (tetrio.js 2026-12) _InternalRotate `kick = min(31, index)` (0-based) and
                // IsTSpin `3 === falling.kick && (o = "normal")`: the 4th entry, for any rotation (NOTES.md §2.2)
                fin_or_tst: i == 3,
            });
        }
    }
    None
}

/// ARS centre-column rule for a kicked L/J/T rotation: scan the 3×3 box around the centre of the ORIGINAL position
/// in the client's order; the first occupied cell rejects the kick if it lies in the centre column, otherwise (or
/// when no cell is occupied) the kick is allowed. `(x, y)` is the offset-free box, so the centre is `(x+1, y−1)`
/// and rule `(e, d)` (d positive = down) tests `(x + 1 + e, y − 1 − d)`; a `blocked` cell counts as occupied.
// src: TETR.IO client (tetrio.js 2026-12) ComputeKick (`IsOccupied(x − l + e, y − c + s)` over
// `ARS.center_column = {pieces: [l, j, t], rules: [[-1,-1],[0,-1],[1,-1],[-1,0],[0,0],[1,0],[-1,1],[0,1],[1,1]]}`)
fn centre_column_allows(board: &Board, s: PieceState) -> bool {
    const RULES: [(i32, i32); 9] = [
        (-1, -1),
        (0, -1),
        (1, -1),
        (-1, 0),
        (0, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
    ];
    let (cx, cy) = (s.x as i32 + 1, s.y as i32 - 1);
    RULES
        .iter()
        .find(|&&(e, d)| blocked(board, cx + e, cy - d))
        .is_none_or(|&(e, _)| e != 0)
}

/// The piece cannot move left, right, up or down by one cell.
// src: triangle.js v4.2.8 engine/utils/tetromino/index.ts isAllSpinPosition
pub fn is_immobile(board: &Board, rules: &RuleConfig, s: PieceState) -> bool {
    [(-1, 0), (1, 0), (0, 1), (0, -1)]
        .iter()
        .all(|&(dx, dy)| moved(board, rules, s, dx, dy).is_none())
}

/// Corner rule. The corner table is anchored at the offset-adjusted box (the client's x includes the current
/// rotation's offset; for every kickset without offsets this equals triangle, which never applies offsets).
// src: TETR.IO client (tetrio.js 2026-12) IsTSpin helper s() (triangle.js v4.2.8 engine/index.ts #detectSpinFromCorners)
fn corner_spin(board: &Board, rules: &RuleConfig, s: PieceState, fin_or_tst: bool) -> Spin {
    let Some(table) = corner_table(s.piece) else {
        return Spin::None;
    };
    // A piece that can still fall is no spin (y grows downwards in the client).
    // src: TETR.IO client (tetrio.js 2026-12) IsTSpin helper s(): `if(e.bm.IsLegalAtPos(t.falling.type,t.falling.x,
    // t.falling.y+1,t.falling.r))return!1`
    if try_down(board, rules, s).is_some() {
        return Spin::None;
    }
    let rot = (s.rot & 3) as usize;
    let (aox, aoy) = ADDITIONAL_OFFSETS[rules.kickset as usize][s.piece as usize][rot];
    let (bx, by) = (s.x as i32 + aox as i32, s.y as i32 - aoy as i32);
    let (mut corners, mut front) = (0, 0);
    for &(cdx, cdy, front_rots) in &table[rot] {
        if blocked(board, bx + cdx as i32 + 1, by - cdy as i32 - 1) {
            corners += 1;
            if front_rots >> rot & 1 != 0 {
                front += 1;
            }
        }
    }
    if corners < 3 {
        return Spin::None;
    }
    // types_mini is ["t"] in every spin rule (src: kicks/data.ts spinbonusRules).
    if fin_or_tst || s.piece != Piece::T || front == 2 {
        Spin::Full
    } else {
        Spin::Mini
    }
}

/// Spin of the piece at `s`, evaluated right after a successful rotation into `s`.
// src: TETR.IO client (tetrio.js 2026-12) IsTSpin (triangle.js v4.2.8 engine/index.ts #detectSpin)
pub fn detect_spin(board: &Board, rules: &RuleConfig, s: PieceState, fin_or_tst: bool) -> Spin {
    let is_t = s.piece == Piece::T;
    let tc = || corner_spin(board, rules, s, fin_or_tst);
    let im = |spin: Spin| {
        if is_immobile(board, rules, s) {
            spin
        } else {
            Spin::None
        }
    };
    match rules.spins {
        SpinRule::None => Spin::None,
        SpinRule::TSpins if is_t => tc(),
        SpinRule::TSpinsPlus if is_t => tc().max(im(Spin::Mini)),
        SpinRule::TSpins | SpinRule::TSpinsPlus => Spin::None,
        // For T the corner result is final in `all` / `all-mini` (the source's "none" string is truthy).
        SpinRule::All | SpinRule::AllMini if is_t => tc(),
        SpinRule::AllPlus | SpinRule::AllMiniPlus if is_t => tc().max(im(Spin::Mini)),
        SpinRule::All | SpinRule::AllPlus => im(Spin::Full),
        SpinRule::AllMini | SpinRule::AllMiniPlus => im(Spin::Mini),
        // NOTES.md §2.2: a T is mini when the corner rule passes (whatever its result) or when it is immobile.
        SpinRule::MiniOnly if is_t && tc() != Spin::None => Spin::Mini,
        SpinRule::MiniOnly => im(Spin::Mini),
        SpinRule::Handheld => tc(),
        // src: triangle.js v4.2.8 engine/utils/tetromino/index.ts isStupidSpinPosition
        SpinRule::Stupid => {
            if try_down(board, rules, s).is_none() {
                Spin::Full
            } else {
                Spin::None
            }
        }
    }
}
