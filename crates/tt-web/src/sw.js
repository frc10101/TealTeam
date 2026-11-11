// TealTeam's service worker. Served at /sw.js by src/shell.rs, which fills
// in the placeholders below.
//
// It exists for one thing: reading TealTeam away from the server. The drive
// and strategy team plug a phone in, open the app, and walk away with a copy
// of the pages. Nothing here writes data; a scouting form the server did not
// answer is held by static/js/outbox.js, which needs no worker.
//
// What it does, and only this:
//
//   * On install, precache the offline shell: /offline and every static file,
//     into a cache named for this build. A new binary is a new worker with
//     new caches; the old ones are deleted when it takes over.
//     A device too full for all of it keeps just /offline and the files it
//     loads, marked as such; static/js/shell.js reads the mark and warns.
//     With not even room for that, the install fails, the page warns, and
//     the next page tries again.
//   * Pages (navigations): the network, always. A read-only page that came
//     back whole (one of SAVED_PATHS) is also kept, in the pages cache. Only
//     when the network fails is the kept copy shown, marked with when it was
//     saved (data-saved-at on <html>), so the page says how old it is and
//     reloads itself once the server answers. With no copy of that address,
//     the cached /offline page.
//   * A signed-in page may hand over a list of addresses to keep
//     ("tt-save-pages", from static/js/saved.js, which gets the list from
//     GET /api/offline/pages). The worker fetches each as that person and
//     keeps it, so a phone that opened one page leaves with every team.
//   * Static files: the network first, so a page and its stylesheet always
//     come from the same build; the cache only when the network fails.
//   * Everything else passes straight through: every POST, /health, /api,
//     and the live regions' fetches.
//
// The pages cache holds one person's view of the data. Signing out empties
// it ("tt-forget-pages").
//
// Registered by static/js/shell.js, and only in a secure context (https).

"use strict";

const BUILD = "__BUILD__";
const CACHE = "tealteam-shell-" + BUILD;
const PAGES = "tealteam-pages-" + BUILD;
const SHELL = "/offline";
const PRECACHE = __PRECACHE__;
// The shell page and what it loads, for when PRECACHE does not fit.
const ESSENTIAL = __ESSENTIAL__;
// In a cache that holds only ESSENTIAL: why the rest did not fit, and what
// the rest is, for shell.js to add once there is room.
const PARTIAL = "/offline?partial";
const rest = () => PRECACHE.filter((url) => !ESSENTIAL.includes(url));
// The paths whose pages are kept for reading with no server: read-only ones.
const SAVED_PATHS = __SAVED_PATHS__;
// Pages whose choices are made in the browser (Graph's chips, Compare's
// teams): one copy serves every choice, so only the parameters named here
// tell copies apart. `only` is a parameter a response must carry to be kept:
// Compare is kept only as the page that carries every team (`all=1`), never
// as one the server cut down to a few.
const CHOSEN_IN_BROWSER = {
  "/graph": { keep: ["event"] },
  "/compare": { keep: ["event", "last"], only: "all" },
};
// In the pages cache: what the copy is of ({ stamp, user, at, count }).
const ABOUT = "/__saved";
// How many pages are fetched at once when a list is handed over.
const AT_ONCE = 4;

// One address is one copy, however its query was ordered.
function key(url) {
  const rule = CHOSEN_IN_BROWSER[url.pathname];
  const entries = Array.from(url.searchParams.entries()).filter((pair) => !rule || rule.keep.includes(pair[0]));
  const params = entries.sort((a, b) =>
    a[0] === b[0] ? a[1].localeCompare(b[1]) : a[0].localeCompare(b[0]),
  );
  const query = new URLSearchParams(params).toString();
  return url.pathname + (query ? "?" + query : "");
}

// May a response for `url` be kept? Finding a copy asks only `listed`.
function listed(url) {
  return SAVED_PATHS.includes(url.pathname);
}
function saveable(url) {
  const rule = CHOSEN_IN_BROWSER[url.pathname];
  return listed(url) && (!rule || !rule.only || url.searchParams.has(rule.only));
}

// A whole page of ours, not a redirect to sign-in or an error.
function whole(response) {
  const type = response.headers.get("content-type") || "";
  return response.ok && response.status === 200 && !response.redirected && type.startsWith("text/html");
}

function keep(cache, url, response) {
  return response.text().then((html) =>
    cache.put(
      key(url),
      new Response(html, {
        headers: { "content-type": "text/html; charset=utf-8", "x-tealteam-saved-at": new Date().toISOString() },
      }),
    ),
  );
}

