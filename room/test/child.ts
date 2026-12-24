// Preload for running src/main.ts as a child process against the stand-in (test/cli.test.ts): it installs the
// stand-in with a bot account named by STANDIN_ROLE (default "bot") and a custom room ABCD, and at exit writes
// what the connector sent to the file STANDIN_LOG. The command STANDIN_SILENT gets no answer; a line says that it came.
import { writeFileSync } from "node:fs";
import { StandIn } from "./server";

const server = new StandIn();
server.addAccount("standin-bot", process.env.STANDIN_ROLE ?? "bot");
server.accounts.push(server.friend);
server.addRoom("ABCD", { preset: "tetra league" });
const silent = process.env.STANDIN_SILENT;
if (silent) {
  server.refuse[silent] = null;
  server.handle = (c, msg) => {
    StandIn.prototype.handle.call(server, c, msg);
    if (msg.command === silent) console.log(`Not answered: ${silent}`);
  };
}
server.install();
const log = process.env.STANDIN_LOG;
process.on("exit", () => {
  if (!log) return;
  writeFileSync(
    log,
    JSON.stringify({
      commands: server.fromClient.map((m) => m.command),
      http: server.http,
      violations: server.violations,
      open: server.conns.size,
      chats: server.chats
    })
  );
});
(globalThis as any).standIn = server;
