// Rule editor (NOTES.md §5): a form generated from the RuleConfig JSON (bool → checkbox, number → number input,
// enum → select from `info`, nested objects → fieldsets, optional values → enable checkbox, Quick Play mods → a
// checkbox per mod in `info.enums.zenith_mods`, the reversed ones (`info.enums.reversed_mods`) marked; turning one on
// applies the engine's `with_mods`; the starting map → a text area), a raw JSON textarea kept in sync both ways, live
// validation through the engine (errors next to their field; the editor itself refuses nothing), import / export of
// RuleConfig JSON and "Import TETR.IO room config" (import_tetrio). The editor works on a copy; Apply hands it over.

import { download, words } from './controls.js';

// Which `info.enums` list each enum-valued rule uses (the values themselves come from the engine).
const ENUM_FIELDS = {
  mode: 'modes',
  bag: 'bag_types',
  kickset: 'kicksets',
  spins: 'spin_rules',
  combo_table: 'combo_tables',
  objective: 'objective_kinds',
  'zen.gravity': 'zen_gravity_modes',
  'garbage.entry': 'entry_modes',
  'garbage.blocking': 'blocking_modes',
  'garbage.target_bonus': 'target_bonus_modes',
  'garbage.rounding': 'rounding_modes',
  'garbage.passthrough': 'passthrough_modes',
};

// Display names of the Quick Play mods (the values are the engine's; a reversed mod is `<mod>_reversed`).
const MOD_NAMES = {
  expert: 'Expert', nohold: 'No Hold', messy: 'Messy', gravity: 'Gravity', volatile: 'Volatile',
  doublehole: 'Double Hole', invisible: 'Invisible', allspin: 'All-Spin',
};
const modName = (m) => MOD_NAMES[String(m).replace(/_reversed$/, '')] ?? String(m);

const isObject = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
const join = (path, key) => (path ? `${path}.${key}` : key);

function setPath(obj, path, value) {
  const keys = path.split('.');
  const last = keys.pop();
  keys.reduce((o, k) => o[k], obj)[last] = value;
}

/** The value of an enum field: "name" or {name: data}. */
function variantOf(v) {
  return isObject(v) ? Object.keys(v)[0] : v;
}

function el(tag, props = {}, ...children) {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
}

export class RuleEditor {
  #dialog;
  #engine;
  #info;
  #presets;
  #onApply;
  #rules = null;
  #templates = new Map(); // path → first non-null value in the presets
  #nullable = new Set(); // paths that are null in some preset
  #variants = new Map(); // `${path}:${variant}` → a preset's value of that data-carrying variant
  #jsonError = null;
  #errors = [];
  /** `validate_rules`' reading of the rules being edited (null when their shape is wrong). */
  #read = null;
  $;

