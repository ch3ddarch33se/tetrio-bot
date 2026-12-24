// Canvas 2D rendering of the wasm snapshot (NOTES.md §5): one large board for the focused seat (hold, next queue,
// garbage meter, B2B / combo / surge counters, clear text, stats, objective or the Quick Play HUD: altitude, floor,
// climb speed) and a responsive grid of small boards for the other seats (meter, B2B / surge, APM / PPS, the height,
// score or lines left, KO / rank overlays; hold and queue when there is room). A small board can carry a note of what
// its bot let go on purpose (`notes`; over it or beside it, moving nothing). Every board: targeting badges (→ its
// targets, ◎ targeted by n; the boards the focused seat targets are outlined), "KILL n" while a bot's last search
// planned a lethal spike of n lines, and a pulsing red frame while the garbage coming in is lethal. Quick Play
// unclearable rows (`U`) are drawn dark and hatched, the cells of a closed wound row that will open (`W`) as garbage
// with a red mark and the clears left. Pieces (the five-cell I5 included) are drawn from the engine's own shapes
// (`info.pieces`): their spawn cells under the match's kickset for hold and next, and the snapshot's cells (one pair
// per cell) for the falling piece and its ghost. Boards are drawn in device pixels with integer cell sizes
// (devicePixelRatio-aware, crisp at any zoom) from bevelled cell sprites prepared once per size; text lives in the DOM
// and is only written when it changes.

import { formatTime, metres, missedText } from './versus.js';

/** Rows drawn above the visible matrix (pieces spawn there). */
const BUFFER_ROWS = 3;
const SMALL_BUFFER_ROWS = 2;
const FLASH_MS = 170;
/** Frames a note of what a bot let go stays (two seconds). */
const NOTE_FRAMES = 120;
const GAP = 10; // px between small boards (matches .others gap)
const FOOT_MIN_CS = 8; // small boards show APM / PPS from this cell size on
const MIN_SMALL_CS = 5; // smaller boards beside the large one are unreadable: they go below it instead
const smallFont = (cs) => Math.max(9, Math.min(14, cs * 0.9));

const COLORS = {
  I: '#30c6e6', O: '#f2c64a', T: '#b45ee0', S: '#5cc84f', Z: '#e9504f', J: '#4a6cf0', L: '#f28c3a', G: '#717784',
  U: '#2f323c', W: '#717784',
};
const SEGMENT_COLORS = { travelling: '#8a909e', caution: '#f4c14d', danger: '#f5843a', ready: '#ff3d4a' };
const ENTERING_COLOR = '#d9dde6';
const WINDUP_COLOR = '#b46cff';
// Quick Play floors 1..10 (NOTES.md §2.9).
const FLOORS = [
  'HALL OF BEGINNINGS', 'THE HOTEL', 'THE CASINO', 'THE ARENA', 'THE MUSEUM',
  'ABANDONED OFFICES', 'THE LABORATORY', 'THE CORE', 'CORRUPTION', 'PLATFORM OF THE GODS',
];
const floorName = (f) => FLOORS[f - 1] ?? '';

/** Width of a hold / next slot in preview cells: the widest piece (the I5: 5) and a margin. */
const slotCells = (shapes) => Math.max(4, ...Object.values(shapes).map((s) => s.w)) + 0.6;

/**
 * Preview shapes from `info.pieces` for one kickset: name → {color (board letter), cells: [[x, y]] (x right, y
 * down, from 0), w, h}.
 */
function previewShapes(pieces, kickset) {
  const out = {};
  for (const p of pieces) {
    const flat = p.spawn[kickset] ?? Object.values(p.spawn)[0];
    const pts = [];
    for (let i = 0; i < flat.length; i += 2) pts.push([flat[i], -flat[i + 1]]);
    const x0 = Math.min(...pts.map(([x]) => x));
    const y0 = Math.min(...pts.map(([, y]) => y));
    const cells = pts.map(([x, y]) => [x - x0, y - y0]);
    out[p.piece] = {
      color: p.color,
      cells,
      w: Math.max(...cells.map(([x]) => x)) + 1,
      h: Math.max(...cells.map(([, y]) => y)) + 1,
    };
  }
  return out;
}

const spriteCache = new Map();

function canvas(w, h) {
  const c = document.createElement('canvas');
  c.width = w;
  c.height = h;
  return c;
}

