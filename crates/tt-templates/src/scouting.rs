//! The scouting page (U4): pick a match, pick a robot, fill in the form
//! drawn from the season file.

use askama::Template;
use tt_model::form::{FormErrors, RawAnswers, input_name, is_on};
use tt_model::records::MatchRecord;
use tt_model::season::{FieldKind, SeasonSchema};

use crate::*;

/// The scouting page: pick a match, pick a robot, record what it did.
#[derive(Template)]
#[template(path = "pages/submission.html")]
pub struct SubmissionPage {
    pub title: String,
    pub nav: Nav,
    /// Why there is nothing to scout, when there is not. Replaces the picker.
    pub unavailable: String,
    pub picker: Option<MatchPicker>,
    /// Confirmation of the save that led here.
    pub saved: String,
    /// The [`draft_key`] of that save, for `draft.js` to throw away (C3).
    pub saved_draft: String,
    /// What `assignment-watch.js` needs to tell a scout their assignment
    /// changed (S9), as JSON; empty when there is nothing to watch.
    pub watch: String,
    pub errors: Vec<String>,
    /// Something to know that is not a failure.
    pub notice: String,
    pub form: Option<ScoutForm>,
    /// Following an assignment (L5): the robot is already chosen, and this
    /// card stands in for the picker. Leaving it is a deliberate tap.
    pub assigned: Option<AssignedCard>,
    /// The scout chose a robot other than the one assigned to them in this
    /// match. Allowed -- they are the one watching -- but said out loud.
    pub off_assignment: String,
    /// The scout's next assignment, when it is not what the page shows.
    pub next_duty: Option<MatchLink>,
    /// Assigned robots in played matches the scout has not recorded.
    pub missed: Vec<MatchLink>,
    /// Every robot the scout is assigned in a match still to come (C8), so
    /// the list is on the page when the network is not.
    pub upcoming: Vec<DutyRow>,
    /// The same list and the missed ones, as JSON, for `agenda.js` to keep on
    /// the device and show on the offline page. Empty with no event to scout.
    pub agenda: String,
    /// The escape hatch (L3): type a team number instead of finding it.
    pub keypad: Option<Keypad>,
    /// Records of this scout's the lead scout declined, not yet redone (L10).
    pub declined: Vec<DeclinedNotice>,
}

/// "You are scouting 1678 · Q34 · Red 2".
#[derive(Debug, Clone)]
pub struct AssignedCard {
    pub team: i32,
    pub team_name: String,
    /// `"Q34 · Red 2"`.
    pub where_: String,
    /// The same match with the robot picker open.
    pub choose_href: String,
}

/// One robot on a scout's list (C8): "Q14 · Red 2 · 1678 · 1:30 PM CDT".
#[derive(Debug, Clone)]
pub struct DutyRow {
    /// `"Q14"`.
    pub label: String,
    /// `"Red 2"`.
    pub station: String,
    pub team: i32,
    pub team_name: String,
    /// When the match is scheduled, on the event's clock; empty when unknown.
    pub time: String,
    pub href: String,
    /// The robot this page is showing.
    pub current: bool,
}

/// A team-number field. The event's roster feeds a `<datalist>`, which gives
/// type-ahead -- `16` offers `166`, `1619`, `1678` -- with no script at all.
#[derive(Debug, Clone)]
pub struct Keypad {
    pub event_key: String,
    pub roster: Vec<RosterEntry>,
}

/// Choosing the match and the robot.
///
/// A robot is picked from the six in the match, never from the event's list of
/// fifty: the wrong-robot entries the retired app suffered came from exactly
/// that list. Assignments (L3-L5) will preselect a robot here rather than
/// replace the picker.
#[derive(Debug, Clone)]
pub struct MatchPicker {
    pub event_key: String,
    pub options: Vec<MatchOption>,
    /// `"Q14"`.
    pub label: String,
    pub played: bool,
    /// Red, then blue.
    pub alliances: Vec<AllianceSlots>,
    pub previous: Option<MatchLink>,
    pub next: Option<MatchLink>,
}

