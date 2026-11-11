// A scouting form the server did not answer, held on this device and sent
// again by itself until the server has it.
//
// The scout presses Save once. This script only steps in when nothing
// answers: page script and localStorage, so it works over plain http.
//
// Saving. The form's own post goes by fetch. When the server answers, the
// page is the server's: a save (its redirect to the confirmation) is followed
// there, and a form shown again with errors is posted the ordinary way to
// show it. When nothing answers -- the cable is out, the server is
// restarting -- or something in between answers 502-504 for it, the form is
// held: its post is kept here exactly as it would have been sent, and the
// scout is told it is held, not saved.
//
// Sending. What is held goes to the same address the form posts to
// (POST /api/submission), as the same signed-in scout, when a page loads,
// when link.js sees the server again, when the browser says it is online,
// every 10 s while anything is held, and before an update reloads the page.
// The server's redirect to the confirmation means it is recorded: the entry
// and its draft (draft.js) are dropped. Sending one twice is harmless, since
// the form's record id makes the second a repeat the server ignores. A form
// the server shows again instead (something in it is wrong, or the robot is
// already recorded) stays here marked "not taken", with a link that opens it
// for the scout to fix; the draft still has the answers.
//
// The format. localStorage key "tt-outbox:v2:{user id}", one per scout, so a
// shared Chromebook never sends one scout's forms as another's:
//
//   { "version": 2, "forms": [{
//       "record_id",              the form's own id
//       "action",                 where it posts: /api/submission?event=...
//       "body",                   the post, url-encoded, as the form made it
//       "match_key", "team_number",
//       "queued_at", "attempts", "tried_at",
//       "refused",                why the server would not take it, or null
//       "draft"                   the draft.js key to drop once recorded
//   }] }
(function () {
  "use strict";

  var script = document.currentScript;
  var user = script ? Number(script.dataset.user) : 0;
  if (!user || !window.fetch) return;

  var KEY = "tt-outbox:v2:" + user;
  var RETRY_MS = 10000;
  var SAVE_TIMEOUT_MS = 10000;
  var NOT_TAKEN = "The server would not take it as it is.";

  function load() {
    try {
      var kept = JSON.parse(window.localStorage.getItem(KEY) || "null");
      if (kept && kept.version === 2 && Array.isArray(kept.forms)) return kept.forms;
    } catch (e) {}
    return [];
  }
  // False when the device would not keep it: full, or private browsing.
  function store(list) {
    try {
      if (list.length) {
        window.localStorage.setItem(KEY, JSON.stringify({ version: 2, forms: list }));
      } else {
        window.localStorage.removeItem(KEY);
      }
      return true;
    } catch (e) {
      return false;
    }
  }
  function waiting(list) {
    return list.filter(function (entry) {
      return !entry.refused;
    });
  }

  // 2026now_qm14 -> Q14 · 254.
  function label(entry) {
    var m = /_(qm|ef|qf|sf|f)(\d+)(?:m(\d+))?$/.exec(entry.match_key || "");
    var match = !m ? entry.match_key : m[1] === "qm" ? "Q" + m[2] : m[1].toUpperCase() + m[2] + (m[3] ? "-" + m[3] : "");
    return match + " · " + entry.team_number;
  }
  function when(iso) {
    return new Date(iso).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  }
  function eventOf(entry) {
    return encodeURIComponent((entry.match_key || "").split("_")[0]);
  }
  // The form for this robot again, where the draft puts the answers back.
  function formHref(entry) {
    return "/submission?event=" + eventOf(entry) + "&match=" + encodeURIComponent(entry.match_key) +
      "&team=" + entry.team_number;
  }
  function savedHref(entry) {
    return "/submission?event=" + eventOf(entry) + "&match=" + encodeURIComponent(entry.match_key) +
      "&saved=" + entry.team_number;
  }

  // ── The chip and the card ───────────────────────────────────────────────

  var box = document.getElementById("outbox");
  var form = document.getElementById("scout-form");
  // Why what is held has not gone yet: null while it simply waits for an
  // answer, or "signin" when the server wants the password first.
  var why = null;
  var delivered = [];
  var noRoom = false;

  function element(tag, className, text) {
    var el = document.createElement(tag);
    if (className) el.className = className;
    if (text) el.textContent = text;
    return el;
  }

  function render() {
    var list = load();
    var held = waiting(list);
    if (window.ttLink) window.ttLink.recount();
    if (!box) return;
    box.textContent = "";

    if (noRoom) {
      box.appendChild(element("p", "alert alert-error",
        "Not saved: the server did not answer, and this device had no room to hold it. " +
        "Keep this page open and press Save again once the chip says Synced."));
    }
    if (held.length) {
      var note = element("div", "alert alert-warning");
      note.setAttribute("role", "status");
      note.appendChild(element("p", "", null)).appendChild(element("strong", "", "Held on this device, not saved."));
      note.appendChild(element("p", "", why === "signin"
        ? "The server wants you to sign in again before it takes them. Sign in, and they go."
        : "The server did not answer. " + (held.length === 1 ? "It is" : "They are") +
          " sent as soon as it does. You can carry on."));
      var rows = element("ul", "");
      held.forEach(function (entry) {
        rows.appendChild(element("li", "", label(entry) + ", held at " + when(entry.queued_at)));
      });
      note.appendChild(rows);
      box.appendChild(note);
    }
    delivered.forEach(function (entry) {
      var done = element("div", "alert alert-success");
      done.setAttribute("role", "status");
      done.appendChild(element("p", "", "Saved to the server: " + label(entry) + "."));
      if (form && entry.record_id === form.elements.record_id.value) {
        var next = element("a", "btn btn-primary", "Continue");
        next.href = savedHref(entry);
        done.appendChild(element("p", "", null)).appendChild(next);
      }
      box.appendChild(done);
    });
    list.forEach(function (entry) {
      if (!entry.refused) return;
      var refused = element("div", "alert alert-error");
      refused.appendChild(element("p", "", "Not saved: " + label(entry) + ". " + entry.refused));
      var actions = element("p", "actions");
      var open = element("a", "btn btn-primary", "Open it to fix");
      open.href = formHref(entry);
      actions.appendChild(open);
      var dismiss = element("button", "btn btn-secondary", "Throw it away");
      dismiss.type = "button";
      dismiss.addEventListener("click", function () {
        store(load().filter(function (e) {
          return e.record_id !== entry.record_id;
        }));
        render();
      });
      actions.appendChild(dismiss);
      refused.appendChild(actions);
      box.appendChild(refused);
    });
    box.hidden = !box.firstChild;
  }

  // ── Sending ─────────────────────────────────────────────────────────────

  function forgetDraft(key) {
    if (!key) return;
    if (form && form.dataset.draft === key && window.ttDraft && window.ttDraft.forget) {
      window.ttDraft.forget();
    } else {
      try {
        window.localStorage.removeItem(key);
      } catch (e) {}
    }
  }

  // What became of one entry, onto what is kept now (which may have gained
  // an entry while this one was on its way).
  function settle(entry, outcome) {
    var now = new Date().toISOString();
    var kept = [];
    load().forEach(function (e) {
      if (e.record_id !== entry.record_id) return kept.push(e);
      e.attempts = (e.attempts || 0) + 1;
      e.tried_at = now;
      if (outcome === "recorded") {
        forgetDraft(e.draft);
        delivered.push(e);
        return;
      }
      if (outcome === "refused") e.refused = NOT_TAKEN;
      kept.push(e);
    });
    store(kept);
  }

  // "recorded", "refused", "signin", or "later" when nothing answered.
  function classify(response) {
    var url = new URL(response.url, window.location.href);
    if (response.redirected && url.pathname === "/sign-in") return "signin";
    if (response.status >= 500) return "later";
    if (response.redirected && response.ok && url.pathname === "/submission" && url.searchParams.has("saved")) {
      return "recorded";
    }
    return "refused";
  }

  function send(entry) {
    return fetch(entry.action, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: entry.body,
      credentials: "same-origin",
      redirect: "follow",
      cache: "no-store",
    }).then(classify, function () {
      return "later";
    });
  }

  var flushing = null;
  function flush() {
    if (flushing) return flushing;
    var batch = waiting(load());
    if (!batch.length) return Promise.resolve();

    if (window.ttLink) window.ttLink.sending(true);
    why = null;
    // One at a time, oldest first, stopping at the first that gets no answer:
    // the rest would not get one either.
    var turn = Promise.resolve(true);
    batch.forEach(function (entry) {
      turn = turn.then(function (go) {
        if (!go) return false;
        return send(entry).then(function (outcome) {
          if (outcome === "later") {
            if (window.ttLink) window.ttLink.check();
            return false;
          }
          if (outcome === "signin") {
            why = "signin";
            return false;
          }
          settle(entry, outcome);
          return true;
        });
      });
    });
    flushing = turn
      .catch(function () {})
      .then(function () {
        flushing = null;
        if (window.ttLink) window.ttLink.sending(false);
        render();
      });
    return flushing;
  }

  // ── Holding the form ────────────────────────────────────────────────────

  function entryOf(body) {
    var now = new Date().toISOString();
    return {
      record_id: form.elements.record_id.value,
      action: form.getAttribute("action"),
      body: body,
      match_key: form.elements.match.value,
      team_number: Number(form.elements.team.value),
      queued_at: now,
      attempts: 0,
      tried_at: null,
      refused: null,
      draft: form.dataset.draft || null,
    };
  }

  function hold(entry, reason) {
    // The same form saved twice is one entry, the newer answers.
    var list = load().filter(function (e) {
      return e.record_id !== entry.record_id;
    });
    list.push(entry);
    noRoom = !store(list);
    why = reason || null;
    delivered = delivered.filter(function (e) {
      return e.record_id !== entry.record_id;
    });
    render();
    if (box && !box.hidden) box.scrollIntoView({ block: "start" });
    if (window.ttLink) window.ttLink.check();
  }

  if (form) {
    var posting = false;
    form.addEventListener("submit", function (event) {
      if (event.defaultPrevented) return;
      event.preventDefault();
      if (posting) return;
      posting = true;
      var body = new URLSearchParams(new FormData(form)).toString();
      var entry = entryOf(body);
      var abort = window.AbortController ? new AbortController() : null;
      var giveUp = setTimeout(function () {
        if (abort) abort.abort();
      }, SAVE_TIMEOUT_MS);
      if (window.ttLink) window.ttLink.sending(true);
      var away = false;
      fetch(form.action, {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: body,
        credentials: "same-origin",
        redirect: "follow",
        signal: abort && abort.signal,
      })
        .then(
          function (response) {
            var path = new URL(response.url, window.location.href).pathname;
            if (response.redirected && path === "/sign-in") return hold(entry, "signin");
            if (response.status >= 502 && response.status <= 504) return hold(entry);
            away = true;
            // Saved: nothing held for this robot in this match is waiting any
            // more, whether this form or an earlier try the server refused.
            if (response.redirected && response.ok) {
              store(load().filter(function (e) {
                return e.record_id !== entry.record_id &&
                  !(e.match_key === entry.match_key && e.team_number === entry.team_number);
              }));
              return window.location.assign(response.url);
            }
            // The server's own answer, most likely the form with what is
            // wrong with it: post it the ordinary way to show it.
            HTMLFormElement.prototype.submit.call(form);
          },
          function () {
            hold(entry);
          }
        )
        .then(function () {
          clearTimeout(giveUp);
          if (away) return;
          posting = false;
          if (window.ttLink) window.ttLink.sending(false);
        });
    });
  }

  // ── When to send ────────────────────────────────────────────────────────

  window.ttOutbox = { entries: load, flush: flush };

  render();
  flush();
  window.addEventListener("online", flush);
  document.addEventListener("tt:reachable", flush);
  document.addEventListener("visibilitychange", function () {
    if (!document.hidden) flush();
  });
  // Send what is held before the page reloads into a new build.
  document.addEventListener("tt:before-update", function (event) {
    if (event.detail && event.detail.waitFor) event.detail.waitFor.push(flush());
  });
  setInterval(function () {
    if (!document.hidden && waiting(load()).length) flush();
  }, RETRY_MS);
})();