/** A filled cell with a bevel (light top / left, dark bottom / right). */
function cellSprite(ch, s) {
  const id = `c${ch}${s}`;
  let c = spriteCache.get(id);
  if (c) return c;
  c = canvas(s, s);
  const g = c.getContext('2d');
  g.fillStyle = COLORS[ch] ?? COLORS.G;
  g.fillRect(0, 0, s, s);
  if (s >= 6) {
    const b = Math.max(1, Math.round(s * 0.13));
    const quad = (style, pts) => {
      g.fillStyle = style;
      g.beginPath();
      g.moveTo(pts[0], pts[1]);
      for (let i = 2; i < pts.length; i += 2) g.lineTo(pts[i], pts[i + 1]);
      g.closePath();
      g.fill();
    };
    quad('rgba(255,255,255,0.34)', [0, 0, s, 0, s - b, b, b, b]);
    quad('rgba(255,255,255,0.16)', [0, 0, b, b, b, s - b, 0, s]);
    quad('rgba(0,0,0,0.32)', [0, s, b, s - b, s - b, s - b, s, s]);
    quad('rgba(0,0,0,0.2)', [s, 0, s, s, s - b, s - b, s - b, b]);
    g.fillStyle = 'rgba(255,255,255,0.06)';
    g.fillRect(b, b, s - 2 * b, Math.round((s - 2 * b) / 2));
  } else {
    g.fillStyle = 'rgba(0,0,0,0.3)';
    g.fillRect(0, s - 1, s, 1);
  }
  if (ch === 'U') {
    // unclearable: hatched
    g.strokeStyle = 'rgba(255,255,255,0.13)';
    g.lineWidth = Math.max(1, s / 10);
    g.beginPath();
    for (let k = -s; k < s; k += Math.max(3, s / 3)) {
      g.moveTo(k, s);
      g.lineTo(k + s, 0);
    }
    g.stroke();
  } else if (ch === 'W') {
    // a wound cell: garbage that opens when the countdown ends
    const b = Math.max(1, Math.round(s * 0.12));
    g.strokeStyle = '#ff5b6e';
    g.lineWidth = b;
    g.strokeRect(b / 2, b / 2, s - b, s - b);
  }
  spriteCache.set(id, c);
  return c;
}

/** The ghost: a faint fill with a coloured inner outline. */
function ghostSprite(ch, s) {
  const id = `g${ch}${s}`;
  let c = spriteCache.get(id);
  if (c) return c;
  c = canvas(s, s);
  const g = c.getContext('2d');
  const color = COLORS[ch] ?? COLORS.G;
  g.globalAlpha = 0.2;
  g.fillStyle = color;
  g.fillRect(0, 0, s, s);
  g.globalAlpha = 0.75;
  const lw = Math.max(1, Math.round(s / 14));
  g.strokeStyle = color;
  g.lineWidth = lw;
  g.strokeRect(lw / 2 + 0.5, lw / 2 + 0.5, s - lw - 1, s - lw - 1);
  spriteCache.set(id, c);
  return c;
}

/** Sprites indexed by char code (anything unknown is drawn as garbage). */
function spriteTable(make, s) {
  const table = new Array(128).fill(make('G', s));
  for (const ch of 'IJLOSTZUW') table[ch.charCodeAt(0)] = make(ch, s);
  return table;
}

function el(tag, className, text) {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text !== undefined) e.textContent = text;
  return e;
}

function setText(e, text) {
  if (e._t !== text) {
    e._t = text;
    e.textContent = text;
  }
}

/** Sets the backing store (device px) and the CSS size of a canvas. */
function sizeCanvas(c, w, h, dpr) {
  if (c.width !== w || c.height !== h) {
    c.width = w;
    c.height = h;
  }
  c.style.width = `${w / dpr}px`;
  c.style.height = `${h / dpr}px`;
}

/** One seat's board, as the large focused view or a small one. */
class View {
  constructor(index, big) {
    this.index = index;
    this.big = big;
    this.el = el('div', `view ${big ? 'big' : 'small'}`);
    this.el.dataset.seat = String(index);
    const head = el('div', 'head');
    this.name = el('span', 'name');
    this.tgt = el('span', 'badge tgt');
    this.tgt.title = 'targeting';
    this.tby = el('span', 'badge tby');
    this.tby.title = 'targeted by';
    this.killBadge = el('span', 'badge kill');
    this.killBadge.title = 'its search plans a lethal spike of this many lines';
    head.append(this.name, this.tgt, this.tby);
    const row = el('div', 'row');
    this.board = el('canvas', 'board');
    this.ov = el('div', 'ov');
    const well = el('div', 'well');
    well.append(this.board, this.ov);
    // big: in the head; small: over the top of the board, so that it never moves the board
    (big ? head : well).append(this.killBadge);
    this.hold = el('canvas', 'hold');
    this.next = el('canvas', 'next');
    if (big) {
      this.left = el('div', 'side left');
      this.pop = el('div', 'pop');
      this.counters = el('div', 'counters');
      this.b2b = this.#counter('b2b', 'B2B');
      this.combo = this.#counter('combo', 'COMBO');
      this.surge = this.#counter('surge', 'SURGE');
      this.blight = this.#counter('blight', 'BLIGHT');
      this.stats = el('dl', 'stats');
      this.statEls = {};
      this.left.append(el('div', 'label', 'HOLD'), this.hold, this.pop, this.counters, this.stats);
      this.right = el('div', 'side right');
      this.objective = el('div', 'objective');
      this.right.append(el('div', 'label', 'NEXT'), this.next, this.objective);
      row.append(this.left, well, this.right);
    } else {
      this.note = el('div', 'note');
      row.append(this.hold, well, this.next, this.note);
      this.foot = el('div', 'foot');
      this.apm = el('span');
      this.pps = el('span');
      this.alt = el('span', 'alt');
      this.sb2b = el('span', 'b2b');
      this.ssurge = el('span', 'surge');
      this.letGo = el('span', 'let-go');
      this.letGo.title = 'made on purpose';
      this.foot.append(this.alt, this.apm, this.pps, this.sb2b, this.ssurge);
    }
    this.el.append(head, row);
    if (!big) this.el.append(this.foot);
    this.ctx = this.board.getContext('2d');
    this.holdCtx = this.hold.getContext('2d');
    this.nextCtx = this.next.getContext('2d');
    this.flash = [];
    this.flashAt = -Infinity;
    this.classes = '';
    this.reset();
  }