#[derive(Debug, Clone)]
pub struct MatchOption {
    pub key: String,
    /// `"Q14"`, or `"Q14 · played"`.
    pub label: String,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct MatchLink {
    pub href: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct AllianceSlots {
    /// `"red"` or `"blue"`: a CSS class and the accessible name.
    pub color: &'static str,
    pub slots: Vec<RobotSlot>,
}

/// One of the six driver-station positions.
#[derive(Debug, Clone)]
pub struct RobotSlot {
    /// `"Red 1"`.
    pub station: String,
    /// Empty where the schedule has no team in this slot.
    pub team: String,
    /// Empty where there is nothing to choose.
    pub href: String,
    pub selected: bool,
    /// This scout has already recorded this robot in this match.
    pub recorded: bool,
    /// This robot is assigned to this scout.
    pub assigned: bool,
}

/// Link to the scouting page for a match, and optionally a robot in it.
///
/// Not percent-encoded: event and match keys are TBA keys, alphanumeric plus
/// underscores, and only ever taken from the database.
pub fn scout_href(event_key: &str, match_key: &str, team: Option<i32>) -> String {
    let mut href = format!("/submission?event={event_key}&match={match_key}");
    if let Some(team) = team {
        href.push_str(&format!("&team={team}"));
    }
    href
}

/// The robot picker for a match, even where the scout has an assignment in it.
pub fn choose_href(event_key: &str, match_key: &str) -> String {
    format!("/submission?event={event_key}&match={match_key}&choose=1")
}

impl MatchPicker {
    /// `matches` in playing order, with `index` the one shown.
    pub fn new(
        event_key: &str,
        matches: &[MatchRecord],
        index: usize,
        team: Option<i32>,
        recorded: &[i32],
        assigned: Option<i32>,
    ) -> Self {
        let shown = &matches[index];
        let link = |m: &MatchRecord| MatchLink {
            href: scout_href(event_key, &m.key, None),
            label: m.label(),
        };
        let alliance =
            |color: &'static str, station: &str, teams: &[Option<i32>; 3]| AllianceSlots {
                color,
                slots: teams
                    .iter()
                    .enumerate()
                    .map(|(i, slot)| RobotSlot {
                        station: format!("{station} {}", i + 1),
                        team: slot.map(|n| n.to_string()).unwrap_or_default(),
                        href: slot
                            .map(|n| scout_href(event_key, &shown.key, Some(n)))
                            .unwrap_or_default(),
                        selected: slot.is_some() && *slot == team,
                        recorded: slot.is_some_and(|n| recorded.contains(&n)),
                        assigned: slot.is_some() && *slot == assigned,
                    })
                    .collect(),
            };

        Self {
            event_key: event_key.to_string(),
            options: matches
                .iter()
                .enumerate()
                .map(|(i, m)| MatchOption {
                    key: m.key.clone(),
                    label: if m.played {
                        format!("{} · played", m.label())
                    } else {
                        m.label()
                    },
                    selected: i == index,
                })
                .collect(),
            label: shown.label(),
            played: shown.played,
            alliances: vec![
                alliance("red", "Red", &shown.red),
                alliance("blue", "Blue", &shown.blue),
            ],
            previous: index.checked_sub(1).map(|i| link(&matches[i])),
            next: matches.get(index + 1).map(link),
        }
    }
}

/// A scouting form, rendered from the season schema rather than written per
/// season. Next January is a new `seasons/*.json`, not a new template.
#[derive(Debug, Clone)]
pub struct ScoutForm {
    pub match_key: String,
    pub team_number: i32,
    /// Idempotency key for the save (D7). Kept across a failed save, so a
    /// retry cannot store the observation twice.
    pub record_id: String,
    /// `"Q14 · Team 254 · Red 2"`.
    pub heading: String,
    /// The team's name, when the roster has it.
    pub team_name: String,
    pub sections: Vec<FormSection>,
    /// Problems not tied to one field.
    pub errors: Vec<String>,
    /// Any problem at all, so the page can say the save did not happen.
    pub has_errors: bool,
    /// The scout has no team, so their notes will be readable by nobody.
    pub notes_unshared: bool,
    /// Where `draft.js` keeps unsaved answers (C3): [`draft_key`].
    pub draft_key: String,
}

/// The browser storage key for one scout's unsaved answers on one robot in
/// one match, on one version of the form (C3). Everything that makes a form a
/// different form is in it, so a draft can only come back into its own.
pub fn draft_key(
    user_id: i64,
    event_key: &str,
    match_key: &str,
    team_number: i32,
    schema_version: i64,
) -> String {
    format!("tt-draft:v1:{user_id}:{event_key}:{match_key}:{team_number}:{schema_version}")
}

/// What a form holds between being shown and being saved.
#[derive(Debug, Clone)]
pub struct Draft {
    pub record_id: String,
    pub answers: RawAnswers,
    pub errors: FormErrors,
}

impl Draft {
    /// An untouched form.
    pub fn fresh(record_id: String) -> Self {
        Self {
            record_id,
            answers: RawAnswers::default(),
            errors: FormErrors::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FormSection {
    pub label: String,
    pub fields: Vec<FormField>,
}

#[derive(Debug, Clone)]
pub struct FormField {
    /// The input's `name`: `f.auto_scored`.
    pub name: String,
    /// The input's `id`: `f-auto_scored`.
    pub id: String,
    pub label: String,
    pub help: String,
    pub required: bool,
    pub error: String,
    pub input: FormInput,
}

/// How a field is drawn. Values are strings as typed, so a re-rendered form
/// shows exactly what failed.
#[derive(Debug, Clone)]
pub enum FormInput {
    /// A row of large buttons, one per option. Faster to tap than a dropdown.
    Choice {
        options: Vec<FormOption>,
    },
    /// A number between large − and + buttons.
    Counter {
        min: i64,
        max: i64,
        value: String,
    },
    Toggle {
        checked: bool,
    },
    Text {
        max_len: usize,
        value: String,
    },
    /// Notes this viewer may not read (U13), named but not shown, and kept
    /// as written when the form is saved (C10b).
    Withheld {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct FormOption {
    pub value: String,
    pub label: String,
    pub checked: bool,
}

impl ScoutForm {
    pub fn new(
        schema: &SeasonSchema,
        record: &MatchRecord,
        team_number: i32,
        team_name: Option<&str>,
        draft: Draft,
        notes_unshared: bool,
    ) -> Self {
        let station = [("Red", &record.red), ("Blue", &record.blue)]
            .into_iter()
            .find_map(|(alliance, slots)| {
                let i = slots.iter().position(|s| *s == Some(team_number))?;
                Some(format!(" · {alliance} {}", i + 1))
            })
            .unwrap_or_default();

        Self {
            match_key: record.key.clone(),
            team_number,
            record_id: draft.record_id,
            heading: format!("{} · Team {team_number}{station}", record.label()),
            team_name: team_name.unwrap_or_default().to_string(),
            sections: form_sections(schema, &draft.answers, &draft.errors),
            has_errors: !draft.errors.is_empty(),
            errors: draft.errors.form,
            notes_unshared,
            draft_key: String::new(),
        }
    }
}

/// The schema's sections and fields, filled in with any answers so far.
///
/// With no answer yet a counter shows its minimum, so leaving it alone records
/// a real zero; everything else starts empty.
pub fn form_sections(
    schema: &SeasonSchema,
    answers: &RawAnswers,
    errors: &FormErrors,
) -> Vec<FormSection> {
    schema
        .sections
        .iter()
        .map(|section| FormSection {
            label: section.label.clone(),
            fields: section
                .fields
                .iter()
                .map(|field| {
                    let answer = answers.get(&field.key);
                    FormField {
                        name: input_name(&field.key),
                        id: format!("f-{}", field.key),
                        label: field.label.clone(),
                        help: field.help.clone().unwrap_or_default(),
                        required: field.required,
                        error: errors.field(&field.key).unwrap_or_default().to_string(),
                        input: match &field.kind {
                            FieldKind::Select { options } => FormInput::Choice {
                                options: options
                                    .iter()
                                    .map(|o| FormOption {
                                        value: o.key.clone(),
                                        label: o.label.clone(),
                                        checked: answer.map(str::trim) == Some(o.key.as_str()),
                                    })
                                    .collect(),
                            },
                            FieldKind::Counter { min, max, .. } => FormInput::Counter {
                                min: *min,
                                max: *max,
                                value: answer.map_or_else(|| min.to_string(), str::to_string),
                            },
                            FieldKind::Toggle { .. } => FormInput::Toggle {
                                checked: answer.is_some_and(is_on),
                            },
                            FieldKind::Text { max_len } => FormInput::Text {
                                max_len: *max_len,
                                value: answer.unwrap_or_default().to_string(),
                            },
                        },
                    }
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{nav, scheduled};
    use tt_model::user::Roles;

    fn season() -> SeasonSchema {
        tt_model::season::fixture_season().expect("shipped schema")
    }

    fn scouting_page(picker: Option<MatchPicker>, form: Option<ScoutForm>) -> String {
        SubmissionPage {
            title: "Scout".into(),
            nav: nav(Roles::SCOUT),
            unavailable: String::new(),
            picker,
            saved: String::new(),
            saved_draft: String::new(),
            watch: String::new(),
            errors: Vec::new(),
            notice: String::new(),
            form,
            assigned: None,
            off_assignment: String::new(),
            next_duty: None,
            missed: Vec::new(),
            upcoming: Vec::new(),
            agenda: String::new(),
            keypad: None,
            declined: Vec::new(),
        }
        .render_html()
        .expect("render")
    }

    fn answers(pairs: &[(&str, &str)]) -> RawAnswers {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        RawAnswers::from_pairs(&pairs)
    }

    #[test]
    fn the_picker_offers_the_six_robots_of_the_chosen_match() {
        let matches = [scheduled(1, true), scheduled(2, false), scheduled(3, false)];
        let picker = MatchPicker::new("2026mabil", &matches, 1, Some(254), &[3], Some(2));

        assert_eq!(picker.label, "Q2");
        assert_eq!(picker.options[0].label, "Q1 · played");
        assert!(picker.options[1].selected);
        assert_eq!(picker.previous.as_ref().unwrap().label, "Q1");
        assert_eq!(picker.next.as_ref().unwrap().label, "Q3");

        let red = &picker.alliances[0].slots;
        assert_eq!(red[1].station, "Red 2");
        assert!(red[1].selected);
        assert_eq!(
            red[1].href,
            "/submission?event=2026mabil&match=2026mabil_qm2&team=254"
        );
        assert!(
            red[2].team.is_empty() && red[2].href.is_empty(),
            "an empty slot"
        );
        assert!(picker.alliances[1].slots[1].recorded, "blue 2 is team 3");
        assert!(
            picker.alliances[1].slots[0].assigned,
            "blue 1 is team 2, this scout's"
        );

        let html = scouting_page(Some(picker), None);
        assert!(html.contains(r#"<ul class="alliance red""#));
        assert!(html.contains(r#"<option value="2026mabil_qm2" selected>"#));
        assert!(html.contains("Recorded"));
    }

    #[test]
    fn the_first_and_last_matches_have_no_link_past_the_end() {
        let matches = [scheduled(1, false), scheduled(2, false)];
        assert!(
            MatchPicker::new("e", &matches, 0, None, &[], None)
                .previous
                .is_none()
        );
        assert!(
            MatchPicker::new("e", &matches, 1, None, &[], None)
                .next
                .is_none()
        );
    }

    #[test]
    fn a_fresh_form_is_drawn_entirely_from_the_schema() {
        let schema = season();
        let form = ScoutForm::new(
            &schema,
            &scheduled(2, false),
            254,
            Some("Cheesy Poofs"),
            Draft::fresh("0191f7ac-1234-7000-8000-000000000001".into()),
            false,
        );
        assert_eq!(form.heading, "Q2 · Team 254 · Red 2");
        assert!(!form.has_errors);

        let html = scouting_page(None, Some(form));
        // Every field in the schema, by its prefixed name, and no other.
        for field in schema.fields() {
            assert!(
                html.contains(&format!(r#"name="f.{}""#, field.key)),
                "{}",
                field.key
            );
        }
        assert_eq!(
            html.matches(r#"name="f."#).count(),
            schema
                .fields()
                .map(|f| match &f.kind {
                    FieldKind::Select { options } => options.len(),
                    _ => 1,
                })
                .sum::<usize>()
        );
        assert!(html.contains("Cheesy Poofs"));
        assert!(html.contains(r#"value="0191f7ac-1234-7000-8000-000000000001""#));
        // Counters start at their minimum, so an untouched one is a real zero.
        assert!(html.contains(r#"name="f.auto_scored" value="0""#));
        assert!(!html.contains(" checked"), "nothing is preselected");
    }

    #[test]
    fn a_returned_form_keeps_exactly_what_was_typed() {
        let mut errors = FormErrors::default();
        errors
            .fields
            .insert("teleop_scored".into(), "Must be between 0 and 60.".into());
        errors.form.push(tt_model::form::STALE_FORM.into());
        let draft = Draft {
            record_id: "0191f7ac-1234-7000-8000-000000000001".into(),
            answers: answers(&[
                ("f.starting_position", "center"),
                ("f.teleop_scored", "61"),
                ("f.broke_down", "on"),
                ("f.notes", "<b>tippy</b>"),
            ]),
            errors,
        };
        let form = ScoutForm::new(&season(), &scheduled(2, false), 3, None, draft, false);
        assert!(form.has_errors);

        let html = scouting_page(None, Some(form));
        assert!(html.contains(r#"value="center" checked"#));
        assert!(
            html.contains(r#"value="61""#),
            "the mistake itself, so it can be fixed"
        );
        assert!(html.contains("Must be between 0 and 60."));
        assert!(html.contains("Not saved yet."));
        assert!(html.contains("different version of the form"));
        assert!(html.contains(r#"name="f.broke_down" value="on" checked"#));
        assert!(
            html.contains("&#60;b&#62;tippy&#60;/b&#62;</textarea>"),
            "escaped"
        );
    }

    #[test]
    fn a_scout_with_no_team_is_told_their_notes_go_nowhere() {
        let fresh = || Draft::fresh("0191f7ac-1234-7000-8000-000000000001".into());
        let form = ScoutForm::new(&season(), &scheduled(2, false), 3, None, fresh(), true);
        assert!(scouting_page(None, Some(form)).contains("no team will be able to read the notes"));

        let form = ScoutForm::new(&season(), &scheduled(2, false), 3, None, fresh(), false);
        assert!(!scouting_page(None, Some(form)).contains("no team will be able to read"));
    }

    #[test]
    fn counter_buttons_are_hidden_until_the_script_shows_them() {
        // Without JavaScript they would be buttons that do nothing.
        let form = ScoutForm::new(
            &season(),
            &scheduled(2, false),
            3,
            None,
            Draft::fresh("0191f7ac-1234-7000-8000-000000000001".into()),
            false,
        );
        let html = scouting_page(None, Some(form));
        assert!(html.contains(r#"data-step="1" aria-label="One more" hidden"#));
        assert!(html.contains("/static/js/counter.js"));
    }
}
