//! One scout's record of one robot in one match.
//!
//! The payload is season-shaped data, not columns (D5), and every row records
//! which season and which schema version shaped it (D13). That pair is what keeps
//! last year's observations readable after this year's schema lands:
//! `schema_version` alone cannot tell 2025 version 1 from 2026 version 1.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::{DomainError, Result};
use crate::season::{Payload, SeasonSchema, WeightOverrides};

/// Where an observation sits in the review pipeline.
///
/// Approve and decline are state changes, not moves between tables. The retired
/// design copied rows into a second table on approval and deleted them on
/// decline, which destroyed a scout's work with no record and no way to tell them
/// why (REBUILD_SPEC.md 12.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewState {
    Pending,
    Approved,
    Declined,
}

impl ReviewState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Declined => "declined",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "declined" => Some(Self::Declined),
            _ => None,
        }
    }

    /// Whether this row still counts as somebody's observation of the robot.
    ///
    /// A declined row is retained for the audit trail but must not be counted in
    /// coverage or aggregation -- which is also why the coverage index excludes
    /// it, so a corrected resubmission is possible.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Pending | Self::Approved)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending review",
            Self::Approved => "Approved",
            Self::Declined => "Declined",
        }
    }
}

/// Which side of the field a robot was on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Alliance {
    Red,
    Blue,
}

impl Alliance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Blue => "blue",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "red" => Some(Self::Red),
            "blue" => Some(Self::Blue),
            _ => None,
        }
    }
}

/// An observation about to be written.
///
/// Separate from [`Observation`] because the server assigns the id, the review
/// state, and the timestamps -- a client cannot submit a pre-approved row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewObservation {
    /// Client-generated, so an offline device's submissions de-duplicate on sync
    /// rather than doubling (D7). See [`crate::ids`].
    pub client_record_id: String,

    pub match_key: String,
    pub team_number: i32,
    pub event_key: String,
    pub alliance: Alliance,

    /// The season and schema version the payload was recorded against (D13).
    pub season: i32,
    pub schema_version: i64,
    pub payload: Payload,

    pub scouter_id: Option<i64>,
    pub device_id: Option<i64>,
    /// Drives the notes privacy rule: a team sees only its own notes. Resolved at
    /// write time, because a scout's team can change and the row's cannot (L7).
    pub submitting_team: Option<i32>,

    /// When the match was watched, which is not when the row reached the server.
    pub observed_at: DateTime<Utc>,
}

impl NewObservation {
    /// Check everything that does not require touching storage.
    ///
    /// Storage enforces the foreign keys and the coverage constraint; this
    /// catches what can be caught before a round trip, and is also what a
    /// browser-side adapter runs before queueing a row in the outbox.
    pub fn validate(&self, schema: &SeasonSchema) -> Result<()> {
        if !crate::ids::is_record_id(&self.client_record_id) {
            return Err(DomainError::Invalid {
                field: "client_record_id",
                value: self.client_record_id.clone(),
            });
        }
        if self.match_key.trim().is_empty() {
            return Err(DomainError::Missing { field: "match_key" });
        }
        if self.event_key.trim().is_empty() {
            return Err(DomainError::Missing { field: "event_key" });
        }
        if self.team_number <= 0 {
            return Err(DomainError::Invalid {
                field: "team_number",
                value: self.team_number.to_string(),
            });
        }

        // The row must be filed under the schema that shaped it, or next
        // January's aggregation reads this payload with the wrong rubric.
        if self.season != schema.season {
            return Err(DomainError::Invalid {
                field: "season",
                value: format!("{} does not match schema {}", self.season, schema.season),
            });
        }
        if self.schema_version != schema.version {
            return Err(DomainError::Invalid {
                field: "schema_version",
                value: format!(
                    "{} does not match schema {}",
                    self.schema_version, schema.version
                ),
            });
        }

        schema.validate_payload(&self.payload)
    }
}

