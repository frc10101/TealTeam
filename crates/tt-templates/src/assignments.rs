//! The lead scout's assignment page (L1-L6): the grid of who watches which
//! robot in each match, and the tools that change it.

use askama::Template;
use tt_model::assignments::{
    self, AssigneeKey, Assignment, Reason, Sighting, SlotState, Suggestion,
};
use tt_model::records::{MatchRecord, Team};

use crate::*;

/// The lead scout's assignment grid: every match, every robot, and who is
/// watching it -- and the tools that change it (L2).
#[derive(Template)]
#[template(path = "pages/assignments.html")]
pub struct AssignmentsPage {
    pub title: String,
    pub nav: Nav,
    /// Empty when no event is selected.
    pub event_name: String,
    /// Why there is no grid, when there is not. Replaces the grid.
    pub unavailable: String,
    pub errors: Vec<String>,
    /// What the change that led here did.
    pub notice: String,
    pub grid: Option<AssignmentGrid>,
    /// One match open for editing (`?edit=`).
    pub editor: Option<MatchEditor>,
    /// Who auto-distribute can hand robots to.
    pub pool: Vec<PoolEntry>,
    pub devices: Vec<DeviceRow>,
    /// How each assignee is doing (L6).
    pub coverage: Vec<TallyRow>,
    /// Robots to move so the rota stays fair (L13).
    pub rotation: Vec<RotationRow>,
    /// The grid's own address, which its live regions refresh from.
    pub live_href: String,
    /// The live stream from now on (S9): `/api/sync/stream?changes=..`.
    /// Empty without storage.
    pub stream_href: String,
}

/// Someone who can be handed a robot, as a form offers them.
#[derive(Debug, Clone)]
pub struct AssigneeChoice {
    pub key: AssigneeKey,
    /// `"Sam"`, or `"Stands Left (tablet)"`.
    pub label: String,
}

/// A checkbox in auto-distribute's "who is scouting" list.
#[derive(Debug, Clone)]
pub struct PoolEntry {
    /// `u:3` or `d:2`.
    pub value: String,
    pub label: String,
    pub by_device: bool,
    pub online: bool,
    /// Ticked when the page opens.
    pub checked: bool,
}

/// A tablet in the list a lead scout names them from.
#[derive(Debug, Clone)]
pub struct DeviceRow {
    pub id: i64,
    /// The stored name, for the rename field. Empty when unnamed.
    pub name: String,
    /// What the grid calls it.
    pub display: String,
    pub online: bool,
    /// `"just now"`, `"2 hours ago"`, or `"never"`.
    pub last_seen: String,
    /// Who was signed in on it last. Empty when nobody was.
    pub last_user: String,
    /// Their id, for signing them out everywhere (T1); 0 when nobody.
    pub last_user_id: i64,
    /// `"clock 3 s behind"`; empty until the tablet has measured (S12).
    pub clock: String,
    /// More than a minute out.
    pub clock_off: bool,
}

/// The six selects for one match (L2).
#[derive(Debug, Clone)]
pub struct MatchEditor {
    pub match_key: String,
    /// `"Q14"`.
    pub label: String,
    pub played: bool,
    pub slots: Vec<EditorSlot>,
    /// The next match, for "Save and edit next". `None` on the last one.
    pub next_label: String,
    pub has_next: bool,
    /// Where Cancel goes: back to this row of the grid.
    pub close_href: String,
}

#[derive(Debug, Clone)]
pub struct EditorSlot {
    pub color: &'static str,
    pub station: String,
    /// Empty where the schedule has no team: nothing to assign.
    pub team: String,
    pub team_name: String,
    /// The select's name: `a.254`.
    pub field: String,
    pub options: Vec<EditorOption>,
}

