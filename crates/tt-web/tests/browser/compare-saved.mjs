// Compare, chosen in the browser: the page a device keeps carries every team
// and static/js/compare.js works out the comparison. This holds that script
// to the server's own page, cell by cell, and then uses it with no server.
// Real Chromium over the DevTools protocol. Not part of ./check.sh yet: it
// needs Chromium, Node 20+, and the sqlite3 shell.
//
//   cargo build -p tt-web
//   node --experimental-websocket compare-saved.mjs <empty folder> target/debug/tt-web
//
// It starts and stops the server itself on port 18433 with a fresh database:
// six teams, twelve matches, every robot scouted and approved. Prints PASS or
// FAIL per check.
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
const [D, BIN] = process.argv.slice(2).map((a) => resolve(a));
const PORT = 18433, CDP = 9348, local = `http://127.0.0.1:${PORT}`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
mkdirSync(D, { recursive: true });
rmSync(`${D}/chr`, { recursive: true, force: true });
for (const f of ["t.db", "t.db-wal", "t.db-shm"]) rmSync(`${D}/${f}`, { force: true });

let server = null;
async function start() {
  server = spawn(BIN, [], { cwd: D, env: { ...process.env, PORT: String(PORT), TLS_PORT: "off", DATABASE_URL: `sqlite://${D}/t.db?mode=rwc` }, stdio: "ignore" });
  for (let i = 0; i < 80; i++) { try { await fetch(`${local}/health`); return; } catch { await sleep(100); } }
  throw new Error("server did not start");
}
async function stop() { server.kill(); await new Promise((r) => server.once("exit", r)); }

await start();
const signup = await fetch(`${local}/api/auth/signup`, { method: "POST", redirect: "manual", headers: { "content-type": "application/x-www-form-urlencoded" },
  body: "name=Sam&email=sam%40compare.test&team_number=10101&password=longenough1&confirm_password=longenough1" });
const session = signup.headers.get("set-cookie").match(/tt_session=([^;]+)/)[1];

const teams = [254, 1678, 971, 10101, 118, 148];
const today = new Date().toISOString().slice(0, 10);
const version = Number(execFileSync("sqlite3", [`${D}/t.db`, "SELECT 1"]).toString()) && (await (await fetch(`${local}/health`)).json()).form;
let sql = `INSERT INTO events (tba_key, name, start_date, end_date, created_at, updated_at) VALUES ('2026cmp', 'Compare Regional', '${today}', '${today}', 'x', 'x');\n`;
for (const t of teams) {
  sql += `INSERT OR IGNORE INTO teams (team_number, name, created_at, updated_at) VALUES (${t}, 'Team ${t}', 'x', 'x');\n`;
  sql += `INSERT INTO event_teams (event_key, team_number, created_at) VALUES ('2026cmp', ${t}, 'x');\n`;
  sql += `INSERT INTO team_event_stats (team_number, event_key, opr, dpr, rank, synced_at) VALUES (${t}, '2026cmp', ${(t % 50) + 10}.5, ${(t % 7) + 3}.25, ${(t % 6) + 1}, '${new Date().toISOString()}');\n`;
}
// Answers to whatever the season's form asks, varied by match and team, so
// this test holds for any game: the fields come from the season file.
const season = JSON.parse(readFileSync(new URL("../../../tt-model/seasons/season.json", import.meta.url), "utf8"));
const answers = (m, i) => {
  const out = {};
  season.sections.flatMap((s) => s.fields).forEach((f, k) => {
    if (f.type === "select") out[f.key] = f.options[(m * (i + 1) + k) % f.options.length].key;
    else if (f.type === "counter") out[f.key] = (f.min || 0) + ((m * (i + 2) + k) % (Math.min(f.max - (f.min || 0), 12) + 1));
    else if (f.type === "toggle") out[f.key] = (m + i + k) % 4 === 0;
  });
  return out;
};
for (let m = 1; m <= 12; m++) {
  sql += `INSERT INTO matches (tba_key, event_key, comp_level, match_number, red1, red2, red3, blue1, blue2, blue3, played, created_at, updated_at) VALUES ('2026cmp_qm${m}', '2026cmp', 'qm', ${m}, 254, 1678, 971, 10101, 118, 148, 1, 'x', 'x');\n`;
  teams.forEach((t, i) => {
    // 148 is scouted in two matches only, and never answers everything.
    if (t === 148 && m > 2) return;
    const payload = JSON.stringify(answers(m, i));
    sql += `INSERT INTO observations (client_record_id, match_key, team_number, event_key, alliance, payload, schema_version, review_state, observed_at, created_at, updated_at) VALUES ('r${m}-${t}', '2026cmp_qm${m}', ${t}, '2026cmp', '${i < 3 ? "red" : "blue"}', '${payload}', ${version}, 'approved', 'x', 'x', 'x');\n`;
  });
}
writeFileSync(`${D}/seed.sql`, sql);
execFileSync("sqlite3", [`${D}/t.db`, `.read ${D}/seed.sql`]);