// The kept copy of `url`, saying when it was saved, or null.
function saved(url) {
  return caches
    .open(PAGES)
    .then((cache) => cache.match(key(url)))
    .then((copy) => {
      if (!copy) return null;
      const at = copy.headers.get("x-tealteam-saved-at") || "";
      return copy.text().then(
        (html) =>
          new Response(html.replace("<html ", '<html data-saved-at="' + at + '" '), {
            headers: { "content-type": "text/html; charset=utf-8" },
          }),
      );
    })
    .catch(() => null);
}

// Fetch and keep every address in `urls`, a few at a time. A page that does
// not come back whole (signed out, an error) is skipped, and what was kept
// of it before stays.
function saveAll(urls, about) {
  return caches.open(PAGES).then((cache) => {
    const todo = urls.map((raw) => new URL(raw, self.location.origin)).filter(saveable);
    let kept = 0;
    let failed = 0;
    const next = () => {
      const url = todo.shift();
      if (!url) return Promise.resolve();
      return fetch(url.href, { credentials: "same-origin", cache: "no-store" })
        .then((response) => {
          if (!whole(response)) {
            failed++;
            return null;
          }
          return keep(cache, url, response).then(() => {
            kept++;
          });
        })
        .catch(() => {
          failed++;
        })
        .then(next);
    };
    const workers = [];
    for (let i = 0; i < AT_ONCE; i++) workers.push(next());
    return Promise.all(workers).then(() => {
      const report = { stamp: about.stamp, user: about.user, at: new Date().toISOString(), count: kept, failed: failed };
      // Only a copy that is all there is called current: with a page missing
      // the next page tries the list again.
      if (failed) report.stamp = null;
      return cache.put(ABOUT, new Response(JSON.stringify(report))).then(() => report);
    });
  });
}

function about() {
  return caches
    .open(PAGES)
    .then((cache) => cache.match(ABOUT))
    .then((kept) => (kept ? kept.json() : null))
    .catch(() => null);
}

// The save under way, if any: a second page asking gets the same answer.
let saving = null;

self.addEventListener("message", (event) => {
  const data = event.data || {};
  const port = event.ports && event.ports[0];
  const answer = (work) =>
    event.waitUntil(
      work.then((value) => {
        if (port) port.postMessage(value);
      }),
    );
  if (data.type === "tt-save-pages") {
    if (!saving) {
      saving = saveAll(data.urls || [], { stamp: data.stamp || null, user: data.user || 0 })
        .catch(() => null)
        .finally(() => {
          saving = null;
        });
    }
    answer(saving);
  } else if (data.type === "tt-saved-about") {
    answer(about());
  } else if (data.type === "tt-forget-pages") {
    answer(caches.delete(PAGES));
  }
});

function fill(cache, urls) {
  return cache.addAll(urls.map((url) => new Request(url, { cache: "reload" })));
}

// To every page of the site, controlled or not: a failed install leaves no
// cache for a page to read.
function tell(message) {
  return self.clients
    .matchAll({ includeUncontrolled: true, type: "window" })
    .then((pages) => pages.forEach((page) => page.postMessage(message)));
}

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(CACHE)
      // Past the HTTP cache: the shell must be this build's, not a copy the
      // browser kept from the last one.
      .then((cache) => fill(cache, PRECACHE))
      // Out of room: addAll keeps nothing of a failed call, so try the part
      // that keeps a reload with no server off the browser's error page.
      .catch((e) =>
        caches
          .delete(CACHE)
          .then(() => caches.open(CACHE))
          .then((cache) =>
            fill(cache, ESSENTIAL).then(() => cache.put(PARTIAL, new Response(JSON.stringify({ reason: e.name, rest: rest() })))),
          ),
      )
      .catch((e) =>
        tell({ type: "tt-shell", state: "none", reason: e.name })
          .then(() => caches.delete(CACHE))
          .then(() => {
            throw e;
          }),
      )
      // Take over at once. Pages and files still come from the network
      // first, so an open page does not mix two builds.
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((names) =>
        Promise.all(
          names
            .filter((name) => name.startsWith("tealteam-") && name !== CACHE && name !== PAGES)
            .map((name) => caches.delete(name)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  const request = event.request;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (request.method !== "GET") return;

  if (request.mode === "navigate") {
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (saveable(url) && whole(response)) {
            const copy = response.clone();
            event.waitUntil(
              caches
                .open(PAGES)
                .then((cache) => keep(cache, url, copy))
                .catch(() => {}),
            );
          }
          return response;
        })
        .catch(() =>
          saved(url).then(
            (page) =>
              page ||
              caches.open(CACHE).then((cache) => cache.match(SHELL)).then((shell) => shell || Response.error()),
          ),
        ),
    );
    return;
  }

  if (url.pathname.startsWith("/static/")) {
    event.respondWith(
      fetch(request).catch(() =>
        caches
          .open(CACHE)
          .then((cache) => cache.match(url.pathname))
          .then((file) => file || Response.error()),
      ),
    );
  }
});
