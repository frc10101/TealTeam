//! The home page (U3): `/?event=…`. Who is signed in, and the selected
//! event's card.

use tt_rules::season::SeasonSchema;
use tt_storage::Repo;
use tt_templates::{HomePage, Nav};

use crate::events::{self, EventContext};

pub async fn page<R: Repo + Sync>(
    repo: &R,
    season: &SeasonSchema,
    nav: Nav,
    viewer_team: Option<i32>,
    context: &EventContext,
) -> HomePage {
    HomePage {
        title: "Home".into(),
        nav,
        team_display: viewer_team.map(|n| n.to_string()).unwrap_or_default(),
        season_name: season.name.clone(),
        season_year: season.season,
        event: events::panel(repo, context, viewer_team).await,
    }
}