const chrome = spawn("chromium", ["--headless=new", "--disable-gpu", `--remote-debugging-port=${CDP}`, `--user-data-dir=${D}/chr`, "about:blank"], { stdio: "ignore" });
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
const go = async (url) => { await send("Page.navigate", { url }); await sleep(1300); };
let failed = 0;
const check = (label, ok, detail = "") => { if (!ok) failed++; console.log(`${ok ? "PASS" : "FAIL"}  ${label}${detail ? "  — " + detail : ""}`); };
await send("Page.enable"); await send("Runtime.enable"); await send("Network.enable");
await send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
await send("Network.setCookie", { name: "tt_session", value: session, url: local });

// The table as a person reads it: for every row shown, each shown team's
// number, lead, best mark and box plot. Keyed by team, since the server's
// page orders its columns as chosen and the carried one as the event's.
const snapshot = () => evaluate(`(() => {
  const table = document.getElementById("compare-table");
  if (!table) return null;
  const heads = [...table.querySelectorAll("thead th[data-team]")];
  const out = { teams: heads.filter(h => !h.hidden).map(h => h.dataset.team).sort(), reference: (heads.find(h => h.classList.contains("reference")) || {dataset:{}}).dataset.team || "", rows: {} };
  for (const body of table.querySelectorAll("tbody")) {
    if (body.hidden) continue;
    const group = body.querySelector("tr.cmp-group").innerText.trim();
    for (const tr of body.querySelectorAll("tr[data-better]")) {
      if (tr.hidden) continue;
      const label = group + " / " + tr.querySelector("th").firstChild.textContent.trim();
      const row = {};
      [...tr.querySelectorAll("td")].forEach((td, i) => {
        if (td.hidden) return;
        const delta = td.querySelector(".cmp-delta");
        const svg = td.querySelector("svg.cmp-box");
        const drawn = svg && svg.style.display !== "none";
        const n = (el, a) => Number(el.getAttribute(a)).toFixed(1);
        row[heads[i].dataset.team] = {
          main: td.querySelector(".cmp-main").textContent.trim(),
          detail: (td.querySelector(".cmp-detail") || {textContent: ""}).textContent.trim(),
          best: td.classList.contains("cmp-best"),
          delta: delta ? delta.textContent.trim() : "",
          lead: delta ? (delta.classList.contains("ahead") ? "ahead" : delta.classList.contains("behind") ? "behind" : "") : "",
          box: drawn ? [n(svg.querySelector(".whisker"), "x1"), n(svg.querySelector(".whisker"), "x2"), n(svg.querySelector(".box"), "x"), n(svg.querySelector(".box"), "width"), n(svg.querySelector(".median"), "x1")].join(" ") : "",
        };
      });
      out.rows[label] = row;
    }
  }
  return out; })()`);
const differences = (a, b) => {
  const diffs = [];
  if (JSON.stringify(a.teams) !== JSON.stringify(b.teams)) diffs.push(`teams ${a.teams} vs ${b.teams}`);
  if (a.reference !== b.reference) diffs.push(`reference ${a.reference} vs ${b.reference}`);
  for (const label of new Set([...Object.keys(a.rows), ...Object.keys(b.rows)])) {
    if (!a.rows[label] || !b.rows[label]) { diffs.push(`row "${label}" only on the ${a.rows[label] ? "server's" : "carried"} page`); continue; }
    for (const team of Object.keys(a.rows[label])) {
      const x = JSON.stringify(a.rows[label][team]), y = JSON.stringify(b.rows[label][team]);
      if (x !== y) diffs.push(`${label} / ${team}: server ${x} carried ${y}`);
    }
  }
  return diffs;
};

// 1. The same choice, worked out by the server and by the script.
const choices = [
  ["three teams measured against 254", "chosen=1&team=254&team=1678&team=10101&ref=254"],
  ["the last 3 matches, against our own team by default", "chosen=1&team=971&team=10101&team=118&last=3"],
  ["against nobody, with a thinly scouted team", "chosen=1&team=148&team=254&team=1678&ref="],
  ["two teams over the last 5", "chosen=1&team=118&team=971&last=5&ref=118"],
  ["all six", "chosen=1&team=254&team=1678&team=971&team=10101&team=118&team=148&ref=1678"],
];
for (const [what, query] of choices) {
  await go(`${local}/compare?event=2026cmp&${query}`);
  const fromServer = await snapshot();
  await go(`${local}/compare?event=2026cmp&all=1&${query}`);
  const carried = await snapshot();
  const rows = Object.keys(fromServer?.rows || {}).length;
  const diffs = fromServer && carried ? differences(fromServer, carried) : ["no table"];
  check(`${what}: the script's comparison is the server's (${rows} rows)`, rows > 3 && diffs.length === 0, diffs.slice(0, 4).join(" || "));
}
const marks = await evaluate(`document.querySelectorAll("#compare-table td.cmp-best:not([hidden])").length + " best, " + document.querySelectorAll("#compare-table .cmp-delta").length + " leads"`);
check("  with best marks and leads actually on the page", /^[1-9]\d* best, [1-9]\d* leads$/.test(marks), marks);

