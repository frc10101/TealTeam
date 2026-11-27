use super::*;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

fn state_for(url: &str) -> AppState {
    AppState {
        repo: Arc::new(SqliteRepo::connect(url).expect("lazy connect")),
        season: Arc::new(season::fixture_season().expect("embedded schema")),
        upstream: Arc::new(Upstream::disabled()),
    }
}

/// A state backed by a migrated in-memory database, for tests that write.
pub(super) async fn migrated_state() -> AppState {
    let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
    tt_storage::migrate::apply(repo.pool())
        .await
        .expect("migrate");
    AppState {
        repo: Arc::new(repo),
        season: Arc::new(season::fixture_season().expect("embedded schema")),
        upstream: Arc::new(Upstream::disabled()),
    }
}

async fn body_string(response: axum::response::Response) -> String {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body");
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

#[tokio::test]
async fn serves_the_status_page_when_storage_is_healthy() {
    let response = router(state_for("sqlite::memory:"))
        .oneshot(
            Request::builder()
                .uri("/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("request");

    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_string(response).await.contains("ready"));
}

#[tokio::test]
async fn still_serves_pages_when_storage_is_unreachable() {
    // The requirement this whole startup design exists for: a dead database
    // must not take the HTTP surface down with it.
    let response = router(state_for("sqlite:///nonexistent-dir/tealteam.db"))
        .oneshot(
            Request::builder()
                .uri("/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("request");

    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_string(response).await.contains("unavailable"));
}

#[tokio::test]
async fn health_endpoint_reports_storage_down_but_still_answers_200() {
    // A supervisor asks "is the process alive"; storage state goes in the body.
    let response = router(state_for("sqlite:///nonexistent-dir/tealteam.db"))
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("request");

    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = serde_json::from_str(&body_string(response).await).expect("JSON");
    assert_eq!(body["storage"], "down");
    // S11: the versions a page compares its own with.
    assert_eq!(body["build"], crate::assets::BUILD_VERSION);
    assert_eq!(body["schema"], tt_storage::migrate::latest());
    assert!(body["form"].as_i64().is_some());
}

#[tokio::test]
async fn health_endpoint_reports_ready_storage() {
    let response = router(state_for("sqlite::memory:"))
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("request");

    assert!(
        body_string(response)
            .await
            .starts_with(r#"{"storage":"ready","build":""#)
    );
}