  /** The view's state classes (out, lethal, targeted by the focused seat); written only when they change. */
  #state(out, lethal, targeted) {
    const key = `${out}${lethal}${targeted}`;
    if (key === this.classes) return;
    this.classes = key;
    this.el.classList.toggle('out', out);
    this.el.classList.toggle('lethal', lethal);
    this.el.classList.toggle('targeted', targeted);
  }

  #counter(cls, label) {
    const c = el('div', `counter ${cls}`);
    const v = el('span', 'v');
    c.append(el('span', 'k', label), v);
    c.hidden = true;
    this.counters.append(c);
    return { box: c, v };
  }

  /** Forgets per-game state (new match). */
  reset() {
    this.pieces = null;
    this.rows = null;
    this.end = null;
    this.clearFrame = null;
    this.flashAt = -Infinity;
    this.ovKey = null;
    this.drawnHold = undefined;
    this.drawnQueue = undefined;
    if (this.pop) this.pop.classList.remove('show');
    if (this.note) this.#showNote(null);
  }

  /** The note of what the seat's bot let go on purpose (`text`), or null: hidden (its text stays while it fades). */
  #showNote(text) {
    if (text !== null) setText(this.note, text);
    if (this.noteShown === (text !== null)) return;
    this.noteShown = text !== null;
    this.note.classList.toggle('show', this.noteShown);
  }

  /** Sizes everything for a cell size of `cs` CSS px. `sides`: draw hold and queue (always for the big view).
   *  `shapes`: the preview shapes (`previewShapes`). `room`: the height the view may take (big view). */
  layout(cs, dpr, rules, sides, shapes, room) {
    const c = Math.max(2, Math.round(cs * dpr));
    this.c = c;
    this.shapes = shapes;
    this.w = rules.board_width;
    this.h = rules.board_height;
    this.buffer = this.big ? BUFFER_ROWS : SMALL_BUFFER_ROWS;
    this.meter = Math.max(3, Math.round(c * 0.5));
    this.bw = Math.max(1, Math.round(dpr));
    this.x0 = this.meter + Math.max(2, Math.round(c * 0.2)) + this.bw;
    this.y0 = this.buffer * c;
    this.W = this.x0 + this.w * c + this.bw;
    this.H = this.y0 + this.h * c + this.bw;
    sizeCanvas(this.board, this.W, this.H, dpr);
    // the board geometry in device px (read by the tests)
    Object.assign(this.board.dataset, { cell: c, x0: this.x0, y0: this.y0, rows: this.h });
    this.cells = spriteTable(cellSprite, c);
    this.ghosts = spriteTable(ghostSprite, c);
    this.bg = this.#background();

    this.sides = sides;
    this.hold.hidden = !sides;
    this.next.hidden = !sides;
    if (sides) {
      let pc = Math.max(2, Math.round(c * (this.big ? 0.72 : 0.62)));
      if (this.big) {
        // the queue leaves room for the objective below it: a column longer than the board would push the others down
        const objective = rules.mode === 'quickplay' ? 210 : 60;
        const queue = (room - 50 - objective) * dpr - this.y0;
        pc = Math.max(Math.round(8 * dpr), Math.min(pc, Math.floor(queue / (2.9 * Math.max(1, rules.next_count)))));
      }
      this.pc = pc;
      this.slotW = Math.round(slotCells(shapes) * pc);
      this.slotH = Math.round(2.9 * pc);
      this.previews = spriteTable(cellSprite, pc);
      sizeCanvas(this.hold, this.slotW, this.slotH, dpr);
      sizeCanvas(this.next, this.slotW, this.slotH * Math.max(1, rules.next_count), dpr);
      this.drawnHold = undefined;
      this.drawnQueue = undefined;
    }
    const top = `${this.y0 / dpr}px`;
    this.ov.style.top = top;
    this.el.style.setProperty('--well-top', `${this.y0 / dpr - 3}px`);
    if (this.big) {
      const side = Math.max(124, Math.ceil(this.slotW / dpr) + 4);
      this.el.style.setProperty('--side', `${side}px`);
      this.left.style.paddingTop = top;
      this.right.style.paddingTop = top;
      this.el.style.fontSize = `${Math.max(12, Math.min(16, cs * 0.6))}px`;
    } else {
      this.hold.style.marginTop = top;
      this.next.style.marginTop = top;
      // beside the board under the hold slot, or over the top of the board when that column is not drawn
      this.note.classList.toggle('over', !sides);
      this.note.style.top = `${(this.y0 + (sides ? this.slotH : 0)) / dpr + 6}px`;
      this.note.style.width = this.letGo.style.width = sides ? `${this.slotW / dpr + 6}px` : '';
      // the count: at the foot of that column, or with the other numbers below the board
      (sides ? this.note.parentElement : this.foot).append(this.letGo);
      this.el.style.fontSize = `${smallFont(cs)}px`;
      this.foot.hidden = cs < FOOT_MIN_CS;
      this.el.classList.toggle('narrow', cs < 12);
    }
  }

  /** Matrix, grid lines and meter track (drawn once per layout). */
  #background() {
    const { c, w, h, x0, y0 } = this;
    const bg = canvas(this.W, this.H);
    const g = bg.getContext('2d');
    g.fillStyle = '#151924';
    g.fillRect(0, y0, this.meter, h * c);
    g.fillStyle = '#0b0d13';
    g.fillRect(x0, y0, w * c, h * c);
    if (c >= 8) {
      g.fillStyle = 'rgba(255,255,255,0.045)';
      for (let x = 1; x < w; x++) g.fillRect(x0 + x * c, y0, 1, h * c);
      for (let y = 1; y < h; y++) g.fillRect(x0, y0 + y * c, w * c, 1);
    }
    return bg;
  }

  /** Draws `seat` of `snap`; `stage` is the game-state overlay (focused view only) or null; `targeted`: the
   *  focused seat targets this one; `notes`: show what its bot let go on purpose. True while animating. */
  draw(seat, snap, rules, stage, now, targeted, notes) {
    const { c, w, h, x0, y0, bw } = this;
    const g = this.ctx;
    const out = !seat.alive || seat.outcome !== null;
    if (out && this.end === null) this.end = snap.frame;
    this.#state(out, seat.lethal && !out, targeted && !out);
    this.#detectLock(seat, now);

    g.clearRect(0, 0, this.W, this.H);
    g.drawImage(this.bg, 0, 0);
    g.globalAlpha = out ? 0.45 : 1;
    const rows = seat.board;
    const top = Math.min(rows.length, h + this.buffer);
    // Quick Play Invisible: the stack is hidden (pieces vanish once they lock)
    const invisible = rules.mode === 'quickplay' && rules.mods.includes('invisible') && !out;
    for (let y = 0; y < top && !invisible; y++) {
      const row = rows[y];
      const py = y0 + (h - 1 - y) * c;
      for (let x = 0; x < row.length; x++) {
        const k = row.charCodeAt(x);
        if (k !== 46) g.drawImage(this.cells[k], x0 + x * c, py);
      }
    }
    if (seat.zenith?.wounds.length && c >= 12 && !invisible) this.#woundCounts(seat, top);
    const p = seat.piece;
    if (p && !out) {
      const k = (this.shapes[p.piece]?.color ?? p.piece).charCodeAt(0);
      for (let i = 0; i < p.ghost.length; i += 2) {
        if (p.ghost[i + 1] < h + this.buffer) g.drawImage(this.ghosts[k], x0 + p.ghost[i] * c, y0 + (h - 1 - p.ghost[i + 1]) * c);
      }
      g.globalAlpha = 1 - 0.45 * p.lock;
      for (let i = 0; i < p.cells.length; i += 2) {
        if (p.cells[i + 1] < h + this.buffer) g.drawImage(this.cells[k], x0 + p.cells[i] * c, y0 + (h - 1 - p.cells[i + 1]) * c);
      }
      g.globalAlpha = 1;
    }
    const flashing = now - this.flashAt < FLASH_MS;
    if (flashing) {
      g.globalAlpha = 0.55 * (1 - (now - this.flashAt) / FLASH_MS);
      g.fillStyle = '#ffffff';
      for (let i = 0; i < this.flash.length; i += 2) {
        g.fillRect(x0 + this.flash[i] * c, y0 + (h - 1 - this.flash[i + 1]) * c, c, c);
      }
    }
    g.globalAlpha = 1;
    this.#meter(seat, now);
    // matrix border (red while the incoming garbage is lethal)
    g.fillStyle = seat.lethal ? '#ff3d4a' : '#3a4256';
    g.fillRect(x0 - bw, y0, bw, h * c + bw);
    g.fillRect(x0 + w * c, y0, bw, h * c + bw);
    g.fillRect(x0 - bw, y0 + h * c, w * c + 2 * bw, bw);

    if (this.sides) this.#previews(seat);
    this.#text(seat, snap, rules, out, notes);
    this.#overlay(stage ?? this.#seatOverlay(seat, snap, rules));
    return flashing;
  }

  /** The clears left on the `W` cells of each closed wound row (rows with `W`, bottom-up = `zenith.wounds`). */
  #woundCounts(seat, top) {
    const { c, h, x0, y0 } = this;
    const g = this.ctx;
    g.font = `800 ${Math.round(c * 0.55)}px ui-monospace, Menlo, monospace`;
    g.textAlign = 'center';
    g.textBaseline = 'middle';
    g.fillStyle = '#ffffff';
    let k = 0;
    for (let y = 0; y < top; y++) {
      const row = seat.board[y];
      if (!row.includes('W')) continue;
      const left = seat.zenith.wounds[k++];
      if (left === undefined) break;
      for (let x = 0; x < row.length; x++) {
        if (row[x] === 'W') g.fillText(String(Math.max(0, left)), x0 + (x + 0.5) * c, y0 + (h - 0.5 - y) * c);
      }
    }
  }

  /** A lock that cleared nothing and tanked nothing: flash the cells it added. Any other change of the board
   *  (a clear, garbage rising) ends a flash, whose cells would be stale. */
  #detectLock(seat, now) {
    const { pieces, lines, tanked } = seat.stats;
    const prev = this.rows;
    if (lines !== this.lines || tanked !== this.tanked) this.flashAt = -Infinity;
    if (this.pieces !== null && pieces > this.pieces && lines === this.lines && tanked === this.tanked && prev) {
      const rows = seat.board;
      this.flash.length = 0;
      for (let y = 0; y < rows.length; y++) {
        const a = rows[y];
        const b = prev[y];
        for (let x = 0; x < a.length; x++) {
          if (a.charCodeAt(x) !== 46 && (b === undefined || b.charCodeAt(x) === 46)) this.flash.push(x, y);
        }
      }
      this.flashAt = now;
    }
    this.pieces = pieces;
    this.lines = lines;
    this.tanked = tanked;
    this.rows = seat.board;
  }

  #meter(seat, now) {
    const { c, h, y0 } = this;
    const g = this.ctx;
    const bottom = y0 + h * c;
    let y = bottom;
    const gap = c >= 10 ? Math.max(1, Math.round(c / 12)) : 0;
    const bar = (lines, color) => {
      const top = Math.max(y0, y - lines * c);
      if (top >= y) return;
      g.fillStyle = color;
      g.fillRect(0, top, this.meter, Math.max(1, y - top - gap));
      y = top;
    };
    if (seat.entering > 0) bar(seat.entering, ENTERING_COLOR);
    for (const s of seat.garbage) {
      const start = y;
      if (s.status === 'ready') g.globalAlpha = 0.7 + 0.3 * Math.sin(now / 70);
      bar(s.amount, SEGMENT_COLORS[s.status] ?? SEGMENT_COLORS.travelling);
      g.globalAlpha = 1;
      if (s.shielded && start > y) {
        g.fillStyle = 'rgba(120,190,255,0.85)';
        g.fillRect(0, y, Math.max(1, Math.round(this.meter / 4)), start - y - gap);
      }
    }
    // Quick Play windup: parts that enter the queue later
    for (const w of seat.zenith?.windup ?? []) bar(w.lines, WINDUP_COLOR);
  }

  #previews(seat) {
    const hold = seat.hold === null ? '' : seat.hold + (seat.hold_locked ? '!' : '');
    if (hold !== this.drawnHold) {
      this.drawnHold = hold;
      const g = this.holdCtx;
      g.clearRect(0, 0, this.hold.width, this.hold.height);
      if (seat.hold !== null) this.#shape(g, seat.hold, 0, seat.hold_locked);
    }
    const queue = seat.queue.join(' ');
    if (queue !== this.drawnQueue) {
      this.drawnQueue = queue;
      const g = this.nextCtx;
      g.clearRect(0, 0, this.next.width, this.next.height);
      for (let i = 0; i < seat.queue.length; i++) this.#shape(g, seat.queue[i], i * this.slotH, false);
    }
  }

  /** A preview centred in its slot. */
  #shape(g, piece, top, locked) {
    const shape = this.shapes[piece];
    if (!shape) return;
    const pc = this.pc;
    const ox = Math.round((this.slotW - shape.w * pc) / 2);
    const oy = top + Math.round((this.slotH - shape.h * pc) / 2);
    const sprite = this.previews[(locked ? 'G' : shape.color).charCodeAt(0)];
    g.globalAlpha = locked ? 0.55 : 1;
    for (const [x, y] of shape.cells) g.drawImage(sprite, ox + x * pc, oy + y * pc);
    g.globalAlpha = 1;
  }

  #text(seat, snap, rules, out, notes) {
    setText(this.name, seat.name ?? `Seat ${this.index + 1}`);
    const t = seat.targets;
    setText(this.tgt, t.length === 0 || out ? '' : t.length > 3 ? `→ ${t.length}` : `→ ${t.map((i) => i + 1).join(',')}`);
    setText(this.tby, seat.targeted_by > 0 && !out ? `◎ ${seat.targeted_by}` : '');
    setText(this.killBadge, seat.kill?.kill && !out && !snap.finished ? `KILL ${seat.kill.spike}` : '');
    const st = seat.stats;
    if (!this.big) {
      setText(this.alt, this.#standing(seat));
      const m = seat.missed;
      setText(this.letGo, notes && m ? `${m.count} mistake${m.count === 1 ? '' : 's'}` : '');
      const fresh = m && snap.frame - m.frame <= NOTE_FRAMES;
      this.#showNote(notes && fresh && !out && !snap.finished ? missedText(m.what) : null);
      setText(this.apm, `${st.apm.toFixed(1)} APM`);
      setText(this.pps, `${st.pps.toFixed(2)} PPS`);
      setText(this.sb2b, seat.b2b >= 2 && !out ? `B2B×${seat.b2b - 1}` : '');
      setText(this.ssurge, seat.surge > 0 && !out ? `S${seat.surge}` : '');
      return;
    }
    const frames = this.end ?? snap.frame;
    const solo = rules.mode === 'solo';
    this.#stat('Time', formatTime(frames));
    this.#stat('PPS', st.pps.toFixed(2));
    this.#stat('APM', st.apm.toFixed(1));
    this.#stat('VS', st.vs.toFixed(1));
    this.#stat('Pieces', String(st.pieces));
    this.#stat('Lines', String(st.lines));
    this.#stat('Attack', String(st.attack));
    this.#stat('Score', solo ? st.score.toLocaleString('en-US') : null);
    this.#stat('Level', rules.levels ? `${seat.level.level}` : null);
    this.#counterValue(this.b2b, seat.b2b >= 2 ? `×${seat.b2b - 1}` : null);
    this.#counterValue(this.combo, seat.combo >= 2 ? String(seat.combo - 1) : null);
    this.#counterValue(this.surge, seat.surge > 0 ? String(seat.surge) : null);
    // Double Hole reversed: the next clear sends 1.75 times as much
    this.#counterValue(this.blight, seat.blighted ? '×1.75' : null);
    this.#objective(seat, rules);
    const cl = seat.clear;
    if (cl && cl.frame !== this.clearFrame) {
      this.clearFrame = cl.frame;
      this.pop.replaceChildren();
      if (cl.text) this.pop.append(el('div', 'main', cl.text));
      if (cl.all_clear) this.pop.append(el('div', 'ac', 'ALL CLEAR'));
      if (cl.b2b >= 2) this.pop.append(el('div', 'sub', `B2B ×${cl.b2b - 1}`));
      if (cl.combo >= 2) this.pop.append(el('div', 'sub', `${cl.combo - 1} COMBO`));
      if (cl.surge > 0) this.pop.append(el('div', 'sub', `SURGE ${cl.surge}`));
      if (cl.sent > 0) this.pop.append(el('div', 'sent', `+${cl.sent}`));
      this.pop.classList.remove('show');
      void this.pop.offsetWidth; // restart the animation
      this.pop.classList.add('show');
    }
  }

  /** Where a seat stands towards the goal: its height and floor (as short as can be: small boards have no room to
   *  spare), score or lines left ('' in a match for the KO). */
  #standing({ zenith, objective, stats }) {
    if (zenith) return `${metres(zenith.altitude)} F${zenith.floor}`;
    if (objective?.kind === 'timed') return `${stats.score.toLocaleString('en-US')} points`;
    if (objective?.kind === 'lines') return `${objective.left} lines left`;
    return '';
  }

  #stat(label, value) {
    let s = this.statEls[label];
    if (!s) {
      s = { dt: el('dt', '', label), dd: el('dd') };
      s.dd.dataset.stat = label.toLowerCase();
      this.stats.append(s.dt, s.dd);
      this.statEls[label] = s;
    }
    s.dt.hidden = s.dd.hidden = value === null;
    if (value !== null) setText(s.dd, value);
  }

  #counterValue(counter, value) {
    counter.box.hidden = value === null;
    if (value !== null) setText(counter.v, value);
  }

  /** The objective panel: one or more {label, value, sub?, progress?} items (key = data-objective). */
  #objective(seat, rules) {
    const items = [];
    const o = seat.objective;
    const z = seat.zenith;
    if (o && o.kind === 'lines') {
      items.push({ label: 'LINES LEFT', value: String(o.left), progress: 1 - o.left / o.target });
    } else if (o && o.kind === 'timed') {
      items.push({ label: 'TIME LEFT', value: formatTime(o.left).replace(/\d$/, ''), progress: 1 - o.left / o.target });
    } else if (seat.zen) {
      items.push({ label: 'ZEN LEVEL', value: String(seat.zen.level), progress: seat.zen.progress });
    } else if (z) {
      const span = z.next_floor === null ? null : z.next_floor - z.floor_start;
      items.push(
        { label: 'ALTITUDE', value: metres(z.altitude), progress: span && (z.altitude - z.floor_start) / span },
        { label: 'FLOOR', value: String(z.floor), sub: floorName(z.floor) },
        { label: 'CLIMB SPEED', value: String(z.rank), progress: z.progress },
      );
    } else if (rules.levels) {
      const l = seat.level;
      items.push({ label: 'LEVEL', value: String(l.level), progress: l.needed ? l.lines / l.needed : null });
    }
    const key = items.map((i) => `${i.label}|${i.value}|${i.progress == null ? '' : i.progress.toFixed(3)}`).join('/');
    if (key === this.objKey) return;
    this.objKey = key;
    this.objective.replaceChildren();
    for (const { label, value, sub, progress } of items) {
      const v = el('div', `v${value.length > 6 ? ' compact' : ''}`, value);
      v.dataset.objective = label.toLowerCase().replace(/ /g, '-');
      this.objective.append(el('div', 'k', label), v);
      if (sub) this.objective.append(el('div', 'sub', sub));
      if (progress != null) {
        const bar = el('div', 'progress');
        const fill = el('i');
        fill.style.width = `${Math.max(0, Math.min(1, progress)) * 100}%`;
        bar.append(fill);
        this.objective.append(bar);
      }
    }
  }

  /** The seat's own result overlay (finish banner, KO / rank, winner), or null while it plays. */
  #seatOverlay(seat, snap, rules) {
    const solo = snap.seats.length === 1;
    const score = seat.stats.score.toLocaleString('en-US');
    const frames = this.end ?? snap.frame;
    const o = seat.objective;
    if (!solo && snap.finished && snap.winner === this.index) {
      const v = seat.zenith
        ? metres(seat.zenith.altitude)
        : o?.kind === 'timed'
          ? score
          : seat.outcome === 'cleared'
            ? formatTime(frames)
            : '#1';
      return { cls: 'win', t: 'WINNER', v };
    }
    if (seat.outcome === 'cleared') {
      if (o && o.kind === 'timed') return { cls: 'done', t: "TIME'S UP", v: score, s: 'score' };
      if (o && o.kind === 'lines') return { cls: 'done', t: 'CLEAR!', v: formatTime(frames), s: `${o.target} lines` };
      return { cls: 'done', t: 'FINISHED', v: formatTime(frames) };
    }
    if (!seat.alive || seat.outcome === 'topped_out') {
      if (solo && seat.zenith) return { cls: 'ko', t: 'TOPPED OUT', v: metres(seat.zenith.altitude), s: floorName(seat.zenith.floor) };
      if (solo || rules.mode === 'solo') {
        const v = o && o.kind === 'timed' ? score : formatTime(frames);
        return { cls: 'ko', t: 'TOPPED OUT', v, s: o && o.kind === 'timed' ? 'score' : `${seat.stats.lines} lines` };
      }
      const by = seat.ko_by === null ? '' : `by ${snap.seats[seat.ko_by].name ?? `Seat ${seat.ko_by + 1}`}`;
      const rank = seat.rank ? `#${seat.rank}` : '';
      // Quick Play is ranked by height, once nobody can climb past the others any more
      if (seat.zenith) {
        return { cls: 'ko', t: 'KO', v: metres(seat.zenith.altitude), s: [rank, by].filter(Boolean).join(' ') };
      }
      return { cls: 'ko', t: 'KO', v: rank, s: by };
    }
    if (!solo && snap.finished) {
      return { cls: 'ko', t: `#${seat.rank}`, s: o?.kind === 'lines' ? `${o.left} lines left` : '' };
    }
    if (seat.paused) return { cls: 'ko', t: 'LIFE LOST', s: `${seat.stock} left` };
    return null;
  }

  #overlay(o) {
    const key = o ? `${o.cls}|${o.t}|${o.v ?? ''}|${o.s ?? ''}` : '';
    if (key === this.ovKey) return;
    this.ovKey = key;
    this.ov.className = o ? `ov dim ${o.cls ?? ''}` : 'ov';
    this.ov.replaceChildren();
    if (!o) return;
    this.ov.append(el('div', 't', o.t));
    if (o.v) this.ov.append(el('div', 'v', o.v));
    if (o.s) this.ov.append(el('div', 's', o.s));
  }
}

