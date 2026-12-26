// controls.json (NOTES.md §5): loaded from the server, validated by the engine (validate_controls), the defaults
// on any error (shown verbatim by the caller); and the Controls panel: binds (rebinding by key press) and handling,
// live validation, load from a file, export (download). In the Firefox extension (extension/) nobody can replace that
// file, so the extension's own storage keeps what the panel applies.

/** `browser.storage.local`; undefined everywhere but in the extension. */
const store = globalThis.browser?.storage?.local;
const KEPT = 'kept by the extension';

/** `{controls, errors, source}`: the controls to play with, the messages to show and where they came from. */
export async function loadControls(engine, report) {
  const defaults = engine.call({ op: 'default_controls' }).controls;
  try {
    const kept = (await store?.get('controls'))?.controls;
    if (kept) {
      const { errors, controls } = engine.call({ op: 'validate_controls', controls: kept });
      if (errors.length) throw new Error(errors.join('; ')); // by a later version, which no longer accepts them
      return { controls, errors, source: KEPT };
    }
  } catch (e) {
    // the packed controls.json goes on
    report(`cannot use the controls kept by the extension (Apply under Controls replaces them): ${e.message}`);
  }
  const fail = (msg) => ({ controls: defaults, errors: [`controls.json: ${msg}`], source: 'defaults (controls.json is invalid)' });
  let res;
  try {
    res = await fetch('controls.json', { cache: 'no-store' });
  } catch (e) {
    return fail(String(e.message ?? e));
  }
  if (res.status === 404) return { controls: defaults, errors: [], source: 'defaults (no controls.json)' };
  if (!res.ok) return fail(`HTTP ${res.status}`);
  let data;
  try {
    data = JSON.parse(await res.text());
  } catch (e) {
    return fail(`invalid JSON: ${e.message}`);
  }
  // `controls`: what the engine reads (missing fields take the defaults)
  const { errors, controls } = engine.call({ op: 'validate_controls', controls: data });
  if (errors.length) return { ...fail(''), errors: errors.map((e) => `controls.json: ${e}`) };
  return { controls, errors: [], source: 'controls.json' };
}

/** Keeps the controls for the next visit where the page can; returns their source, for the panel. */
export async function keepControls(controls, report) {
  try {
    await store?.set({ controls });
    if (store) return KEPT;
  } catch (e) {
    report(`the extension cannot keep these controls for the next time: ${e.message}`); // a full disk, for one
  }
  return 'edited in this panel';
}

