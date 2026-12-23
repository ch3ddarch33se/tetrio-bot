// A bot worker (NOTES.md §5): its own tb.wasm instance holding one TBP session (tb_bot::tbp) per bot id.
// Messages in: {hello} (replies {up} once tb.wasm is loaded), {id, rules} (the TBP `rules` message the page got from
// `tbp_rules`; replies {id, ready}), {id, seq, start} (TBP `start` from `observe`, then `suggest`; replies {id, seq,
// suggestion}), {id, stop} (ends the session). Any failure replies {id?, seq?, error}.

import { load } from './wasm.js';

const engine = load();
// a failed load is reported by the error reply to the next message, not also as an unhandled rejection
engine.catch(() => {});

/** One TBP message to session `id`: its replies, or throws the session's error. */
function tbp(e, id, msg) {
  const r = e.call({ op: 'tbp', id, msg });
  if (!r.ok) throw new Error(r.error);
  const bad = r.out.find((m) => m.type === 'error');
  if (bad) throw new Error(`${msg.type}: ${bad.reason}: ${bad.detail}`);
  return r.out;
}

onmessage = async ({ data }) => {
  const { id, seq } = data;
  try {
    const e = await engine;
    if (data.hello) {
      postMessage({ up: true });
    } else if (data.rules) {
      tbp(e, id, data.rules);
      postMessage({ id, ready: true });
    } else if (data.start) {
      tbp(e, id, data.start);
      const [suggestion] = tbp(e, id, { type: 'suggest' });
      postMessage({ id, seq, suggestion });
    } else if (data.stop) {
      tbp(e, id, { type: 'quit' });
    }
  } catch (err) {
    postMessage({ id, seq, error: `bot ${id ?? 'worker'}: ${err.message}` });
  }
};
