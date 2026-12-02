// The wide-screen sidebar: icons and names, or icons only. The
// [data-sidebar-toggle] button switches it, and this device remembers it.
// Loaded in <head> without defer, like theme.js, so the page is drawn at
// the right width from its first frame. site.css shows the button only once
// <html> has data-sidebar, so without this script the sidebar keeps its
// names and there is no button that does nothing.
(function () {
  "use strict";

  var KEY = "tt-sidebar";
  var root = document.documentElement;

  function chosen() {
    try {
      return localStorage.getItem(KEY) === "icons" ? "icons" : "full";
    } catch (e) {
      return "full";
    }
  }

  function apply(state) {
    root.setAttribute("data-sidebar", state);
    var buttons = document.querySelectorAll("[data-sidebar-toggle]");
    for (var i = 0; i < buttons.length; i++) {
      buttons[i].setAttribute("aria-pressed", state === "icons" ? "true" : "false");
    }
  }

  var current = chosen();
  apply(current);
  document.addEventListener("DOMContentLoaded", function () { apply(current); });

  document.addEventListener("click", function (e) {
    var button = e.target.closest && e.target.closest("[data-sidebar-toggle]");
    if (!button) return;
    current = current === "icons" ? "full" : "icons";
    try { localStorage.setItem(KEY, current); } catch (err) { /* this page only */ }
    apply(current);
  });
})();
