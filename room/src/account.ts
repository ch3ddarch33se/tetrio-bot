// The token file and the bot-account check. The token is never printed, logged, put into an error message, an
// environment variable or a command line: errors name the file, never its content.
import { realpathSync, statSync, readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join, relative, isAbsolute, resolve } from "node:path";

export const DEFAULT_TOKEN_FILE = join(homedir(), ".config", "tetrio-bot", "token");

export class StopError extends Error {}

const quote = (p: string) => `'${p.replace(/'/g, `'\\''`)}'`;

/** `text` with everything shaped like a token replaced: a JSON header in base64 ("eyJ…") and what follows it, or three
 *  long parts joined by dots. Every line the program prints goes through it (main.ts), and every chat line: a token
 *  pasted in the wrong place is not repeated. */
export const hideTokens = (text: string) =>
  text.replace(/eyJ[\w-]{5,}(\.[\w-]+)*|[\w-]{10,}(\.[\w-]{10,}){2,}/g, "<token>");

/** A text of the server's without control characters: it cannot move the cursor or recolour the terminal. */
export const plain = (text: unknown) =>
  String(text ?? "")
    .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, "")
    .replace(/[\x00-\x09\x0b-\x1f\x7f-\x9f]/g, "")
    .trim();

/** Of 16 characters or more: digits among small letters, or 32 and of mixed letters. No word of a message. */
const secretLike = (s: string) => /[a-z]/.test(s) && (/\d/.test(s) || (s.length >= 32 && /[A-Z]/.test(s)));

/** The cause in an error that the library's connection logs ("Connection error: Error: …"), fit to be shown: its first
 *  line without labels, addresses, query strings and whatever may be a token. Empty when nothing is left. */
export const cause = (text: unknown) => {
  const line = plain(String(text ?? "").split("\n")[0])
    .replace(/^(Connection error:|Connect error:|\[\d+\]|Aggregated Connect Errors:)\s*/, "")
    .replace(/^\w*Error(: |$)/, "") // the name alone is no cause
    // an address with the word before it: "connection to 'wss://…' failed"
    .replace(/(\s+(to|at|from))?\s*['"(<]*(\w[\w+.-]*:\/\/[^\s'"<>)]*|\b\d+(\.\d+){3}(:\d+)?)['">)]*/gi, "")
    .replace(/\?[^\s'"?]*=[^\s'"]*/g, "");
  return hideTokens(line)
    .replace(/<token>/g, "")
    .replace(/[\w+/=~.-]{16,}/g, (word) => (secretLike(word) ? "" : word))
    .replace(/\s+(?=[\s,;:.]|$)/g, "")
    .trim()
    .slice(0, 200);
};

/** Reads the token from `file`. Refused: a missing file, one that others may read (mode not 0600), one inside the
 *  project `root`, one that does not hold a TETR.IO account token. Returns the token and the account id in it. */
export function readToken(file: string, root: string): { token: string; id: string } {
  let real: string;
  try {
    real = realpathSync(resolve(file));
  } catch {
    throw new StopError(
      `No token file at ${file}. Sign in to tetr.io as the bot account in a browser, copy its token into that ` +
        `file and run: chmod 600 ${quote(file)} (room/README.md, "The token").`
    );
  }
  const inside = relative(realpathSync(root), real);
  if (!inside.startsWith("..") && !isAbsolute(inside)) {
    throw new StopError(
      `The token file ${file} is inside the project. Keep it outside, for example in ${DEFAULT_TOKEN_FILE}.`
    );
  }
  const st = statSync(real);
  if (!st.isFile()) throw new StopError(`${file} is not a file.`);
  if ((st.mode & 0o077) !== 0) {
    throw new StopError(`Others can read the token file ${file}. Fix it with: chmod 600 ${quote(file)}`);
  }
  const token = readFileSync(real, "utf8").trim();
  const id = tokenAccount(token);
  if (!id) {
    throw new StopError(
      `The token file ${file} does not hold a TETR.IO account token (expected one line of three dot-separated ` +
        `parts, as tetr.io stores it).`
    );
  }
  return { token, id };
}

/** The account id (`sub`) in a token's payload, read locally; null when the token is malformed. */
export function tokenAccount(token: string): string | null {
  const parts = token.split(".");
  if (parts.length !== 3 || parts.some((p) => !/^[A-Za-z0-9_-]+$/.test(p))) return null;
  try {
    const payload = JSON.parse(Buffer.from(parts[1], "base64url").toString("utf8"));
    const sub = payload?.sub;
    return typeof sub === "string" && /^[0-9a-f]{24}$/.test(sub) ? sub : null;
  } catch {
    return null;
  }
}

/** Asks TETR.IO's public API (no token sent) for the account's role; only a role of exactly "bot" passes. Every
 *  failure stops: no network, an unknown user, an answer of another shape, a time-out.
 *  src: https://tetr.io/about/api/ (`GET https://ch.tetr.io/api/users/:user`: `{success, data: {_id, username,
 *  role, …}}`, role one of anon, user, bot, halfmod, mod, admin, sysop, hidden, banned) */
export async function checkBotAccount(id: string, timeoutMs = 10_000): Promise<{ username: string }> {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), timeoutMs);
  let body: any;
  try {
    const res = await fetch(`https://ch.tetr.io/api/users/${id}`, {
      headers: { Accept: "application/json" },
      signal: ctl.signal
    });
    if (!res.ok) throw new StopError(`TETR.IO's API answered ${res.status} for this account.`);
    body = await res.json();
  } catch (e) {
    if (e instanceof StopError) throw cantCheck(e.message);
    throw cantCheck(
      ctl.signal.aborted ? "TETR.IO's API did not answer in time." : "TETR.IO's API could not be reached."
    );
  } finally {
    clearTimeout(timer);
  }
  const user = body?.success === true ? body.data : null;
  if (!user || typeof user !== "object") throw cantCheck("TETR.IO's API does not know this account.");
  if (user._id !== id || typeof user.role !== "string") throw cantCheck("TETR.IO's API gave an unexpected answer.");
  if (user.role !== "bot") {
    throw new StopError(
      `The account ${user.username} is not marked as a bot by TETR.IO (its role is "${user.role}"). TETR.IO ` +
        `allows automated play only with an official bot account (room/README.md). Nothing was sent to the game.`
    );
  }
  return { username: String(user.username) };
}

const cantCheck = (why: string) =>
  new StopError(`${why} The connector plays only after TETR.IO confirms a bot account, so it stops here.`);