export class Renderer {
  #stage;
  #focus;
  #others;
  #views = [];
  #rules = null;
  #snap = null;
  #overlay = null;
  #raf = 0;
  #focusSeat = 0;
  #pieces;
  #shapes = {};
  #pickable = false;
  /** Show notes of what the bots let go on purpose (small boards). */
  notes = false;
  /** Called with a seat index when its board is clicked while boards are pickable (manual targeting). */
  onPick = null;

  /** `pieces`: `info.pieces` (every piece's spawn cells per kickset and its colour). */
  constructor(stage, focus, others, pieces) {
    this.#pieces = pieces;
    this.#stage = stage;
    this.#focus = focus;
    this.#others = others;
    new ResizeObserver(() => this.layout()).observe(stage);
    // devicePixelRatio changes (zoom, moving the window to another screen) need new backing stores.
    const watchDpr = () => {
      matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener(
        'change',
        () => {
          this.layout();
          watchDpr();
        },
        { once: true },
      );
    };
    watchDpr();
  }

  /** A new match: one view per seat (`focus` large, the rest small). */
  setup(snapshot, rules, focus = 0) {
    this.#rules = rules;
    this.#shapes = previewShapes(this.#pieces, rules.kickset);
    if (this.#views.length !== snapshot.seats.length || this.#focusSeat !== focus) {
      this.#views = snapshot.seats.map((_, i) => new View(i, i === focus));
      for (const v of this.#views) v.el.addEventListener('click', () => this.#pickable && this.onPick?.(v.index));
      this.#focus.replaceChildren(this.#views[focus].el);
      this.#others.replaceChildren(...this.#views.filter((v) => !v.big).map((v) => v.el));
      this.setPickable(this.#pickable);
    }
    this.#focusSeat = focus;
    for (const v of this.#views) v.reset();
    this.#snap = snapshot;
    this.layout();
  }

  /** Boards other than the focused one can be clicked (`onPick`). */
  setPickable(on) {
    this.#pickable = on;
    for (const v of this.#views) v.el.classList.toggle('pickable', on && !v.big);
  }

  /** The game-state overlay of the focused board (countdown, pause, …) or null. */
  setOverlay(o) {
    this.#overlay = o;
    this.draw();
  }

  update(snapshot) {
    this.#snap = snapshot;
    this.draw();
  }

  draw() {
    const snap = this.#snap;
    if (!snap || snap.seats.length !== this.#views.length) return; // a new match before setup()
    const now = performance.now();
    let animating = false;
    // outline the focused seat's targets (with one opponent there is nobody else to tell apart)
    const targets = snap.seats.length > 2 ? (snap.seats[this.#focusSeat]?.targets ?? []) : [];
    for (const v of this.#views) {
      const stage = v.big ? this.#overlay : null;
      const targeted = targets.includes(v.index);
      if (v.draw(snap.seats[v.index], snap, this.#rules, stage, now, targeted, this.notes)) animating = true;
    }
    // Finish short animations (lock flash) even when no new frame comes.
    if (animating && !this.#raf) {
      this.#raf = requestAnimationFrame(() => {
        this.#raf = 0;
        this.draw();
      });
    }
  }

  /** Fits the large board and the grid of small ones into the stage. */
  layout() {
    const snap = this.#snap;
    if (!snap || snap.seats.length !== this.#views.length) return;
    const rules = this.#rules;
    const dpr = window.devicePixelRatio || 1;
    const stage = this.#stage;
    const W = stage.clientWidth - 32;
    const H = stage.clientHeight - 24;
    const w = rules.board_width;
    const h = rules.board_height;
    const n = this.#views.length - 1;
    const slot = slotCells(this.#shapes);
    const bigWidth = (cs) => 2 * Math.max(124, Math.ceil(slot * 0.72 * cs) + 4) + 20 + cs * (w + 0.8) + 4;
    const bigCs = (share) => {
      let cs = Math.max(8, Math.min(34, Math.floor((H - 30) / (h + BUFFER_ROWS))));
      while (cs > 8 && bigWidth(cs) > W * share) cs--;
      return cs;
    };
    // Small board size for cell size cs: padding + meter + board (+ hold and queue columns).
    const smallW = (cs, sides) => 12 + cs * (w + 0.8) + (sides ? 2 * (slot * 0.62 * cs + 10) : 0);
    // Head and foot: one line each, two when the card is narrow; no foot below FOOT_MIN_CS.
    const smallH = (cs) => {
      const lines = (cs < 12 ? 2 : 1) + (cs < FOOT_MIN_CS ? 0 : cs < 12 ? 2 : 1);
      return 10 + lines * 1.45 * smallFont(cs) + cs * (h + SMALL_BUFFER_ROWS);
    };
    const fit = (aw, ah, max) => {
      let best = { cs: 0, cols: 1, sides: false };
      for (let cols = 1; cols <= n; cols++) {
        const rows = Math.ceil(n / cols);
        const cw = (aw - (cols - 1) * GAP) / cols;
        const ch = (ah - (rows - 1) * GAP) / rows;
        for (const sides of [true, false]) {
          let cs = max;
          while (cs > 1 && (smallW(cs, sides) > cw || smallH(cs) > ch)) cs--;
          if (sides && cs < 14) continue;
          if (cs > best.cs || (cs === best.cs && sides && !best.sides)) best = { cs, cols, sides };
        }
      }
      return best;
    };
    // The large board gives up width (down to 40 %) before the small ones go below it.
    let cs = bigCs(1);
    let small = null;
    for (const share of n ? [0.62, 0.5, 0.4] : []) {
      cs = bigCs(share);
      small = fit(W - bigWidth(cs) - 16, H, cs);
      if (small.cs >= MIN_SMALL_CS) break;
    }
    const stack = () => {
      cs = bigCs(1);
      const sc = Math.min(12, cs);
      const cols = Math.max(1, Math.min(n, Math.floor((W + GAP) / (smallW(sc, false) + GAP))));
      small = { cs: sc, cols, sides: false };
      stage.classList.add('stacked');
      this.#apply(cs, small, dpr);
    };
    stage.classList.remove('stacked');
    if (small !== null && small.cs < MIN_SMALL_CS) {
      stack();
    } else {
      this.#apply(cs, small, dpr);
      // The estimates above are close but not exact: shrink the small boards until nothing overflows, and stack
      // them below the large one if they would become unreadable.
      if (small) {
        for (let i = 0; i < 8 && small.cs > MIN_SMALL_CS && this.#overflows(); i++) {
          small = { ...small, cs: small.cs - 1 };
          this.#apply(cs, small, dpr);
        }
        if (this.#overflows()) stack();
      }
    }
    this.draw();
  }

  #apply(cs, small, dpr) {
    for (const v of this.#views) {
      if (v.big) v.layout(cs, dpr, this.#rules, true, this.#shapes, this.#stage.clientHeight - 24);
      else v.layout(small.cs, dpr, this.#rules, small.sides, this.#shapes);
    }
    if (small) this.#others.style.gridTemplateColumns = `repeat(${small.cols}, auto)`;
  }

  /** The small boards do not fit: they reach past the stage's side or below its bottom (or wrapped below the large
   *  board). The large board's side column may itself be longer than a low stage; moving them would not shorten it. */
  #overflows() {
    const s = this.#stage;
    const bottom = this.#others.getBoundingClientRect().bottom - s.getBoundingClientRect().top + s.scrollTop;
    return s.scrollWidth > s.clientWidth + 1 || bottom > s.clientHeight - 12 + 1;
  }
}
