// Which nav link is this page's: it gets aria-current, which the tab bar
// and the sidebar show as the lit link. The link whose address matches the
// most of this page's address wins, a whole part at a time, so only one is
// ever lit: /admin/users lights Accounts (not Database too),
// /lead-scout/rankings lights Lead Scout, /submission/mine lights Scout.
// Home (/) is lit only on /. A page with no link of its own (Compare, the
// paper sheet, a form shown again at its /api/ address) lights nothing,
// which is harmless. Without this script no link is lit.
(function () {
  "use strict";

  // How much of this page's path the link's path covers: its length, or
  // -1 if it does not cover it. "/teams" covers "/teams" and "/teams/…",
  // never "/teamsx"; "/" covers only "/".
  function cover(linkPath, here) {
    if (linkPath === here) return linkPath.length;
    if (linkPath !== "/" && here.indexOf(linkPath + "/") === 0) return linkPath.length;
    return -1;
  }

  var here = location.pathname;
  var best = null;
  var bestLength = -1;
  document.querySelectorAll(".nav-links a").forEach(function (link) {
    var length = cover(link.pathname, here);
    if (length > bestLength) {
      best = link;
      bestLength = length;
    }
  });
  if (best) best.setAttribute("aria-current", "page");
})();