  /** `presets`: name → RuleConfig (every preset from info). */
  constructor(dialog, engine, info, presets, onApply) {
    this.#dialog = dialog;
    this.#engine = engine;
    this.#info = info;
    this.#presets = presets;
    this.#onApply = onApply;
    this.$ = (id) => dialog.querySelector(`#${id}`);
    for (const rules of Object.values(presets)) this.#collect(rules, '');

    const presetSelect = this.$('editor-preset');
    presetSelect.append(new Option('—', ''), ...Object.keys(presets).map((n) => new Option(n, n)));
    presetSelect.addEventListener('change', () => {
      if (presetSelect.value) this.#load(structuredClone(presets[presetSelect.value]));
      presetSelect.value = '';
    });
    for (const b of dialog.querySelectorAll('[data-close]')) b.addEventListener('click', () => dialog.close());
    // Apply hands over the rules as the engine reads them (every field: the JSON may leave some out)
    this.$('editor-apply').addEventListener('click', () => {
      this.#onApply(structuredClone(this.#read));
      dialog.close();
    });
    this.$('editor-export').addEventListener('click', () => {
      const name = String(this.#rules?.name || 'rules').replace(/[^\w.+-]+/g, '_');
      download(`${name}.json`, this.$('editor-json').value);
    });
    this.$('editor-file').addEventListener('change', async (e) => {
      const file = e.target.files[0];
      e.target.value = '';
      if (file) this.#fromText(await file.text());
    });
    this.$('editor-json').addEventListener('input', (e) => this.#fromText(e.target.value, false));
    this.$('tetrio-file').addEventListener('change', async (e) => {
      const file = e.target.files[0];
      e.target.value = '';
      if (!file) return;
      this.$('tetrio-json').value = await file.text();
      this.#importTetrio();
    });
    this.$('tetrio-convert').addEventListener('click', () => this.#importTetrio());
    if (!info.features.includes('import_tetrio')) this.$('tetrio').hidden = true;
  }

  open(rules) {
    this.$('tetrio-messages').replaceChildren();
    this.#load(structuredClone(rules));
    this.#dialog.showModal();
  }

  #collect(v, path) {
    if (v === null) {
      this.#nullable.add(path);
      return;
    }
    if (!this.#templates.has(path)) this.#templates.set(path, structuredClone(v));
    if (!isObject(v)) return;
    if (ENUM_FIELDS[path]) {
      const key = `${path}:${variantOf(v)}`;
      if (!this.#variants.has(key)) this.#variants.set(key, structuredClone(v));
      return;
    }
    for (const [k, x] of Object.entries(v)) this.#collect(x, join(path, k));
  }

  #load(rules) {
    this.#rules = rules;
    this.#jsonError = null;
    this.$('editor-json').value = JSON.stringify(rules, null, 2);
    this.#build();
    this.#validate();
  }

  /** JSON typed, pasted or imported: the form follows when it parses to an object. */
  #fromText(text, rewrite = true) {
    let v;
    try {
      v = JSON.parse(text);
      if (!isObject(v)) throw new Error('the rules must be a JSON object');
    } catch (e) {
      this.#jsonError = `JSON: ${e.message}`;
      if (rewrite) this.$('editor-json').value = text;
      this.#showErrors();
      return;
    }
    this.#rules = v;
    this.#jsonError = null;
    if (rewrite) this.$('editor-json').value = JSON.stringify(v, null, 2);
    this.#build();
    this.#validate();
  }

  #importTetrio() {
    const out = this.$('tetrio-messages');
    let options;
    try {
      options = JSON.parse(this.$('tetrio-json').value);
    } catch (e) {
      out.replaceChildren(el('li', { className: 'bad', textContent: `JSON: ${e.message}` }));
      return;
    }
    const res = this.#engine.call({ op: 'import_tetrio', options });
    if (!res.ok) {
      out.replaceChildren(el('li', { className: 'bad', textContent: res.error }));
      return;
    }
    const lines = res.errors.map((m) => el('li', { className: 'bad', textContent: m }));
    if (res.rules) {
      lines.unshift(el('li', { className: 'ok', textContent: 'Imported: the rules below come from the room config.' }));
      this.#load(res.rules);
    }
    out.replaceChildren(...lines);
  }

  /** Form → JSON (value change). `rebuild` when the form's structure changes. */
  #set(path, value, rebuild = false) {
    setPath(this.#rules, path, value);
    this.$('editor-json').value = JSON.stringify(this.#rules, null, 2);
    this.#jsonError = null;
    if (rebuild) {
      this.#build();
      this.#dialog.querySelector(`[data-path="${CSS.escape(path)}"] :is(input, select)`)?.focus();
    }
    this.#validate();
  }

  #build() {
    const form = this.$('editor-form');
    const scroll = form.scrollTop;
    form.replaceChildren(this.#group(this.#rules, ''));
    form.scrollTop = scroll;
  }

  /** The fields of an object: scalars in a grid, then nested objects as fieldsets. */
  #group(obj, path) {
    const frag = document.createDocumentFragment();
    const grid = el('div', { className: 'fields' });
    const sets = [];
    for (const [key, v] of Object.entries(obj)) {
      const p = join(path, key);
      const template = this.#templates.get(p);
      if (ENUM_FIELDS[p]) grid.append(this.#enumField(p, key, v));
      else if (p === 'mods' && Array.isArray(v)) sets.push(this.#mods(p, v));
      else if (p === 'map' && typeof v === 'string') sets.push(this.#map(p, v));
      else if (isObject(v) || (v === null && isObject(template))) sets.push(this.#fieldset(p, key, v));
      else grid.append(this.#scalar(p, key, v));
    }
    frag.append(grid, ...sets);
    return frag;
  }

  #fieldset(path, key, v) {
    const optional = this.#nullable.has(path) || v === null;
    const fs = el('fieldset');
    fs.dataset.path = path;
    const legend = el('legend');
    if (optional) {
      const box = el('input', { type: 'checkbox', checked: v !== null, title: 'enabled' });
      box.addEventListener('change', () =>
        this.#set(path, box.checked ? structuredClone(this.#templates.get(path) ?? {}) : null, true),
      );
      legend.append(el('label', {}, box, words(key)));
    } else {
      legend.textContent = words(key);
    }
    fs.append(legend, el('div', { className: 'err' }));
    if (v !== null) fs.append(this.#group(v, path));
    return fs;
  }

  #row(path, key, ...controls) {
    const row = el('label', { className: 'f' }, el('span', { textContent: words(key), title: path }), ...controls);
    row.dataset.path = path;
    row.append(el('div', { className: 'err' }));
    return row;
  }

  #scalar(path, key, v) {
    const optional = this.#nullable.has(path) || v === null;
    const input = this.#input(path, v === null ? (this.#templates.get(path) ?? 0) : v);
    if (!optional) return this.#row(path, key, input);
    input.disabled = v === null;
    const box = el('input', { type: 'checkbox', checked: v !== null, title: 'enabled' });
    box.addEventListener('change', () => this.#set(path, box.checked ? (this.#templates.get(path) ?? 0) : null, true));
    return this.#row(path, key, el('span', { className: 'opt' }, box, input));
  }

  /** An input for a scalar value; a number field keeps text that is not a number so the engine reports it. */
  #input(path, v) {
    const input = this.#control(path, v);
    input.dataset.input = path;
    return input;
  }

  #control(path, v) {
    if (typeof v === 'boolean') {
      const input = el('input', { type: 'checkbox', checked: v });
      input.addEventListener('change', () => this.#set(path, input.checked));
      return input;
    }
    if (typeof v === 'number') {
      const input = el('input', { type: 'number', step: 'any', value: String(v) });
      input.addEventListener('input', () => {
        const n = Number(input.value);
        this.#set(path, input.value.trim() !== '' && Number.isFinite(n) ? n : input.value);
      });
      return input;
    }
    const input = el('input', { type: 'text', value: typeof v === 'string' ? v : JSON.stringify(v) });
    input.spellcheck = false;
    input.addEventListener('input', () => this.#set(path, input.value));
    return input;
  }

  /** Quick Play mods: one checkbox per implemented mod, the reversed ones in their own row (plus any other name the
   *  rules list, so it can be removed). */
  #mods(path, list) {
    const known = this.#info.enums.zenith_mods ?? [];
    const reversed = new Set(this.#info.enums.reversed_mods ?? []);
    const fs = el('fieldset', { className: 'mods' });
    fs.dataset.path = path;
    fs.append(el('legend', { textContent: 'Quick Play mods' }), el('div', { className: 'err' }));
    const rows = [el('div', { className: 'mod-list' }), el('div', { className: 'mod-list reversed' })];
    rows[1].append(el('span', { className: 'mod-tag', textContent: 'REVERSED' }));
    for (const name of [...known, ...new Set(list.filter((m) => !known.includes(m)))]) {
      const input = el('input', { type: 'checkbox', checked: list.includes(name) });
      input.dataset.mod = name;
      input.addEventListener('change', () => this.#setMod(name, input.checked));
      const label = el('label', { className: 'mod', title: name }, input, modName(name));
      label.dataset.mod = name;
      if (reversed.has(name)) label.dataset.reversed = '';
      rows[reversed.has(name) ? 1 : 0].append(label);
    }
    const hint = 'Turning a mod on also sets the options the game changes for it (for example No Hold: hold off, '
      + 'Expert: instant garbage entry, Volatile reversed: a 14-row board); turning it off leaves them.';
    fs.append(...rows, el('p', { className: 'hint', textContent: hint }));
    return fs;
  }

  /** The starting map as TETR.IO writes it, one text area (wrapped at the board width); the engine checks it. */
  #map(path, v) {
    const fs = el('fieldset', { className: 'map' });
    fs.dataset.path = path;
    fs.append(el('legend', { textContent: 'Starting map' }), el('div', { className: 'err' }));
    const area = el('textarea', { value: v, spellcheck: false, rows: 4 });
    area.dataset.input = path;
    area.addEventListener('input', () => this.#set(path, area.value));
    const hint = 'Rows from the top, filling the bottom of the board: _ empty, # garbage, a piece letter (ZLOSIJT) a '
      + 'cell of that colour; whitespace is ignored. Empty = no map.';
    fs.append(area, el('p', { className: 'hint', textContent: hint }));
    this.#mapWidth(area);
    return fs;
  }

  /** The map text area shows one board row per line (when its text has no line breaks of its own). */
  #mapWidth(area = this.$('editor-form').querySelector('fieldset.map textarea')) {
    const w = Number(this.#rules?.board_width);
    if (area) area.style.setProperty('--cols', String(Number.isInteger(w) && w > 0 ? w : 10));
  }

  #setMod(name, on) {
    const mods = this.#rules.mods.filter((m) => m !== name);
    if (on) {
      mods.push(name);
      const res = this.#engine.call({ op: 'with_mods', rules: this.#rules, mods });
      // with_mods needs well-formed rules; otherwise only the list changes and the engine reports the rest
      if (res.ok) {
        this.#rules = res.rules;
        this.$('editor-json').value = JSON.stringify(this.#rules, null, 2);
        this.#jsonError = null;
        this.#build();
        this.#validate();
      } else {
        this.#set('mods', mods, true);
      }
    } else {
      this.#set('mods', mods, true);
    }
    this.#dialog.querySelector(`input[data-mod="${CSS.escape(name)}"]`)?.focus();
  }

  /** A select of the engine's variant names; a variant with data gets its value next to it. */
  #enumField(path, key, v) {
    const names = this.#info.enums[ENUM_FIELDS[path]] ?? [];
    const current = variantOf(v);
    const select = el('select');
    for (const n of names) select.append(new Option(n, n, false, n === current));
    if (!names.includes(current)) select.append(new Option(String(current), String(current), false, true));
    select.addEventListener('change', () => this.#set(path, this.#variantValue(path, select.value), true));
    const controls = [select];
    if (isObject(v)) {
      const data = v[current];
      if (isObject(data)) {
        for (const [k, x] of Object.entries(data)) {
          const input = this.#input(`${path}.${current}.${k}`, x);
          input.title = k;
          controls.push(input);
        }
      } else {
        controls.push(this.#input(`${path}.${current}`, data));
      }
    }
    return this.#row(path, key, el('span', { className: 'variant' }, ...controls));
  }

  /** The value for a newly chosen variant: a preset's value of it, else the bare name, else {name: 0} when the
   *  engine says the variant needs data. */
  #variantValue(path, name) {
    const known = this.#variants.get(`${path}:${name}`);
    if (known) return structuredClone(known);
    const probe = structuredClone(this.#rules);
    setPath(probe, path, name);
    const { errors } = this.#engine.call({ op: 'validate_rules', rules: probe });
    return errors.some((e) => e.startsWith(`${path}: `) && /variant/.test(e)) ? { [name]: 0 } : name;
  }

  #validate() {
    this.#mapWidth();
    const res = this.#engine.call({ op: 'validate_rules', rules: this.#rules });
    this.#errors = res.ok ? res.errors : [res.error];
    this.#read = res.ok ? res.rules : null;
    this.#showErrors();
  }

  #showErrors() {
    const form = this.$('editor-form');
    for (const e of form.querySelectorAll('.err')) e.textContent = '';
    for (const i of form.querySelectorAll('.invalid')) i.classList.remove('invalid');
    const errors = this.#jsonError ? [this.#jsonError] : this.#errors;
    if (!this.#jsonError) {
      for (const msg of errors) {
        const at = msg.indexOf(': ');
        if (at < 0) continue;
        // The field the path names, or its nearest ancestor that has one.
        let path = msg.slice(0, at);
        let target = null;
        while (path && !(target = form.querySelector(`[data-path="${CSS.escape(path)}"]`))) {
          if (path.endsWith(']')) path = path.slice(0, path.lastIndexOf('['));
          else path = path.includes('.') ? path.slice(0, path.lastIndexOf('.')) : '';
        }
        if (!target) continue;
        const err = target.querySelector(':scope > .err');
        err.textContent = err.textContent ? `${err.textContent}\n${msg.slice(at + 2)}` : msg.slice(at + 2);
        const exact = msg.slice(0, at);
        const mod = /^mods\[(\d+)\]$/.exec(exact);
        const input = mod
          ? target.querySelector(`label[data-mod="${CSS.escape(String(this.#rules.mods[mod[1]]))}"]`)
          : (target.querySelector(`[data-input="${CSS.escape(exact)}"]`)
            ?? target.querySelector(':scope input, :scope select, :scope textarea'));
        input?.classList.add('invalid');
      }
    }
    this.$('editor-json').classList.toggle('invalid', this.#jsonError !== null);
    this.$('editor-errors').replaceChildren(...errors.map((m) => el('li', { textContent: m })));
    this.$('editor-apply').disabled = errors.length > 0;
    this.$('editor-export').disabled = this.#jsonError !== null;
  }
}
