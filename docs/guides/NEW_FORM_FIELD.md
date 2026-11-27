# Add or change one form field after the season has started

The scouting form comes from the **season file**,
`crates/tt-rules/seasons/season.json` (see [NEW_SEASON.md](NEW_SEASON.md) for
what is in it). Scouts have already saved forms. This guide is about changing
the file without spoiling those. Never edit `seasons/fixture.json`: it is the
tests' frozen copy, not the form the app runs.

## Prompt to give your AI assistant

```
I want to change the scouting form: ____ (say what to add or change, and why).
Follow docs/guides/NEW_FORM_FIELD.md with me. I am not a programmer: explain
in plain words. Before you edit anything, tell me which row of the table in
that guide my change is, whether it needs a new version, and what happens to
the forms already saved. Then change crates/tt-rules/seasons/season.json, run
cargo run -- check-season and ./check.sh, and start the fake-data server so
I can try it. Tell me what you tested and what you did not.
```

## First: is it really a form change?

| You want to | Do this instead |
| --- | --- |
| Make something worth more or fewer points | The lead scout changes it on the **Point values** page (Lead Scout, Point values). No file change, no rebuild, takes effect at once. |
| Fix a typo in a label or hint | A form change, but the safest kind (row 1 below). |

## What each change does to forms already saved

| # | Change | New `version`? | What happens to saved forms |
| --- | --- | --- | --- |
| 1 | Change a `label` or `help` text | No | Nothing. They show the new words. |
| 2 | Add an option to a `select` | No | Nothing. Old forms just never chose it. |
| 3 | Raise a counter's `max` | No | Nothing. |
| 4 | Add a new field that is **not** required | No | Old forms have no answer for it. Team pages and Graph treat that as "not recorded"; the ranking counts it as 0 points. |
| 5 | Add a new **required** field | Usually yes | Without a new version, old forms count as normal but have no answer. A form held on a Chromebook from before the change is refused when it is resent, and the scout sees **Not saved** with **Open it to fix**. |
| 6 | Remove a field or an option | Yes, if it was scored | Old answers stay stored and still show on the review page. They no longer add points. |
| 7 | Change what a field means (counts something else, different options) | **Yes** | See "What a new version does" below. |
| 8 | Lower a counter's `max`, or make a field required | Think first | Old forms are not checked again. New forms, and forms held on a Chromebook and resent, must follow the new rule. |
| 9 | Make a counter's `points_each` negative, or positive | No | Compare starts treating it as lower-is-better (negative) or higher-is-better. |
| 10 | **Rename a key** (field or option) | **Never do this** | Old answers are stored under the old key and would drop out of every total. Change the `label` instead. |

## What a new version does

Raise `"version"` at the top of the file by one (for example `1` to `2`) when
old and new answers cannot be compared.

- Every saved form keeps the version it was saved with.
- **Rankings, graphs and team pages count only forms on the current version.**
  So after the change they start again from zero for that event. The old forms
  are not deleted. The lead can still read them on the review page.
- A draft (answers kept in the browser before saving) belongs to one version,
  so a half-filled form from the old version does not come back into the new
  one.

Because of this, **do not raise the version in the middle of an event** unless
the lead scout agrees that starting the numbers over is worth it.

## Steps

1. Tell the AI assistant what you want (the prompt above). Agree on the row in
   the table.
2. Ask the lead scout. The lead scout and programming lead approve every
   change to the season file.
3. The assistant edits `crates/tt-rules/seasons/season.json`. Field types and
   rules are in [NEW_SEASON.md](NEW_SEASON.md#2-write-the-season-file).
4. Check it:
   ```sh
   cargo run -- check-season
   ./check.sh
   ```
   The first prints the form in plain words or says what is wrong. The
   second runs every test. No Rust code needs to change for a form change.
5. Try it:
   ```sh
   cargo run -- dev --fresh
   ```
   Open http://localhost:8080, sign in as `scout1@dev.test` (password `dev`),
   save a form with the new field, then sign in as `lead@dev.test` and review
   it. The fake data follows the new form by itself.
6. Put it on the laptop server **at the shop, not at the event**: in the
   checkout on the laptop, `git pull`, then
   `sudo docker compose up -d --build`. See
   [EVENT_SETUP.md](EVENT_SETUP.md#update-the-program).
7. Reprint the paper sheets (**Help, The paper scouting sheet**) so they
   match.

## Never

- Never rename or reuse a key.
- Never edit the season file on the event laptop during an event.
- Never edit `seasons/fixture.json` to make a test pass.
- Never delete saved observations to "clean up" after a change. Ask first.