#[derive(Debug, Clone)]
pub struct EditorOption {
    /// Empty for "Unassigned".
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// The grid page's address, optionally opened on a match's editor.
///
/// Not percent-encoded: event and match keys are TBA keys from the database.
pub fn assignments_href(event_key: &str, edit: Option<&str>) -> String {
    match edit {
        Some(key) => format!("/lead-scout/assignments?event={event_key}&edit={key}#edit"),
        None => format!("/lead-scout/assignments?event={event_key}"),
    }
}

impl MatchEditor {
    /// `chosen` overrides what is stored, team by team: a form coming back
    /// after a refused save shows what was picked, not what was there.
    pub fn new(
        event_key: &str,
        record: &MatchRecord,
        next: Option<&MatchRecord>,
        roster: &[Team],
        assignments: &[Assignment],
        choices: &[AssigneeChoice],
        chosen: Option<&[(i32, Option<AssigneeKey>)]>,
    ) -> Self {
        let side = |color: &'static str, station: &str, teams: &[Option<i32>; 3]| {
            teams
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let current = slot.and_then(|n| match chosen {
                        Some(chosen) => chosen.iter().find(|(t, _)| *t == n).and_then(|c| c.1),
                        None => assignments
                            .iter()
                            .find(|a| a.match_key == record.key && a.team_number == n)
                            .map(|a| a.assignee.key()),
                    });
                    let mut options = vec![EditorOption {
                        value: String::new(),
                        label: "Unassigned".into(),
                        selected: current.is_none(),
                    }];
                    options.extend(choices.iter().map(|c| EditorOption {
                        value: c.key.to_string(),
                        label: c.label.clone(),
                        selected: current == Some(c.key),
                    }));
                    EditorSlot {
                        color,
                        station: format!("{station} {}", i + 1),
                        team: slot.map(|n| n.to_string()).unwrap_or_default(),
                        team_name: slot
                            .and_then(|n| roster.iter().find(|t| t.number == n))
                            .map(|t| t.name.clone())
                            .unwrap_or_default(),
                        field: slot.map(|n| format!("a.{n}")).unwrap_or_default(),
                        options,
                    }
                })
                .collect::<Vec<_>>()
        };
        let mut slots = side("red", "Red", &record.red);
        slots.extend(side("blue", "Blue", &record.blue));

        Self {
            match_key: record.key.clone(),
            label: record.label(),
            played: record.played,
            slots,
            next_label: next.map(|m| m.label()).unwrap_or_default(),
            has_next: next.is_some(),
            close_href: format!("{}#{}", assignments_href(event_key, None), record.key),
        }
    }
}

/// Matches down, the six driver stations across.
///
/// Upcoming matches first, since those are the ones a lead scout can still do
/// something about; played ones follow, folded away.
#[derive(Debug, Clone)]
pub struct AssignmentGrid {
    pub upcoming: Vec<GridRow>,
    pub played: Vec<GridRow>,
    /// Robots in upcoming matches that have an assignee.
    pub assigned: usize,
    /// Robots in upcoming matches. Empty slots are not counted: there is
    /// nobody to watch.
    pub assignable: usize,
    /// Assignments naming a robot no longer in its match, in words.
    pub stale: Vec<String>,
    /// Robots in played matches, and how many of them somebody recorded (L6).
    pub played_robots: usize,
    pub played_recorded: usize,
}

impl AssignmentGrid {
    /// Robots in played matches that nobody recorded.
    pub fn played_unrecorded(&self) -> usize {
        self.played_robots - self.played_recorded
    }
}

#[derive(Debug, Clone)]
pub struct GridRow {
    /// The match key, used as the row's id so a link can land on it.
    pub id: String,
    /// `"Q14"`.
    pub label: String,
    /// Opens this match's editor.
    pub edit_href: String,
    /// Red 1-3, then blue 1-3.
    pub cells: Vec<GridCell>,
}

