// Compare teams: a changed choice shows its comparison at once, with no Show
// button, and + Add team's search narrows its list as you type.
//
// From the server, the form is a GET form: every change is an ordinary
// navigation to a URL that can be bookmarked or sent, and the server works
// the comparison out. Without this script the Show button submits, and the
// whole list is there to pick from.
//
// From a device's saved copy (the table has data-carry) there is no server
// to ask. That page carries every team at the event, each number as data on
// its cell, and this script shows the chosen teams and works out what
// depends on which are shown: the best in each row, the box plots' shared
// scale, and the leads against the reference. The rules are the server's
// (tt-web/src/compare.rs, view_row; tt-model/src/compare.rs, Row::best) and
// tests/browser/compare-saved.mjs holds this to the server's own page.
(function () {
  "use strict";

  var form = document.getElementById("compare-form");
  if (!form) return;
  var status = document.getElementById("compare-status");
  var show = form.querySelector("[data-compare-show]");
  if (show) show.hidden = true;

  var table = document.getElementById("compare-table");
  // Set at the end, once the Add list it redraws is known.
  var carried = null;
  var items = [];

  form.addEventListener("change", function (e) {
    if (e.target.tagName !== "SELECT") return;
    // The reference is this page's to work out; another window of matches is
    // another saved page, asked for with the teams as they stand.
    if (carried && e.target.name === "ref") return carried.setReference(e.target.value);
    if (carried) carried.sync();
    if (status) status.textContent = "Updating…";
    form.submit();
  });

  var add = document.getElementById("compare-add");
  var search = document.getElementById("compare-search");
  if (add) items = Array.prototype.slice.call(add.querySelectorAll("li[data-search]"));
  if (table && table.hasAttribute("data-carry")) carried = carry(table);
  if (!add || !search) return;
  var none = document.getElementById("compare-none");

  function visible() { return items.filter(function (li) { return !li.hidden; }); }

  // By number or name, anywhere in either: "16" finds 1678 and 3161.
  search.addEventListener("input", function () {
    var q = search.value.trim().toLowerCase();
    items.forEach(function (li) {
      // One already in the comparison (a carried page) stays out of the list.
      li.hidden = li.dataset.chosen === "1" || (q !== "" && li.getAttribute("data-search").indexOf(q) < 0);
    });
    none.hidden = visible().length > 0;
  });

  // Enter adds the top match, rather than submitting the form unchanged.
  search.addEventListener("keydown", function (e) {
    if (e.key !== "Enter") return;
    e.preventDefault();
    var first = visible()[0];
    if (first) first.querySelector("button").click();
  });

  add.addEventListener("toggle", function () {
    if (add.open) search.focus();
  });

  // ── A carried page: every team is in the table; show the chosen ones ────

  function carry(table) {
    var MAX = Number(table.dataset.max) || 6;
    var ours = table.dataset.ours || "";
    var heads = Array.prototype.slice.call(table.querySelectorAll("thead th[data-team]"));
    var all = heads.map(function (th) { return th.dataset.team; });
    var rows = Array.prototype.slice.call(table.querySelectorAll("tbody tr[data-better]"));
    var refSelect = document.getElementById("compare-ref");
    var hint = form.querySelector(".compare-options + .hint");
    // "Graph these", by its id: the nav's Graph link also starts /graph?.
    var graph = document.getElementById("compare-graph");

    var params = new URLSearchParams(window.location.search);
    var asked = params.getAll("team").filter(function (t) { return all.indexOf(t) >= 0; });
    var teams = asked.length
      ? asked.filter(function (t, i) { return asked.indexOf(t) === i; }).slice(0, MAX)
      : heads.filter(function (th) { return th.hasAttribute("data-shown"); }).map(function (th) { return th.dataset.team; });
    // `ref=` (Nobody) is a choice too; only no `ref` at all means ours.
    var reference = params.has("ref") ? params.get("ref") : ours;

    // `8`, `8.3`: one decimal, none when it is a whole number.
    function number(v) {
      var rounded = Math.round(v * 10) / 10;
      return rounded % 1 === 0 ? rounded.toFixed(0) : rounded.toFixed(1);
    }
    function value(td) {
      return td.dataset.v === "" || td.dataset.v === undefined ? null : Number(td.dataset.v);
    }

    function draw() {
      var ref = teams.indexOf(reference) >= 0 ? reference : "";
      var shown = all.map(function (t) { return teams.indexOf(t) >= 0; });

      heads.forEach(function (th, i) {
        th.hidden = !shown[i];
        th.dataset.slot = shown[i] ? String(teams.indexOf(all[i]) + 1) : "";
        th.classList.toggle("reference", all[i] === ref);
        var badge = th.querySelector(".badge-teal");
        if (all[i] === ref && !badge) {
          badge = document.createElement("span");
          badge.className = "badge badge-teal";
          badge.textContent = "reference";
          th.querySelector(".cmp-matches").appendChild(document.createTextNode(" "));
          th.querySelector(".cmp-matches").appendChild(badge);
        } else if (all[i] !== ref && badge) {
          badge.remove();
        }
      });

      rows.forEach(function (tr) {
        var cells = Array.prototype.slice.call(tr.querySelectorAll("td"));
        var better = tr.dataset.better;
        var present = [];
        var lo = Infinity;
        var hi = -Infinity;
        cells.forEach(function (td, i) {
          td.hidden = !shown[i];
          if (!shown[i]) return;
          var v = value(td);
          if (v !== null) present.push(v);
          if (td.dataset.box) {
            var box = td.dataset.box.split(",").map(Number);
            lo = Math.min(lo, box[0]);
            hi = Math.max(hi, box[4]);
          }
        });
        // The best: none when fewer than two teams have a value or all are
        // equal, every one tied for best otherwise.
        var best = null;
        if (better !== "neither" && present.length >= 2 &&
            Math.max.apply(null, present) - Math.min.apply(null, present) > 1e-9) {
          best = better === "lower" ? Math.min.apply(null, present) : Math.max.apply(null, present);
        }
        var refCell = ref ? cells[all.indexOf(ref)] : null;
        var refValue = refCell ? value(refCell) : null;

        cells.forEach(function (td, i) {
          if (!shown[i]) return;
          var v = value(td);
          td.classList.toggle("cmp-best", best !== null && v !== null && Math.abs(v - best) < 1e-9);

          // One scale for the row, so the boxes line up across the teams shown.
          var svg = td.querySelector("svg.cmp-box");
          if (svg) {
            var drawn = td.dataset.box && hi > lo;
            svg.style.display = drawn ? "" : "none";
            if (drawn) {
              var at = td.dataset.box.split(",").map(function (raw) {
                return Math.round((Number(raw) - lo) / (hi - lo) * 1000) / 10;
              });
              var whisker = svg.querySelector(".whisker");
              whisker.setAttribute("x1", at[0]);
              whisker.setAttribute("x2", at[4]);
              var rect = svg.querySelector(".box");
              rect.setAttribute("x", at[1]);
              rect.setAttribute("width", Math.max(at[3] - at[1], 0.8));
              var median = svg.querySelector(".median");
              median.setAttribute("x1", at[2]);
              median.setAttribute("x2", at[2]);
            }
          }

          // Against the reference: how far ahead or behind, and which it is.
          var delta = td.querySelector(".cmp-delta");
          if (refValue === null || v === null || all[i] === ref) {
            if (delta) delta.remove();
            return;
          }
          if (!delta) {
            delta = document.createElement("span");
            td.querySelector(".cmp-main").insertAdjacentElement("afterend", delta);
            td.insertBefore(document.createTextNode("\n"), delta);
          }
          var rate = td.hasAttribute("data-rate");
          var d = rate ? (v - refValue) * 100 : v - refValue;
          delta.className = "cmp-delta";
          if (Math.abs(d) < 0.05) {
            delta.textContent = "same";
          } else {
            // Percentage points, not "pts", which reads as game points.
            delta.textContent = (d > 0 ? "+" : "\u2212") + number(Math.abs(d)) + (rate ? " pp" : "");
            var ahead = better === "higher" ? d > 0 : better === "lower" ? d < 0 : null;
            if (ahead !== null) delta.classList.add(ahead ? "ahead" : "behind");
          }
        });
      });

      // A row none of the teams shown has anything in is left out, and a
      // group with no rows left goes with it, as on the server's page.
      Array.prototype.slice.call(table.querySelectorAll("tbody")).forEach(function (body) {
        var any = false;
        Array.prototype.slice.call(body.querySelectorAll("tr[data-better]")).forEach(function (tr) {
          var filled = Array.prototype.slice.call(tr.querySelectorAll("td")).some(function (td) {
            return !td.hidden && td.querySelector(".cmp-main").textContent.trim() !== "\u2014";
          });
          tr.hidden = !filled;
          if (filled) any = true;
        });
        body.hidden = !any;
      });
      Array.prototype.slice.call(table.querySelectorAll("tr.cmp-group th")).forEach(function (th) {
        th.colSpan = teams.length + 1;
      });

      // The form, the Add list, and the address, as the teams now stand.
      form.querySelectorAll('input[type=hidden][name="team"]').forEach(function (el) { el.remove(); });
      teams.forEach(function (t) {
        var input = document.createElement("input");
        input.type = "hidden";
        input.name = "team";
        input.value = t;
        form.insertBefore(input, form.firstChild);
      });
      items.forEach(function (li) {
        var chosen = teams.indexOf(li.querySelector("button").value) >= 0;
        li.dataset.chosen = chosen ? "1" : "";
        li.hidden = chosen;
      });
      if (refSelect) {
        refSelect.textContent = "";
        [""].concat(teams).forEach(function (t) {
          var option = document.createElement("option");
          option.value = t;
          option.textContent = t || "Nobody";
          option.selected = t === ref;
          refSelect.appendChild(option);
        });
      }
      if (hint) hint.textContent = hint.textContent.replace(/^\s*\d+ of \d+ teams\./, teams.length + " of " + MAX + " teams.");
      if (graph) {
        var event = params.get("event") || "";
        graph.href = "/graph?event=" + encodeURIComponent(event) + "&chosen=1" +
          teams.map(function (t) { return "&team=" + t; }).join("") + "&metric=points";
      }
      var next = new URLSearchParams();
      if (params.get("event")) next.set("event", params.get("event"));
      next.set("chosen", "1");
      teams.forEach(function (t) { next.append("team", t); });
      if (params.get("last")) next.set("last", params.get("last"));
      if (params.has("ref") || reference !== ours) next.set("ref", reference);
      history.replaceState(null, "", window.location.pathname + "?" + next.toString());
    }

    // A full comparison makes room by dropping its last team, never ours or
    // the reference.
    function addTeam(team) {
      if (teams.indexOf(team) >= 0 || all.indexOf(team) < 0) return;
      if (teams.length >= MAX) {
        var out = -1;
        for (var i = teams.length - 1; i >= 0; i--) {
          if (teams[i] !== ours && teams[i] !== reference) { out = i; break; }
        }
        if (out < 0) {
          if (status) status.textContent = MAX + " teams fit side by side, and none could make room. Take one out first.";
          return;
        }
        if (status) status.textContent = MAX + " teams fit side by side, so " + teams[out] + " made room for " + team + ".";
        teams.splice(out, 1);
      } else if (status) {
        status.textContent = "";
      }
      teams.push(team);
      draw();
    }

    // Adding and removing are this page's, not a request.
    table.addEventListener("click", function (e) {
      var remove = e.target.closest ? e.target.closest("a.cmp-remove") : null;
      if (!remove) return;
      e.preventDefault();
      var team = remove.closest("th").dataset.team;
      teams = teams.filter(function (t) { return t !== team; });
      if (status) status.textContent = "";
      draw();
    });
    form.addEventListener("submit", function (e) {
      var by = e.submitter;
      if (!by || by.name !== "add") return;
      e.preventDefault();
      addTeam(by.value);
      var search = document.getElementById("compare-search");
      if (search) {
        search.value = "";
        search.dispatchEvent(new Event("input"));
      }
    });

    draw();
    return {
      setReference: function (team) {
        reference = team;
        params.set("ref", team);
        draw();
      },
      sync: draw,
    };
  }
})();
