# A new FRC season (January)

Every January FIRST announces a new game at **Kickoff**. The scouting form has
to change to match it. In TealTeam the form is one **season file**:
`crates/tt-rules/seasons/season.json`, a text file in a format called JSON
that lists what scouts record. You do not write code for a new season. You
change this file.

The same file decides three things: the fields on the scouting form, the
checks on what a scout submits, and the points used to rank teams. The paper
scouting sheet (`/paper`) is made from it too.

## Prompt to give your AI assistant

Copy this, fill in the two blanks, and paste it into Claude Code at the root of
the TealTeam folder:

```
It is a new FRC season. The game is called ____ and the year is ____.
Follow docs/guides/NEW_SEASON.md with me, step by step. I am not a
programmer: explain each step in plain words and ask me before you change
anything. Start by helping me make the list of what our scouts should
record, using the game manual I will paste or attach. Then rewrite
crates/tt-rules/seasons/season.json, run cargo run -- check-season and
./check.sh, and start the fake-data server so I can try the form. Do not
edit seasons/fixture.json or any Rust code. Tell me what you tested and
what you did not.
```

## Steps

### 1. Decide what to record, with the lead scout

Do this in the week after Kickoff. The lead scout and the programming lead
approve the file together.

1. Read the game manual's scoring section. Make a table: every way a robot
   scores points, in autonomous (the first seconds, the robot drives itself),
   teleop (drivers control it) and endgame.
2. For each row, decide: can a scout in the stands see it reliably? If not,
   leave it out. Fewer fields means better data.
3. Add what the numbers miss: defense, driver skill, breakdowns, penalties,
   notes.
4. Put them in the order things happen in a match. That is the order on the
   form.
5. Give each thing a point value. Use the game manual's points for scoring
   actions. For judgment fields (defense, driver skill) pick values you agree
   on. The lead scout can change any point value later on the **Point
   values** page (Lead Scout, Point values) without touching the file.

### 2. Write the season file

Change `crates/tt-rules/seasons/season.json`. There is only ever one season
file; last year's form stays in git history.

**Do not touch `crates/tt-rules/seasons/fixture.json`.** It is a frozen copy
of the 2026 form that the tests are written against, so that a new game can
never break them.

The top of the file looks like this:

```json
{
  "season": 2027,
  "version": 1,
  "name": "The game's name",
  "sections": [ ... ]
}
```

- `season`: the year.
- `version`: start at `1` for a new season.
- `name`: the game's name, shown in the app.
- `sections`: groups of fields shown together, each with a `key` (a short
  name with no spaces, like `auto`), a `label` (what people see) and its
  `fields`.

Every field has a `key` (lowercase, words joined by `_`, like `auto_scored`),
a `label`, and a `type`. It may have `help` (a hint shown under it) and
`"required": true` (the form cannot be saved without it).

**Field types**

| `type` | What the scout sees | Extra settings | Points |
| --- | --- | --- | --- |
| `select` | Pick one of a list | `options`: each has `key`, `label`, `points` | The chosen option's `points` |
| `counter` | A number with big − and + buttons | `min` (default 0), `max` (must be more than `min`) | `points_each` times the count |
| `toggle` | A yes/no tick box | none | `points` when ticked (can be negative) |
| `text` | A box to type notes | `max_len` (default 2000 characters) | Never scored |

A counter with **negative** `points_each` (fouls, penalties) is treated as
"lower is better" on the Compare page.

Example of each:

```json
{ "key": "endgame", "label": "Endgame", "type": "select",
  "options": [
    { "key": "none", "label": "Nothing", "points": 0 },
    { "key": "park", "label": "Parked",  "points": 2 } ] },
{ "key": "auto_scored", "label": "Pieces scored in auto", "type": "counter",
  "min": 0, "max": 20, "points_each": 4 },
{ "key": "broke_down", "label": "Broke down or tipped", "type": "toggle", "points": -5 },
{ "key": "notes", "label": "Anything the numbers miss", "type": "text", "max_len": 2000 }
```

Rules the file must follow (the check refuses it otherwise):

- every section key and every field key is different from every other, across
  the whole file;
- a `select` has at least one option, and its option keys are all different;
- a counter's `max` is more than its `min`;
- there is at least one section with at least one field.

A `"_comment"` key at the top of the file is ignored, so you can leave notes
there (the current file does).

### 3. Check it

```sh
cargo run -- check-season
```

This reads the season file built into the program and prints the form in
plain words, or says what is wrong and where. To check a file somewhere else
before copying it in: `cargo run -- check-season path/to/file.json`.

Then run every check:

```sh
./check.sh
```

The tests, the fake-data server, the load test and the access checks do not
name any field, so a correct new season file needs no Rust change. If
`./check.sh` fails after a season change, the season file is the first
suspect.

### 4. Try it on fake data

```sh
cargo run -- dev --fresh
```

The fake data is made for whatever the new form asks. Open
http://localhost:8080, sign in as `scout1@dev.test` with password `dev`, and
open **Scout**. Fill in a form the way a scout would. Then sign in as
`lead@dev.test` and review it. Check:

- [ ] every field is there, in match order, with clear labels;
- [ ] the form fits a Chromebook screen (1366 × 768) without much scrolling;
- [ ] Save works with one press;
- [ ] the team page, Rankings, Graph and Compare show the new fields;
- [ ] **Help, The paper scouting sheet** prints well on one page.

Show it to the lead scout. Change the file until you both approve it.

Two browser tests, `crates/tt-web/tests/browser/graph.mjs` and
`update-banner.mjs`, are run by hand and are written against the 2026 form.
They are not part of `./check.sh`; ignore them unless you are working on
Graph or the update banner.

### 5. Put it on the event laptop

Also set `FIRST_SEASON=<year>` in the laptop's `docker.env`, so the FIRST
sync asks for the right year. Then, on the laptop, in the checkout:

```sh
git pull
sudo docker compose up -d --build
sudo docker compose exec tealteam tt-web check-season
```

The last line shows the form the server is now running. Do this at the shop,
never at an event. Then print a new stack of paper sheets.

## What must NOT change once the season has started

Once scouts have saved real forms, the stored answers only make sense
against the file they were saved with.

- **Never rename a field key or an option key.** Old answers are stored under
  the old key. Change the `label` instead; the key never shows.
- **Never reuse a key for something different.**
- **Changing `version` hides earlier forms from rankings, graphs and team
  pages.** Those only count forms saved on the current version, so that
  answers meaning different things are never averaged together. The forms are
  not deleted; the review page still shows them.
- **Do not change the file during an event.** Change it at the shop, test it,
  and put it on the laptop before the event.

## How versions work

- Every saved form stores the file's `version` beside its answers.
- Raise `version` by one only when old and new answers can no longer be
  compared: a field's meaning changed, a counter now counts something else, a
  scoring field was removed. Remember that this resets rankings and graphs.
- Changes that do **not** need a new version: a label or help text, a new
  option on a select, a higher counter `max`, a new optional field. Point
  values never need one; the lead scout changes those on the Point values
  page.

For one field mid-season, see [NEW_FORM_FIELD.md](NEW_FORM_FIELD.md).