/// One driver station in one match.
#[derive(Debug, Clone)]
pub struct GridCell {
    /// `"red"` or `"blue"`, for the CSS class.
    pub color: &'static str,
    /// `"Red 1"`.
    pub station: String,
    /// Empty where the schedule has no team yet, as in playoffs before
    /// alliance selection.
    pub team: String,
    /// Empty when the team is not on the event's synced roster. The number is
    /// what a scout needs; the name is a courtesy.
    pub team_name: String,
    /// Empty when nobody is assigned.
    pub assignee: String,
    /// The assignee is a tablet rather than a person.
    pub by_device: bool,
    /// Where the slot stands (L6): a CSS class, and words where there is news.
    pub state: &'static str,
    /// `"Recorded"`, `"Recorded ×2"`, `"Missed"`, `"Not scouted"`, or empty.
    pub state_label: String,
}

impl GridCell {
    /// A robot is here, still to play, and nobody is watching it.
    pub fn is_open(&self) -> bool {
        self.state == "open"
    }
}

/// One line of the coverage table: how an assignee is doing (L6).
#[derive(Debug, Clone)]
pub struct TallyRow {
    pub name: String,
    pub by_device: bool,
    pub online: bool,
    pub recorded: usize,
    pub missed: usize,
    pub to_come: usize,
}

/// A rotation suggestion (L13), in words, with the one-tap form that takes it.
#[derive(Debug, Clone)]
pub struct RotationRow {
    /// Why: "Sam is on 8 matches in a row, Q1 to Q8."
    pub why: String,
    /// What to do: "Give Q7 · 254 to Jo", or, with nobody free, "Nobody is
    /// free to take Q7 · 254".
    pub action: String,
    pub match_key: String,
    /// The editor's field for the robot, `a.<team>`, and who to set it to.
    /// `value` is empty when nobody is free, and there is no button.
    pub field: String,
    pub value: String,
    /// The match's editor, to choose somebody else.
    pub edit_href: String,
}

impl RotationRow {
    pub fn new(event_key: &str, matches: &[MatchRecord], s: &Suggestion) -> Self {
        let label = |key: &str| {
            matches
                .iter()
                .find(|m| m.key == key)
                .map(MatchRecord::label)
                .unwrap_or_else(|| key.to_string())
        };
        let robot = format!("{} · {}", label(&s.match_key), s.team_number);
        let why = match &s.reason {
            Reason::LongRun { first, last, len } => format!(
                "{} is on {len} matches in a row, {} to {}.",
                s.from_name,
                label(first),
                label(last)
            ),
            Reason::Uneven { from_load, to_load } => format!(
                "{} has {from_load} matches at this event; {} has {to_load}.",
                s.from_name,
                s.to.as_ref().map_or("somebody", |(_, name)| name.as_str())
            ),
        };
        let (action, value) = match &s.to {
            Some((key, name)) => (format!("Give {robot} to {name}"), key.to_string()),
            None => (format!("Nobody is free to take {robot}"), String::new()),
        };
        Self {
            why,
            action,
            match_key: s.match_key.clone(),
            field: format!("a.{}", s.team_number),
            value,
            edit_href: assignments_href(event_key, Some(&s.match_key)),
        }
    }
}

fn state_words(state: SlotState) -> (&'static str, String) {
    match state {
        SlotState::Empty => ("empty", String::new()),
        SlotState::Recorded(1) => ("recorded", "Recorded".into()),
        SlotState::Recorded(n) => ("recorded", format!("Recorded ×{n}")),
        SlotState::Missed => ("missed", "Missed".into()),
        SlotState::Unscouted => ("unscouted", "Not scouted".into()),
        SlotState::Assigned => ("assigned", String::new()),
        SlotState::Open => ("open", String::new()),
    }
}

