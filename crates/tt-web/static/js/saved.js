// This device's copy of the pages, for reading away from the server.
//
// The drive and strategy team plug a phone in, open the app, and leave with
// the event's pages on it. The service worker (src/sw.js) does the keeping
// and the showing; this only says when and what:
//
//   * On a signed-in page from the server, ask GET /api/offline/pages for the
//     list of pages worth keeping for this person at this event, and a stamp
//     that changes whenever the data does. When the stamp is not the one the
//     device's copy was made at, hand the list to the worker, which fetches
//     and keeps every page. So a phone that was behind catches up by opening
//     any page, and one that is current does nothing.
//   * On a page the worker showed from its copy (it marks <html> with
//     data-saved-at), say so and how old it is. static/js/link.js reloads the
//     page from the server once the server answers.
//   * On a signed-out page, tell the worker to forget the copy: it was one
//     person's view of the data.
//
// Only where a service worker runs, which is https with the server's
// certificate trusted. Over plain http this does nothing and says nothing.
//
// The account page shows what the device holds ([data-saved-status]).
(function () {
  "use strict";

  var script = document.currentScript;
  var user = script ? Number(script.dataset.user) : 0;
  var savedAt = document.documentElement.dataset.savedAt || "";
  var shell = !!document.getElementById("offline-shell");

  function time(iso) {
    var at = new Date(iso);
    if (isNaN(at)) return "earlier";
    var today = at.toDateString() === new Date().toDateString();
    var clock = at.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
    return today ? clock : at.toLocaleDateString([], { weekday: "short" }) + " " + clock;
  }

  // A page from the device's copy: say so, whatever else this browser can do.
  if (savedAt) {
    var banner = document.getElementById("saved-page");
    if (banner) {
      var when = banner.querySelector("[data-saved-when]");
      if (when) when.textContent = time(savedAt);
      banner.hidden = false;
    }
    return;
  }
  if (shell) return;
  if (!window.isSecureContext || !("serviceWorker" in navigator)) return;

  var STAMP_KEY = "tt-saved-asked";
  var EVERY_MS = 2 * 60 * 1000;

  function ask(message) {
    return navigator.serviceWorker.ready.then(function (registration) {
      var worker = registration.active;
      if (!worker) return null;
      return new Promise(function (resolve) {
        var channel = new MessageChannel();
        var late = setTimeout(function () { resolve(null); }, 120000);
        channel.port1.onmessage = function (event) {
          clearTimeout(late);
          resolve(event.data);
        };
        worker.postMessage(message, [channel.port2]);
      });
    });
  }

  function status(about) {
    var el = document.querySelector("[data-saved-status]");
    if (!el) return;
    el.textContent = about && about.count
      ? "Offline copy: " + about.count + " pages, saved " + time(about.at) + "." +
        (about.failed ? " " + about.failed + " did not save; opening a page tries again." : "")
      : "No offline copy on this device yet. It is made when a page is opened with the server in reach.";
    el.hidden = false;
  }

  if (!user) {
    // Signed out here: the copy was whoever signed in before.
    ask({ type: "tt-forget-pages" });
    return;
  }

  // Not on every page: during an event the data changes every minute, and
  // one refresh is every team's page again.
  function due() {
    try {
      var last = Number(sessionStorage.getItem(STAMP_KEY));
      return !last || Date.now() - last >= EVERY_MS;
    } catch (e) {
      return true;
    }
  }
  function asked() {
    try {
      sessionStorage.setItem(STAMP_KEY, String(Date.now()));
    } catch (e) {}
  }

  var busy = false;
  function refresh(force) {
    if (busy) return;
    busy = true;
    var event = new URLSearchParams(window.location.search).get("event");
    var listUrl = "/api/offline/pages" + (event ? "?event=" + encodeURIComponent(event) : "");
    Promise.all([
      fetch(listUrl, { credentials: "same-origin", cache: "no-store", redirect: "manual" }).then(function (response) {
        return response.ok ? response.json() : null;
      }),
      ask({ type: "tt-saved-about" }),
    ])
      .then(function (found) {
        var list = found[0];
        var about = found[1];
        status(about);
        if (!list || !Array.isArray(list.pages)) return;
        var current = about && about.stamp === list.stamp && about.user === user;
        if (current) return;
        // Never made, or someone else's: now. Only behind: at most every
        // couple of minutes, unless the server was just reached again.
        var mine = about && about.user === user && about.count;
        if (mine && !force && !due()) return;
        asked();
        return ask({ type: "tt-save-pages", urls: list.pages, stamp: list.stamp, user: user }).then(status);
      })
      .catch(function () {})
      .then(function () {
        busy = false;
      });
  }

  refresh(false);
  // Plugged back in: catch up at once.
  document.addEventListener("tt:reachable", function () { refresh(true); });
  window.addEventListener("online", function () { refresh(true); });
})();