// 2. Choosing on the carried page, with no request to the server.
await go(`${local}/compare?event=2026cmp&all=1&chosen=1&team=254&team=1678&ref=254`);
const shown = () => evaluate(`[...document.querySelectorAll("#compare-table thead th[data-team]")].filter(h => !h.hidden).map(h => h.dataset.team).sort().join(",")`);
await evaluate(`document.querySelector('#compare-addable button[value="971"]').click()`);
check("Add puts a team in without leaving the page", (await shown()) === "1678,254,971" && (await evaluate(`location.search`)).includes("team=971"), await evaluate(`location.search`));
check("  and takes it off the Add list", await evaluate(`document.querySelector('#compare-addable button[value="971"]').closest("li").hidden`));
const graphHref = await evaluate(`document.getElementById("compare-graph").getAttribute("href")`);
check("  and Graph these follows the teams shown", graphHref.includes("team=254") && graphHref.includes("team=1678") && graphHref.includes("team=971") && !graphHref.includes("team=118"), graphHref);
const navGraph = await evaluate(`document.querySelector('.nav-links a[href^="/graph"]').getAttribute("href")`);
check("  while the nav's Graph link is left alone", navGraph === "/graph?event=2026cmp", navGraph);
await evaluate(`document.querySelector('#compare-table th[data-team="1678"] a.cmp-remove').click()`);
check("Remove takes one out", (await shown()) === "254,971", await shown());
await evaluate(`(() => { const s = document.getElementById("compare-ref"); s.value = "971"; s.dispatchEvent(new Event("change", { bubbles: true })); })()`);
check("Measure against moves the reference", await evaluate(`document.querySelector('#compare-table th[data-team="971"]').classList.contains("reference") && !document.querySelector('#compare-table th[data-team="254"]').classList.contains("reference")`));
const after = await snapshot();
await go(`${local}/compare?event=2026cmp&chosen=1&team=254&team=971&ref=971`);
const want = await snapshot();
const drift = differences(want, after);
check("  and after all that it still matches the server's page for the same choice", drift.length === 0, drift.slice(0, 4).join(" || "));

// 3. With no server: the kept copy answers any choice.
await go(`${local}/?event=2026cmp`);
for (let t = 0; t < 15000 && !(await evaluate(`navigator.serviceWorker.controller !== null`)); t += 500) await sleep(500);
await go(`${local}/?event=2026cmp`);
const kept = () => evaluate(`(async () => { const names = (await caches.keys()).filter(n => n.startsWith('tealteam-pages-'));
  if (!names.length) return []; const c = await caches.open(names[0]); return (await c.keys()).map(r => new URL(r.url).pathname + new URL(r.url).search); })()`);
let pages = [];
for (let t = 0; t < 30000; t += 500) { pages = await kept(); if (pages.includes("/__saved")) break; await sleep(500); }
check("the device keeps Compare once for each window of matches", ["/compare?event=2026cmp", "/compare?event=2026cmp&last=3", "/compare?event=2026cmp&last=5", "/compare?event=2026cmp&last=all"].every((p) => pages.includes(p)), pages.filter((p) => p.startsWith("/compare")).join(" "));
// A cut-down page from the server must not take the kept copy's place.
await go(`${local}/compare?event=2026cmp&chosen=1&team=254&team=1678`);
await stop();
await go(`${local}/compare?event=2026cmp&chosen=1&team=118&team=148&team=10101&ref=118&last=3`);
const offline = await snapshot();
check("with the server stopped, a choice never made before opens from the copy", (await evaluate(`!!document.documentElement.dataset.savedAt`)) && offline?.teams.join(",") === "10101,118,148", JSON.stringify(offline?.teams));
check("  measured against the team asked for", offline?.reference === "118");
await evaluate(`document.querySelector('#compare-addable button[value="254"]').click()`);
check("  and teams can still be added", (await shown()) === "10101,118,148,254", await shown());
await start();
await go(`${local}/compare?event=2026cmp&chosen=1&team=118&team=148&team=10101&team=254&ref=118&last=3`);
const online = await snapshot();
const gap = offline && online ? differences(online, await (async () => { await go(`${local}/compare?event=2026cmp&all=1&chosen=1&team=118&team=148&team=10101&team=254&ref=118&last=3`); return snapshot(); })()) : ["no table"];
check("back in reach, the server's page for that choice says the same", gap.length === 0, gap.slice(0, 4).join(" || "));
check("no errors on any page", errors.length === 0, errors.join(" / "));

ws.close(); chrome.kill(); await stop();
console.log(failed ? `${failed} failed` : "all passed");
process.exit(failed ? 1 : 0);