/// A stored observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub id: i64,
    pub client_record_id: String,

    pub match_key: String,
    pub team_number: i32,
    pub event_key: String,
    pub alliance: Alliance,

    pub season: i32,
    pub schema_version: i64,
    pub payload: Payload,

    pub scouter_id: Option<i64>,
    pub device_id: Option<i64>,
    pub submitting_team: Option<i32>,

    pub review_state: ReviewState,
    pub review_note: Option<String>,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<DateTime<Utc>>,

    pub observed_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Observation {
    /// Ranking points for this row under the schema it was recorded against.
    ///
    /// Takes the schema rather than looking one up, so the caller cannot
    /// accidentally score a 2025 row with the 2026 rubric. Returns `None` when
    /// the schema handed in is for a different season or version -- which is the
    /// honest answer, not zero.
    pub fn score(&self, schema: &SeasonSchema, overrides: &WeightOverrides) -> Option<i64> {
        if schema.season != self.season || schema.version != self.schema_version {
            return None;
        }
        Some(schema.score(&self.payload, overrides))
    }

    /// Whether this row belongs to the season a given schema describes.
    pub fn matches_schema(&self, schema: &SeasonSchema) -> bool {
        schema.season == self.season && schema.version == self.schema_version
    }

    /// The free-text answers, which are the ones the privacy rule covers (U13).
    pub fn notes<'a>(
        &'a self,
        schema: &'a SeasonSchema,
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        schema.fields().filter_map(move |field| {
            if !matches!(field.kind, crate::season::FieldKind::Text { .. }) {
                return None;
            }
            let text = self.payload.get(&field.key)?.as_text()?.trim();
            (!text.is_empty()).then_some((field.label.as_str(), text))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::season::Value;

    fn schema() -> SeasonSchema {
        SeasonSchema::parse(
            r#"{
              "season": 2026,
              "version": 3,
              "name": "Test",
              "sections": [{"key": "s", "label": "S", "fields": [
                {"key": "scored", "label": "Scored", "type": "counter", "max": 20, "points_each": 2},
                {"key": "notes",  "label": "Notes",  "type": "text"}
              ]}]
            }"#,
        )
        .expect("schema")
    }

    fn now() -> DateTime<Utc> {
        use chrono::TimeZone;
        Utc.with_ymd_and_hms(2026, 3, 14, 15, 0, 0).unwrap()
    }

    fn new_observation() -> NewObservation {
        let mut payload = Payload::new();
        payload.insert("scored".into(), Value::Count(5));
        NewObservation {
            client_record_id: crate::ids::uuid_v7(1_774_000_000_000, [1; 10]),
            match_key: "2026mabil_qm14".into(),
            team_number: 254,
            event_key: "2026mabil".into(),
            alliance: Alliance::Red,
            season: 2026,
            schema_version: 3,
            payload,
            scouter_id: Some(1),
            device_id: None,
            submitting_team: Some(10101),
            observed_at: now(),
        }
    }

    fn stored(new: NewObservation, state: ReviewState) -> Observation {
        Observation {
            id: 1,
            client_record_id: new.client_record_id,
            match_key: new.match_key,
            team_number: new.team_number,
            event_key: new.event_key,
            alliance: new.alliance,
            season: new.season,
            schema_version: new.schema_version,
            payload: new.payload,
            scouter_id: new.scouter_id,
            device_id: new.device_id,
            submitting_team: new.submitting_team,
            review_state: state,
            review_note: None,
            reviewed_by: None,
            reviewed_at: None,
            observed_at: new.observed_at,
            created_at: now(),
            updated_at: now(),
        }
    }

    #[test]
    fn review_states_round_trip_and_reject_junk() {
        for state in [
            ReviewState::Pending,
            ReviewState::Approved,
            ReviewState::Declined,
        ] {
            assert_eq!(ReviewState::parse(state.as_str()), Some(state));
        }
        // The retired schema used "rejected"; the CHECK constraint says declined.
        assert_eq!(ReviewState::parse("rejected"), None);
    }

    #[test]
    fn a_declined_row_is_retained_but_not_counted() {
        assert!(ReviewState::Pending.is_live());
        assert!(ReviewState::Approved.is_live());
        assert!(!ReviewState::Declined.is_live());
    }

    #[test]
    fn alliances_round_trip_and_reject_junk() {
        assert_eq!(Alliance::parse("RED"), Some(Alliance::Red));
        assert_eq!(Alliance::parse("blue"), Some(Alliance::Blue));
        assert_eq!(Alliance::parse("green"), None);
    }

    #[test]
    fn a_well_formed_observation_validates() {
        new_observation()
            .validate(&schema())
            .expect("should validate");
    }

    #[test]
    fn an_observation_must_declare_the_season_its_payload_was_recorded_under() {
        // The D13 guard. Without it, a row written during the 2026 season under a
        // 2025 schema aggregates with 2026 rows and nobody can tell.
        let wrong = NewObservation {
            season: 2025,
            ..new_observation()
        };
        let err = wrong.validate(&schema()).expect_err("must reject");
        assert!(matches!(
            err,
            DomainError::Invalid {
                field: "season",
                ..
            }
        ));
    }

    #[test]
    fn an_observation_must_declare_the_schema_version_too() {
        let wrong = NewObservation {
            schema_version: 1,
            ..new_observation()
        };
        let err = wrong.validate(&schema()).expect_err("must reject");
        assert!(matches!(
            err,
            DomainError::Invalid {
                field: "schema_version",
                ..
            }
        ));
    }

    #[test]
    fn an_observation_without_a_client_record_id_is_rejected() {
        // Phase 3's de-duplication has nothing to work with otherwise.
        let wrong = NewObservation {
            client_record_id: "12345".into(),
            ..new_observation()
        };
        assert!(wrong.validate(&schema()).is_err());
    }

    #[test]
    fn an_observation_with_a_bad_payload_is_rejected() {
        let mut wrong = new_observation();
        wrong.payload.insert("scored".into(), Value::Count(500));
        assert!(wrong.validate(&schema()).is_err());
    }

    #[test]
    fn scoring_refuses_a_schema_from_another_season() {
        let row = stored(new_observation(), ReviewState::Approved);
        let s = schema();
        assert_eq!(row.score(&s, &WeightOverrides::new()), Some(10));
        assert!(row.matches_schema(&s));

        // Same version number, different season: the case schema_version alone
        // cannot distinguish.
        let other_season = SeasonSchema {
            season: 2025,
            ..s.clone()
        };
        assert_eq!(row.score(&other_season, &WeightOverrides::new()), None);
        assert!(!row.matches_schema(&other_season));

        // Same season, bumped version.
        let bumped = SeasonSchema { version: 4, ..s };
        assert_eq!(row.score(&bumped, &WeightOverrides::new()), None);
    }

    #[test]
    fn notes_are_listed_with_their_labels_and_blanks_are_skipped() {
        let s = schema();
        let mut new = new_observation();
        new.payload
            .insert("notes".into(), Value::Text("  tippy in auto  ".into()));
        let row = stored(new, ReviewState::Pending);
        assert_eq!(
            row.notes(&s).collect::<Vec<_>>(),
            vec![("Notes", "tippy in auto")]
        );

        // A blank note is not a note.
        let mut new = new_observation();
        new.payload
            .insert("notes".into(), Value::Text("   ".into()));
        let blank = stored(new, ReviewState::Pending);
        assert_eq!(blank.notes(&s).count(), 0);
    }
}
