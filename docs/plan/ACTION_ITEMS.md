# TealTeam: open work

*Only what is still to do. Finished work and the reasons behind it are in
[SIMPLIFY_PLAN.md](SIMPLIFY_PLAN.md) (its Results section) and
[../legacy/ACTION_ITEMS_HISTORY.md](../legacy/ACTION_ITEMS_HISTORY.md) (the
full list up to 2026-11-09). When something here is done, delete its line and
say what was done in the commit message.*

## 1. Before the first event (in this order)

1. **Build and rehearse on the real event laptop.** The Docker setup has not
   been built since it was brought to this code, and nothing has been tried
   on the real laptop, Chromebooks or phones. Do a full rehearsal at the shop
   with [../guides/EVENT_SETUP.md](../guides/EVENT_SETUP.md): build the
   images, bring up the event network, put real Chromebooks on the switch,
   save forms, pull the server's cable to see a form held and then sent,
   back up to a USB stick and run the restore drill. Fix the guide and
   [../event/DOCKER.md](../event/DOCKER.md) wherever they are wrong, and
   update the "Not tried yet" boxes in both.
2. **Hardware check: phones and certificates.** One iPhone and one Android
   phone on USB Ethernet adapters, on the switch with the laptop server and no
   internet on that cable. Do they open the app, keep their saved pages, and
   show them away from the server? And on a real Chromebook: does trusting the
   server's certificate give the padlock? If a phone refuses a wired network
   with no internet, the way phones get their copy has to be rethought.
3. **Finalise the 2026 season form with the lead scout.**
   `crates/tt-model/seasons/season.json` is still a generic placeholder (auto
   and teleop counts, an endgame choice). Fit it to the game's real scoring
   and get the lead scout's approval. While there: the `no_show` field says
   "Tick this and skip the rest", but `starting_position` is required, so a
   no-show still needs a position. Either drop `required` from
   `starting_position` or change the hint. How:
   [../guides/NEW_SEASON.md](../guides/NEW_SEASON.md).
4. **Decide where the off-site backup copy goes**: whose laptop or stick
   gets a copy after each event, and who checks it happened. The server's
   `tt-web backup` message and `.env.example` call this "open decision 6".

## 2. The maintainer's decisions

1. **Merge `simplify` into `main`**, then delete the old branches (`rebuild`,
   the FTC branches) once nothing on them is wanted. This is the last
   unticked code step of the simplify plan (step 10).
2. **Try the release workflow.** Push a `v*` tag and check that
   `.github/workflows/release.yml` attaches a Linux `tt-web` to the GitHub
   release. It has never run.

## 3. Small leftovers (harmless)

From the end of [SIMPLIFY_PLAN.md](SIMPLIFY_PLAN.md)'s Results:

- `tt_model::link` has an unused "needs review" state.
- `site.css` has styles for the removed scanner and QR codes.
- Some code comments cite removed features by their old IDs, or point at
  documents that have moved (for example `crates/tt-web/src/tls.rs` names
  `docs/event/HTTPS_SETUP.md`, now in `docs/legacy/pi/`).
- `GET /api/sync/pull` (the change feed a removed browser database read) is
  still served; the load test and the access checks use it.
- The fake-data server's user list (`crates/tt-web/src/dev/mod.rs`) still
  describes two scouts as having "a refused entry waiting", from the removed
  refused queue.
- `graph.mjs` and `update-banner.mjs` are run by hand and are written against
  the 2026 form.

## 4. Not planned

Recorded so nobody rebuilds them by accident. Ask the maintainer before
starting any of these.

| Idea | Status |
| --- | --- |
| Scouting assistant (ask questions of the data) | Never built here. Design kept in [../legacy/SCOUTING_ASSISTANT.md](../legacy/SCOUTING_ASSISTANT.md) |
| Spreadsheet export of observations | Not built. The admin database viewer is the only way out today |
| More Graph and Compare ideas | Listed in [../design/DATA_REVIEW.md](../design/DATA_REVIEW.md), section 4 |
| Match predictions on the drive coach page | Dropped by the user, 2026-10-17 |
| Chat or messaging | Vetoed |
| FTC | Not supported: TealTeam is FRC only |
| Wi-Fi, a hotspot, or any radio link for event data | Forbidden (FRC rule E143 and team policy) |
| Offline scouting, QR handoff, a downloadable page, a browser database, a Raspberry Pi server | Removed by the simplify plan |