export function download(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

const ACRONYMS = new Set(['b2b', 'szo', 'are', '20g', 'pc', 'cw', 'ccw']);

/** "moveLeft" → "Move left", "rotateCW" → "Rotate CW", "rotate180" → "Rotate 180", "b2b_chaining" → "B2B chaining". */
export function words(name) {
  const parts = name.includes('_') ? name.split('_') : name.split(/(?<=[a-z])(?=[A-Z0-9])/);
  return parts
    .map((w, i) => {
      if (ACRONYMS.has(w.toLowerCase())) return w.toUpperCase();
      if (/^[A-Z0-9]+$/.test(w)) return w;
      return i === 0 ? w[0].toUpperCase() + w.slice(1) : w.toLowerCase();
    })
    .join(' ');
}

const HANDLING = {
  das: ['DAS', 'Delayed auto shift (frames)'],
  arr: ['ARR', 'Auto repeat rate (frames)'],
  sdf: ['SDF', 'Soft drop factor (41 = instant)'],
  dcd: ['DCD', 'DAS cut delay (frames)'],
  safelock: ['Safe lock', 'Ignore hard drop right after a lock-delay lock'],
  cancel: ['DAS cancel', 'Releasing one direction restarts the other'],
  may20g: ['Soft drop 20G', 'Soft drop may reach 20G'],
  irs: ['IRS', 'Initial rotation'],
  ihs: ['IHS', 'Initial hold'],
};

export class ControlsPanel {
  #dialog;
  #engine;
  #info;
  #onApply;
  #defaults;
  #edit = null;
  #capture = null; // {key, button}
  #fileErrors = [];

  constructor(dialog, engine, info, onApply) {
    this.#dialog = dialog;
    this.#engine = engine;
    this.#info = info;
    this.#onApply = onApply;
    this.#defaults = engine.call({ op: 'default_controls' }).controls;
    const $ = (id) => dialog.querySelector(`#${id}`);
    for (const b of dialog.querySelectorAll('[data-close]')) b.addEventListener('click', () => dialog.close());
    $('controls-apply').addEventListener('click', () => {
      this.#onApply(structuredClone(this.#edit));
      dialog.close();
    });
    $('controls-export').addEventListener('click', () => download('controls.json', `${JSON.stringify(this.#edit, null, 2)}\n`));
    $('controls-defaults').addEventListener('click', () => this.#load(structuredClone(this.#defaults)));
    $('controls-file').addEventListener('change', async (e) => {
      const file = e.target.files[0];
      e.target.value = '';
      if (file) this.#loadText(file.name, await file.text());
    });
    // Rebinding: the next key press goes to the waiting action (Escape cancels and keeps the dialog open).
    dialog.addEventListener('keydown', (e) => {
      if (!this.#capture) return;
      e.preventDefault();
      e.stopPropagation();
      const { key } = this.#capture;
      this.#capture = null;
      if (e.code && e.code !== 'Escape' && !this.#edit.keys[key].includes(e.code)) this.#edit.keys[key].push(e.code);
      this.#render();
    });
    dialog.addEventListener('cancel', (e) => {
      if (this.#capture) e.preventDefault();
    });
    dialog.addEventListener('close', () => {
      this.#capture = null;
    });
  }

  /** Opens the panel on a copy of the active controls. */
  open(active, source) {
    this.#dialog.querySelector('#controls-source').textContent = `active: ${source}`;
    this.#load(structuredClone(active));
    this.#dialog.showModal();
  }

  #loadText(name, text) {
    let data;
    try {
      data = JSON.parse(text);
    } catch (e) {
      this.#fileErrors = [`${name}: invalid JSON: ${e.message}`];
      this.#validate();
      return;
    }
    const { errors, controls } = this.#engine.call({ op: 'validate_controls', controls: data });
    if (errors.length) {
      this.#fileErrors = errors.map((e) => `${name}: ${e}`);
      this.#validate();
      return;
    }
    this.#load(controls);
  }

  #load(controls) {
    this.#edit = controls;
    this.#fileErrors = [];
    this.#capture = null;
    this.#render();
  }

  /** Draws the panel for the controls being edited (a loaded file's errors no longer apply once they change). */
  #render() {
    this.#fileErrors = [];
    const keysTable = this.#dialog.querySelector('#controls-keys');
    keysTable.replaceChildren();
    for (const key of this.#info.enums.keys) {
      const codes = (this.#edit.keys[key] ??= []);
      const tr = document.createElement('tr');
      const name = document.createElement('td');
      name.textContent = words(key);
      const cell = document.createElement('td');
      cell.dataset.path = `keys.${key}`;
      for (const code of codes) {
        const chip = document.createElement('span');
        chip.className = 'chip';
        chip.textContent = code;
        const x = document.createElement('button');
        x.type = 'button';
        x.textContent = '×';
        x.title = `Unbind ${code}`;
        x.addEventListener('click', () => {
          codes.splice(codes.indexOf(code), 1);
          this.#render();
        });
        chip.append(x);
        cell.append(chip);
      }
      const add = document.createElement('button');
      add.type = 'button';
      add.className = 'add';
      add.dataset.bind = key;
      const capturing = this.#capture?.key === key;
      add.classList.toggle('capturing', capturing);
      add.textContent = capturing ? 'press a key… (Esc cancels)' : '+ bind';
      add.addEventListener('click', () => {
        this.#capture = this.#capture?.key === key ? null : { key };
        this.#render();
        this.#dialog.querySelector(`button[data-bind="${key}"]`).focus();
      });
      cell.append(add, Object.assign(document.createElement('div'), { className: 'err' }));
      tr.append(name, cell);
      keysTable.append(tr);
    }

    const handling = this.#dialog.querySelector('#controls-handling');
    handling.replaceChildren();
    for (const [field, value] of Object.entries(this.#edit.handling)) {
      const [label, title] = HANDLING[field] ?? [field, ''];
      const row = document.createElement('label');
      row.className = 'f';
      row.title = title;
      const span = document.createElement('span');
      span.textContent = label;
      let input;
      if (typeof value === 'boolean') {
        input = Object.assign(document.createElement('input'), { type: 'checkbox', checked: value });
        input.addEventListener('change', () => this.#set(field, input.checked));
      } else if (typeof value === 'number') {
        input = Object.assign(document.createElement('input'), { type: 'number', step: 'any', value: String(value) });
        input.addEventListener('input', () => {
          const n = Number(input.value);
          this.#set(field, input.value.trim() !== '' && Number.isFinite(n) ? n : input.value);
        });
      } else {
        input = document.createElement('select');
        for (const v of this.#info.enums.initial_modes) input.append(new Option(v, v, false, v === value));
        input.addEventListener('change', () => this.#set(field, input.value));
      }
      input.name = `handling.${field}`;
      row.dataset.path = `handling.${field}`;
      row.append(span, input, Object.assign(document.createElement('div'), { className: 'err' }));
      handling.append(row);
    }
    this.#validate();
  }

  #set(field, value) {
    this.#fileErrors = [];
    this.#edit.handling[field] = value;
    this.#validate();
  }

  #validate() {
    const { errors } = this.#engine.call({ op: 'validate_controls', controls: this.#edit });
    for (const e of this.#dialog.querySelectorAll('.controls-body .err')) e.textContent = '';
    for (const i of this.#dialog.querySelectorAll('.controls-body .invalid')) i.classList.remove('invalid');
    for (const msg of errors) {
      const at = msg.indexOf(': ');
      const target = this.#dialog.querySelector(`[data-path="${CSS.escape(msg.slice(0, at))}"]`);
      if (!target) continue;
      target.querySelector('.err').textContent = msg.slice(at + 2);
      target.querySelector('input, select')?.classList.add('invalid');
    }
    const list = this.#dialog.querySelector('#controls-errors');
    list.replaceChildren(
      ...[...this.#fileErrors, ...errors].map((m) => Object.assign(document.createElement('li'), { textContent: m })),
    );
    this.#dialog.querySelector('#controls-apply').disabled = errors.length > 0;
  }
}