impl AssignmentGrid {
    /// `matches` in playing order. Names come from `roster`, the event's teams.
    pub fn new(
        event_key: &str,
        matches: &[MatchRecord],
        roster: &[Team],
        assignments: &[Assignment],
        sightings: &[Sighting],
    ) -> Self {
        let name_of = |number: i32| {
            roster
                .iter()
                .find(|t| t.number == number)
                .map(|t| t.name.clone())
                .unwrap_or_default()
        };
        let assignee_of = |match_key: &str, number: i32| {
            assignments
                .iter()
                .find(|a| a.match_key == match_key && a.team_number == number)
                .map(|a| &a.assignee)
        };

        let row = |m: &MatchRecord| {
            let side = |color: &'static str, station: &str, teams: &[Option<i32>; 3]| {
                teams
                    .iter()
                    .enumerate()
                    .map(|(i, slot)| {
                        let assignee = slot.and_then(|n| assignee_of(&m.key, n));
                        let (state, state_label) = state_words(assignments::slot_state(
                            m,
                            *slot,
                            assignee.is_some(),
                            sightings,
                        ));
                        GridCell {
                            color,
                            station: format!("{station} {}", i + 1),
                            team: slot.map(|n| n.to_string()).unwrap_or_default(),
                            team_name: slot.map(name_of).unwrap_or_default(),
                            assignee: assignee.map(|a| a.name().to_string()).unwrap_or_default(),
                            by_device: assignee.is_some_and(|a| a.is_device()),
                            state,
                            state_label,
                        }
                    })
                    .collect::<Vec<_>>()
            };
            let mut cells = side("red", "Red", &m.red);
            cells.extend(side("blue", "Blue", &m.blue));
            GridRow {
                id: m.key.clone(),
                label: m.label(),
                edit_href: assignments_href(event_key, Some(&m.key)),
                cells,
            }
        };

        let (played, upcoming): (Vec<_>, Vec<_>) = matches.iter().partition(|m| m.played);
        let upcoming: Vec<GridRow> = upcoming.into_iter().map(row).collect();
        let played: Vec<GridRow> = played.into_iter().map(row).collect();
        let cells = || upcoming.iter().flat_map(|r| &r.cells);
        let played_cells = || played.iter().flat_map(|r| &r.cells);

