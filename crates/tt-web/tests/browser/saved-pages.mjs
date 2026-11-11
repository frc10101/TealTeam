// Reading TealTeam with no server, end to end in a real Chromium over the
// DevTools protocol. Not part of ./check.sh yet: it needs Chromium, Node 20+,
// and the sqlite3 shell.
//
//   cargo build -p tt-web
//   node --experimental-websocket saved-pages.mjs <empty folder> target/debug/tt-web
//
// It starts and stops the server itself on port 18431 with a fresh database.
// The page is opened as http://127.0.0.1:18431, which a browser counts as a
// secure context, so the service worker runs as it does over https at an
// event. A signed-in page is opened once; the device then holds every team's
// page. The server is stopped, and pages never visited open from the copy,
// marked with their age; a page that is not kept gets the offline page. The
// server comes back and the page reloads from it. Signing out empties the
// copy. Prints PASS or FAIL per check.
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
const [D, BIN] = process.argv.slice(2).map((a) => resolve(a));
const PORT = Number(process.env.TT_PORT || 18431), CDP = Number(process.env.TT_CDP || 9346), local = `http://127.0.0.1:${PORT}`, lan = `http://scout.lan:${PORT}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
mkdirSync(D, { recursive: true });
rmSync(`${D}/chr`, { recursive: true, force: true });
for (const f of ["t.db", "t.db-wal", "t.db-shm"]) rmSync(`${D}/${f}`, { force: true });

let server = null;
async function start() {
  server = spawn(BIN, [], { cwd: D, env: { ...process.env, PORT: String(PORT), DATABASE_URL: `sqlite://${D}/t.db?mode=rwc` }, stdio: "ignore" });
  for (let i = 0; i < 80; i++) { try { await fetch(`${local}/health`); return; } catch { await sleep(100); } }
  throw new Error("server did not start");
}
async function stop() { server.kill(); await new Promise((r) => server.once("exit", r)); }
const sql = (q) => execFileSync("sqlite3", [`${D}/t.db`, q]).toString().trim();

await start();
const signup = await fetch(`${local}/api/auth/signup`, { method: "POST", redirect: "manual", headers: { "content-type": "application/x-www-form-urlencoded" },
  body: "name=Sam&email=sam%40saved.test&team_number=10101&password=longenough1&confirm_password=longenough1" });
const session = signup.headers.get("set-cookie").match(/tt_session=([^;]+)/)[1];

const day = (n) => new Date(Date.now() + n * 864e5).toISOString().slice(0, 10);
const at = (h) => `${day(0)}T${h}:00:00.000Z`;
sql(`
  INSERT INTO events (tba_key, name, timezone, start_date, end_date, created_at, updated_at)
    VALUES ('2026sav', 'Saved Open', 'America/Chicago', '${day(-1)}', '${day(1)}', 'x', 'x');
  INSERT INTO teams (team_number, name, created_at, updated_at) VALUES
    (10101, 'Teal Team', 'x', 'x'), (254, 'The Cheesy Poofs', 'x', 'x'), (1678, 'Citrus Circuits', 'x', 'x');
  INSERT INTO event_teams (event_key, team_number, created_at) VALUES
    ('2026sav', 10101, 'x'), ('2026sav', 254, 'x'), ('2026sav', 1678, 'x');
  INSERT INTO matches (tba_key, event_key, comp_level, match_number, red1, red2, red3, blue1, blue2, blue3, played, scheduled_at, created_at, updated_at) VALUES
    ('2026sav_qm1', '2026sav', 'qm', 1, 10101, 254, 1, 1678, 2, 3, 1, '${at(14)}', 'x', 'x'),
    ('2026sav_qm2', '2026sav', 'qm', 2, 1, 2, 254, 10101, 3, 1678, 0, '${at(15)}', 'x', 'x');
`);

const chrome = spawn("chromium", ["--headless=new", "--disable-gpu", `--remote-debugging-port=${CDP}`, `--user-data-dir=${D}/chr`,
  `--host-resolver-rules=MAP scout.lan 127.0.0.1`, "about:blank"], { stdio: "ignore" });
for (let i = 0; i < 80; i++) { try { await fetch(`http://127.0.0.1:${CDP}/json/version`); break; } catch { await sleep(100); } }
const target = await (await fetch(`http://127.0.0.1:${CDP}/json/new?about:blank`, { method: "PUT" })).json();
const ws = new WebSocket(target.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r));
let id = 0; const pending = new Map(); const errors = [];
ws.addEventListener("message", (m) => {
  const msg = JSON.parse(m.data);
  if (msg.id) { pending.get(msg.id)?.(msg); pending.delete(msg.id); }
  else if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails.exception?.description);
});
const send = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
const evaluate = async (expr) => {
  const r = (await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true })).result;
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
};
const go = async (url) => { await send("Page.navigate", { url }); await sleep(1500); };
const shot = async (name) => {
  if (!process.env.SHOTS) return;
  const { data } = (await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: true })).result;
  writeFileSync(`${D}/${name}.png`, Buffer.from(data, "base64"));
};
let failed = 0;
const check = (label, ok, detail = "") => { if (!ok) failed++; console.log(`${ok ? "PASS" : "FAIL"}  ${label}${detail ? "  — " + detail : ""}`); };
const until = async (expr, ms) => { for (let t = 0; t < ms; t += 250) { if (await evaluate(expr)) return true; await sleep(250); } return false; };
await send("Page.enable"); await send("Runtime.enable");
await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 760, deviceScaleFactor: 1, mobile: true });
await send("Network.enable");
await send("Network.setCookie", { name: "tt_session", value: session, url: local });


