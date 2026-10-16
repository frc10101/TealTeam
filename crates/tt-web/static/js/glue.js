// The client half of the three Unpoly contracts (U8).
//
// Each one is a server-side convention plus a few lines here. Nothing in this
// file knows about a page, a season, or a field -- it wires up attributes and
// gets out of the way, which is what lets the server keep rendering HTML.
//
// If Unpoly failed to load, this file does nothing at all and every affected
// control falls back to the plain form it is already inside (U9). That is not a
// theoretical case: on an event LAN, a tablet that missed one asset stays that
// way until somebody notices.

(function () {
  "use strict";

  if (typeof up === "undefined") {
    // No Unpoly. Leave the no-JavaScript submit buttons visible and stop.
    return;
  }

  // ── tt:navigate ───────────────────────────────────────────────────────────
  //
  // The server answers "go here" rather than rendering a destination it would
  // otherwise have to know how to build. The event switcher is the reason this
  // exists: one endpoint changes the event from any page in the app.
  up.on("tt:navigate", function (event) {
    if (event.url) {
      up.navigate({ url: event.url });
    }
  });

  // ── [tt-src] polling regions ──────────────────────────────────────────────
  //
  // An element names where to refresh itself from and how often. Only that
  // element is replaced; the rest of the page, including anything half typed
  // into a form, is untouched.
  var timers = new WeakMap();

  function startPolling(element) {
    if (timers.has(element)) return;

    var url = element.getAttribute("tt-src");
    var seconds = parseInt(element.getAttribute("tt-poll-interval"), 10);
    if (!url || !(seconds > 0)) return;

    var target = element.id ? "#" + element.id : element.tagName.toLowerCase();
    var timer = setInterval(function () {
      // Refreshing a hidden tab wastes the Pi's battery and the LAN's airtime.
      if (document.hidden) return;
      up.render({ url: url, target: target, cache: false, failOpen: false }).catch(
        function () {
          // A missed refresh is not worth an error to the person scouting; the
          // next tick tries again.
        },
      );
    }, seconds * 1000);

    timers.set(element, timer);
  }

  function scan(root) {
    (root || document).querySelectorAll("[tt-src]").forEach(startPolling);
  }

  // ── [tt-change] select-driven render ──────────────────────────────────────
  //
  // Changing a select re-renders one target. `tt-change` names the target (or
  // "self" for the control's own form); `tt-change-url` optionally overrides
  // where to fetch from, so a picker can hit a fragment endpoint rather than
  // reloading the whole page it lives on.
  up.on("change", "[tt-change] select, select[tt-change]", function (event, select) {
    var host = select.closest("[tt-change]") || select;
    var target = host.getAttribute("tt-change");
    var form = select.form;
    if (!form) return;

    if (target === "self") {
      up.submit(form);
      return;
    }

    var url = host.getAttribute("tt-change-url") || form.getAttribute("action");
    var query = new URLSearchParams(new FormData(form)).toString();
    up.render({
      url: url + (query ? "?" + query : ""),
      target: target,
      cache: false,
    }).catch(function () {
      // Fall back to the ordinary form submission rather than leaving the
      // person with a select that appears to do nothing.
      form.submit();
    });
  });

  // ── Progressive enhancement ───────────────────────────────────────────────
  //
  // Controls marked `tt-enhanced-hide` are the no-JavaScript path: a visible
  // submit button beside a select that would otherwise need a change handler.
  // They are hidden only once this file is known to be running, so the fallback
  // is the default and the enhancement is the exception.
  function hideFallbacks(root) {
    (root || document).querySelectorAll("[tt-enhanced-hide]").forEach(function (el) {
      el.hidden = true;
    });
  }

  function enhance(root) {
    scan(root);
    hideFallbacks(root);
  }

  up.on("up:fragment:inserted", function (_event, fragment) {
    enhance(fragment);
  });

  document.addEventListener("DOMContentLoaded", function () {
    enhance(document);
  });
})();