        Self {
            played_robots: played_cells().filter(|c| !c.team.is_empty()).count(),
            played_recorded: played_cells().filter(|c| c.state == "recorded").count(),
            assigned: cells().filter(|c| !c.assignee.is_empty()).count(),
            assignable: cells().filter(|c| !c.team.is_empty()).count(),
            stale: assignments::stale(matches, assignments)
                .into_iter()
                .filter_map(|a| {
                    let label = matches.iter().find(|m| m.key == a.match_key)?.label();
                    Some(format!(
                        "{label}: team {} is assigned to {}, but is no longer in that match.",
                        a.team_number,
                        a.assignee.name()
                    ))
                })
                .collect(),
            played,
            upcoming,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{nav, scheduled, team};
    use tt_model::user::Roles;

    fn assignment(
        match_number: i32,
        team_number: i32,
        assignee: tt_model::assignments::Assignee,
    ) -> Assignment {
        Assignment {
            match_key: format!("2026mabil_qm{match_number}"),
            team_number,
            assignee,
        }
    }

    fn sam() -> tt_model::assignments::Assignee {
        tt_model::assignments::Assignee::Scout {
            id: 1,
            name: "Sam".into(),
        }
    }

    fn tablet() -> tt_model::assignments::Assignee {
        tt_model::assignments::Assignee::Device {
            id: 1,
            name: "Stands Left".into(),
        }
    }

    /// Q1 played, Q2 and Q3 to come. Each has 10101, 254, and a gap on red, and
    /// 2, 3, 4 on blue; only 10101 and 254 are on the roster.
    fn grid(assignments: &[Assignment]) -> AssignmentGrid {
        let matches = [scheduled(1, true), scheduled(2, false), scheduled(3, false)];
        let roster = [team(10101, "Teal Team"), team(254, "Cheesy Poofs")];
        AssignmentGrid::new("2026mabil", &matches, &roster, assignments, &[])
    }

    fn assignments_page(grid: Option<AssignmentGrid>, unavailable: &str) -> String {
        AssignmentsPage {
            title: "Assignments".into(),
            nav: nav(Roles {
                is_lead_scout: true,
                ..Roles::SCOUT
            }),
            event_name: "Boston".into(),
            unavailable: unavailable.into(),
            errors: Vec::new(),
            notice: String::new(),
            grid,
            editor: None,
            pool: Vec::new(),
            devices: Vec::new(),
            coverage: Vec::new(),
            rotation: Vec::new(),
            live_href: "/lead-scout/assignments?event=2026mabil".into(),
            stream_href: String::new(),
        }
        .render_html()
        .expect("render")
    }

    #[test]
    fn the_grid_puts_upcoming_matches_first_and_folds_played_ones_away() {
        let grid = grid(&[]);
        let labels = |rows: &[GridRow]| rows.iter().map(|r| r.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(&grid.upcoming), ["Q2", "Q3"]);
        assert_eq!(labels(&grid.played), ["Q1"]);

        let stations: Vec<_> = grid.upcoming[0]
            .cells
            .iter()
            .map(|c| c.station.as_str())
            .collect();
        assert_eq!(
            stations,
            ["Red 1", "Red 2", "Red 3", "Blue 1", "Blue 2", "Blue 3"]
        );

        let html = assignments_page(Some(grid), "");
        assert!(html.contains(r#"<tr role="row" id="2026mabil_qm2">"#));
        let played = html
            .find(r#"<details class="card" id="played">"#)
            .expect("played folded");
        assert!(html.find(r#"id="2026mabil_qm1""#).unwrap() > played);
        assert!(html.find(r#"id="2026mabil_qm2""#).unwrap() < played);
    }

    #[test]
    fn each_cell_names_the_robot_and_who_is_watching_it() {
        let grid = grid(&[assignment(2, 10101, sam()), assignment(2, 2, tablet())]);
        let q2 = &grid.upcoming[0].cells;

        assert_eq!(
            (q2[0].team.as_str(), q2[0].team_name.as_str()),
            ("10101", "Teal Team")
        );
        assert_eq!(q2[0].assignee, "Sam");
        assert!(!q2[0].by_device && !q2[0].is_open());

        assert_eq!(q2[3].assignee, "Stands Left");
        assert!(q2[3].by_device);
        assert!(q2[3].team_name.is_empty(), "team 2 is not on the roster");

        assert!(q2[1].is_open(), "254 has nobody");
        assert!(
            q2[2].team.is_empty() && !q2[2].is_open(),
            "a gap is not open"
        );

        let html = assignments_page(Some(grid), "");
        assert!(
            html.contains(r#"<td role="cell" class="slot red open" id="2026mabil_qm2:254">"#),
            "addressable by S2's entity_pk (S9)"
        );
        assert!(html.contains("Sam"));
        assert!(html.contains(r#"Stands Left <span class="slot-kind">tablet</span>"#));
        assert!(html.contains(r#"<strong class="slot-team">TBD</strong>"#));
        assert!(html.contains(r#"<span class="slot-name unknown">not on roster</span>"#));
        assert!(html.contains("Unassigned"));
    }

    #[test]
    fn coverage_counts_only_upcoming_robots() {
        // One in a played match, which no longer needs a scout.
        let grid = grid(&[assignment(1, 254, sam()), assignment(3, 4, sam())]);
        assert_eq!((grid.assigned, grid.assignable), (1, 10));
        assert!(assignments_page(Some(grid), "").contains("<strong>1 of 10</strong> robots"));
    }

    #[test]
    fn an_assignment_the_schedule_moved_away_from_is_called_out() {
        let grid = grid(&[assignment(2, 99, sam())]);
        assert_eq!(
            grid.stale,
            ["Q2: team 99 is assigned to Sam, but is no longer in that match."]
        );
        assert_eq!(grid.assigned, 0, "and it covers nobody");
        assert!(assignments_page(Some(grid), "").contains("would watch the wrong robot"));
    }

    #[test]
    fn the_editor_offers_everyone_and_keeps_a_refused_pick() {
        let matches = [scheduled(1, false), scheduled(2, false)];
        let choices = [
            AssigneeChoice {
                key: AssigneeKey::Scout(1),
                label: "Sam".into(),
            },
            AssigneeChoice {
                key: AssigneeKey::Device(1),
                label: "Stands Left (tablet)".into(),
            },
        ];
        let stored = [assignment(1, 254, sam())];
        let roster = [team(254, "Cheesy Poofs")];

        let editor = MatchEditor::new(
            "2026mabil",
            &matches[0],
            Some(&matches[1]),
            &roster,
            &stored,
            &choices,
            None,
        );
        assert_eq!(
            (editor.label.as_str(), editor.next_label.as_str()),
            ("Q1", "Q2")
        );
        assert_eq!(
            editor.close_href,
            "/lead-scout/assignments?event=2026mabil#2026mabil_qm1"
        );
        let red2 = &editor.slots[1];
        assert_eq!(
            (red2.field.as_str(), red2.team_name.as_str()),
            ("a.254", "Cheesy Poofs")
        );
        let selected: Vec<_> = red2
            .options
            .iter()
            .filter(|o| o.selected)
            .map(|o| o.value.as_str())
            .collect();
        assert_eq!(selected, ["u:1"]);
        assert_eq!(red2.options.len(), 3, "unassigned, Sam, the tablet");
        assert!(
            editor.slots[2].field.is_empty(),
            "a gap has nothing to choose"
        );

        // Coming back from a refused save, the picks win over what is stored.
        let chosen = [(254, Some(AssigneeKey::Device(1)))];
        let editor = MatchEditor::new(
            "2026mabil",
            &matches[1],
            None,
            &roster,
            &stored,
            &choices,
            Some(&chosen),
        );
        assert!(!editor.has_next);
        let selected: Vec<_> = editor.slots[1]
            .options
            .iter()
            .filter(|o| o.selected)
            .map(|o| o.value.as_str())
            .collect();
        assert_eq!(selected, ["d:1"]);
        assert!(
            editor.slots[0].options[0].selected,
            "10101 was not picked: unassigned"
        );
    }

    #[test]
    fn played_robots_say_whether_anybody_recorded_them() {
        let matches = [scheduled(1, true), scheduled(2, false)];
        let sighting = |team: i32| Sighting {
            match_key: "2026mabil_qm1".into(),
            team_number: team,
            scouter_id: Some(1),
            device_id: None,
        };
        let grid = AssignmentGrid::new(
            "2026mabil",
            &matches,
            &[],
            &[assignment(1, 254, sam())],
            &[sighting(10101), sighting(10101)],
        );
        let q1 = &grid.played[0].cells;
        assert_eq!(
            (q1[0].state, q1[0].state_label.as_str()),
            ("recorded", "Recorded ×2")
        );
        assert_eq!(
            (q1[1].state, q1[1].state_label.as_str()),
            ("missed", "Missed")
        );
        assert_eq!(
            (q1[3].state, q1[3].state_label.as_str()),
            ("unscouted", "Not scouted")
        );
        assert_eq!(q1[2].state, "empty");
        assert_eq!((grid.played_robots, grid.played_recorded), (5, 1));
        assert_eq!(grid.played_unrecorded(), 4);

        let html = assignments_page(Some(grid), "");
        assert!(html.contains(r#"class="slot red missed""#));
        assert!(html.contains("1 of 5</strong> robots in played matches"));
        assert!(html.contains("Played matches (1) · 4 not scouted"));
    }

    #[test]
    fn the_coverage_table_lists_each_assignee() {
        let mut page = AssignmentsPage {
            title: "Assignments".into(),
            nav: nav(Roles::SCOUT),
            event_name: "Boston".into(),
            unavailable: String::new(),
            errors: Vec::new(),
            notice: String::new(),
            grid: Some(grid(&[])),
            editor: None,
            pool: Vec::new(),
            devices: Vec::new(),
            coverage: vec![TallyRow {
                name: "Sam".into(),
                by_device: false,
                online: true,
                recorded: 3,
                missed: 1,
                to_come: 4,
            }],
            rotation: Vec::new(),
            live_href: "/lead-scout/assignments?event=2026mabil".into(),
            stream_href: String::new(),
        };
        let html = page.render_html().expect("render");
        assert!(
            html.contains(
                "<th scope=\"row\">Sam <span class=\"badge badge-teal\">online</span></th>"
            ),
            "{html}"
        );
        assert!(html.contains("<td class=\"missed\" data-label=\"Missed\">1</td>"));

        page.coverage.clear();
        let html = page.render_html().expect("render");
        assert!(html.contains("Nobody has been assigned anything yet."));
    }

    #[test]
    fn a_rotation_suggestion_reads_as_words_and_one_button() {
        let matches = [scheduled(1, false), scheduled(2, false)];
        let suggestion = Suggestion {
            match_key: "2026mabil_qm2".into(),
            team_number: 254,
            from: AssigneeKey::Scout(1),
            from_name: "Sam".into(),
            to: Some((AssigneeKey::Scout(2), "Jo".into())),
            reason: Reason::LongRun {
                first: "2026mabil_qm1".into(),
                last: "2026mabil_qm2".into(),
                len: 8,
            },
        };
        let row = RotationRow::new("2026mabil", &matches, &suggestion);
        assert_eq!(row.why, "Sam is on 8 matches in a row, Q1 to Q2.");
        assert_eq!(row.action, "Give Q2 · 254 to Jo");
        assert_eq!((row.field.as_str(), row.value.as_str()), ("a.254", "u:2"));

        let nobody = Suggestion {
            to: None,
            reason: Reason::Uneven {
                from_load: 9,
                to_load: 2,
            },
            ..suggestion
        };
        let lonely = RotationRow::new("2026mabil", &matches, &nobody);
        assert_eq!(
            lonely.why,
            "Sam has 9 matches at this event; somebody has 2."
        );
        assert_eq!(lonely.action, "Nobody is free to take Q2 · 254");

        let mut page = AssignmentsPage {
            title: "Assignments".into(),
            nav: nav(Roles::SCOUT),
            event_name: "Boston".into(),
            unavailable: String::new(),
            errors: Vec::new(),
            notice: String::new(),
            grid: Some(grid(&[])),
            editor: None,
            pool: Vec::new(),
            devices: Vec::new(),
            coverage: Vec::new(),
            rotation: vec![row, lonely],
            live_href: "/lead-scout/assignments?event=2026mabil".into(),
            stream_href: String::new(),
        };
        let html = page.render_html().expect("render");
        assert!(
            html.contains(r#"<input type="hidden" name="a.254" value="u:2">"#),
            "{html}"
        );
        assert!(html.contains("Give Q2 · 254 to Jo</button>"));
        let rotation = &html[html.find(r#"id="rotation""#).unwrap()..];
        let rotation = &rotation[..rotation.find("</ul>").unwrap()];
        assert_eq!(
            rotation.matches("<button").count(),
            1,
            "nobody free, no button"
        );
        assert!(html.contains("Nobody is free to take Q2 · 254"));

        page.rotation.clear();
        let html = page.render_html().expect("render");
        assert!(!html.contains("id=\"rotation\""));
    }

    #[test]
    fn with_no_grid_the_page_says_why() {
        let html = assignments_page(None, "Boston has no match schedule yet.");
        assert!(html.contains("Boston has no match schedule yet."));
        assert!(!html.contains("<table"));
        assert!(html.contains(r#"href="/lead-scout""#), "and the way back");
    }
}
