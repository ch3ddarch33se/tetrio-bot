// Every test runs without a network: fetch and WebSocket refuse every host unless a test installs the stand-in
// server (test/server.ts), which answers tetr.io and ch.tetr.io itself and refuses everything else too.
const refuse = (what: string) => {
  throw new Error(`no network in tests: ${what}`);
};
export const offlineFetch = ((input: any) =>
  Promise.reject(new Error(`no network in tests: fetch ${String(input?.url ?? input)}`))) as typeof fetch;
export class OfflineWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  constructor(url: string) {
    refuse(`WebSocket ${url}`);
  }
}
globalThis.fetch = offlineFetch;
(globalThis as any).WebSocket = OfflineWebSocket;