const cached = () => evaluate(`(async () => { const names = (await caches.keys()).filter(n => n.startsWith('tealteam-pages-'));
  if (!names.length) return []; const c = await caches.open(names[0]); return (await c.keys()).map(r => new URL(r.url).pathname + new URL(r.url).search); })()`);
const banner = () => evaluate(`(() => { const b = document.getElementById('saved-page'); return b && !b.hidden ? b.innerText : ''; })()`);

// 1. One signed-in page, with the server in reach.
await go(`${local}/?event=2026sav`);
check("a secure context, so the worker may run", await evaluate(`isSecureContext && 'serviceWorker' in navigator`));
await until(`navigator.serviceWorker.controller !== null`, 15000);
check("the service worker took the page over", await evaluate(`navigator.serviceWorker.controller !== null`));
// The first page loaded before the worker did; the next one asks for the list.
await go(`${local}/?event=2026sav`);
let pages = [];
for (let t = 0; t < 30000; t += 500) { pages = await cached(); if (pages.includes("/__saved") && pages.length > 8) break; await sleep(500); }
check("the device now holds every team's page, none of them visited",
  ["/teams?event=2026sav&team=254", "/teams?event=2026sav&team=1678", "/teams?event=2026sav&team=10101"].every((p) => pages.includes(p)), pages.join(" "));
check("  and the read-only pages for this person", ["/?event=2026sav", "/notes?event=2026sav", "/graph?event=2026sav", "/pick-list?event=2026sav", "/lead-scout/rankings?event=2026sav", "/submission/mine?event=2026sav", "/compare?event=2026sav"].every((p) => pages.includes(p)), pages.join(" "));
check("  but no page that changes anything", !pages.some((p) => /^\/(submission(\?|$)|admin|account|sign-in|lead-scout\/assignments)/.test(p)), pages.join(" "));
check("no banner on a page from the server", (await banner()) === "");
await go(`${local}/account`);
await until(`(() => { const s = document.querySelector('[data-saved-status]'); return s && !s.hidden && /Offline copy/.test(s.textContent); })()`, 8000);
const status = await evaluate(`document.querySelector('[data-saved-status]').textContent`);
check("the account page says what the device holds", /Offline copy: \d+ pages, saved /.test(status), status);

// 2. Away from the server.
await stop();
await go(`${local}/teams?event=2026sav&team=254`);
let text = await banner();
check("a team never opened before opens from the copy", /The Cheesy Poofs|254/.test(await evaluate(`document.querySelector('main').innerText`)));
check("  and says it is a saved copy, and from when", /Saved copy from \d/.test(text), text.replace(/\n/g, " "));
check("  with the page's own address kept", (await evaluate(`location.pathname + location.search`)) === "/teams?event=2026sav&team=254");
await until(`(() => { const s = [...document.querySelectorAll('#link-chip [data-link]')].find(e => !e.hidden); return s && s.dataset.link === 'offline'; })()`, 12000);
check("  the chip says Offline", (await evaluate(`[...document.querySelectorAll('#link-chip [data-link]')].find(e => !e.hidden)?.dataset.link`)) === "offline");
// The header's team box asks with its query the other way round.
await go(`${local}/teams?team=1678&event=2026sav`);
check("the same page asked for with its query in another order is the same copy", /Saved copy from/.test(await banner()) && /1678/.test(await evaluate(`document.querySelector('main').innerText`)));
await go(`${local}/graph?event=2026sav`);
check("Graph opens from the copy", /Saved copy from/.test(await banner()) && await evaluate(`!!document.getElementById('graph') || /Graph/.test(document.title)`));
await go(`${local}/submission?event=2026sav`);
check("a page that is not kept gets the offline page, not an error", await evaluate(`!!document.getElementById('offline-shell')`));
await go(`${local}/teams?event=2026sav&team=4444`);
check("  and so does a team that is not at the event", await evaluate(`!!document.getElementById('offline-shell')`));

// 3. Back in reach: the saved page reloads itself from the server.
await go(`${local}/teams?event=2026sav&team=254`);
check("still the copy while the server is gone", /Saved copy from/.test(await banner()));
await start();
const fresh = await until(`(() => { const b = document.getElementById('saved-page'); return !document.documentElement.dataset.savedAt && b && b.hidden; })()`, 30000);
check("once the server answers, the page reloads from it by itself", fresh);

// 4. Signing out empties the copy.
await evaluate(`fetch('/api/auth/logout', { method: 'POST', credentials: 'same-origin' }).then(() => true)`);
await go(`${local}/sign-in`);
let left = ["?"];
for (let t = 0; t < 8000; t += 500) { left = await cached(); if (!left.length) break; await sleep(500); }
check("signed out, the device keeps nobody's pages", left.length === 0, left.join(" "));
check("no errors on any page", errors.length === 0, errors.join(" / "));

ws.close(); chrome.kill(); await stop();
console.log(failed ? `${failed} failed` : "all passed");
process.exit(failed ? 1 : 0);
