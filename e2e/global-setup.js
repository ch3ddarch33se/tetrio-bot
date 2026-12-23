// Asks the live server's tb.wasm (through the page's own loader, arena/js/wasm.js, under node) for the preset list,
// the reversed Quick Play mods and the default controls; the specs read them from the environment, so nothing is
// typed twice.
//
// The loader runs in a plain node child process: arena/ has no package.json, and Playwright's module hooks would
// load arena/js/wasm.js as CommonJS.

import { execFileSync } from 'node:child_process';

export default async function globalSetup(config) {
  const loader = new URL('../arena/js/wasm.js', import.meta.url).href;
  const wasm = new URL('tb.wasm', config.webServer.url).href;
  const script = `
    import { load } from ${JSON.stringify(loader)};
    const engine = await load(${JSON.stringify(wasm)});
    const info = engine.call({ op: 'info' });
    const controls = engine.call({ op: 'default_controls' }).controls;
    process.stdout.write(JSON.stringify({ info, controls }));`;
  const { info, controls } = JSON.parse(
    execFileSync(process.execPath, ['--input-type=module', '-e', script], { encoding: 'utf8' }),
  );
  if (!info.ok || !info.presets.length) throw new Error(`info: ${JSON.stringify(info)}`);
  process.env.ARENA_PRESETS = JSON.stringify(info.presets);
  process.env.ARENA_REVERSED_MODS = JSON.stringify(info.enums.reversed_mods);
  process.env.ARENA_DEFAULT_CONTROLS = JSON.stringify(controls);
}
