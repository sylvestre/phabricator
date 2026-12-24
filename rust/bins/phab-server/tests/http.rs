//! The HTTP routes of the service.

use std::sync::Arc;

use axum::body::Body;

use axum::body;
use axum::http::{Request, StatusCode};
use phab_conduit::{Context, Envelope, Registry};
use phab_core::Config;
use phab_db::testing::TestDatabase;
use phab_server::{AppState, FALLBACK_HEADER};
use tower::ServiceExt;

async fn app() -> Option<(TestDatabase, axum::Router)> {
    let test_db = TestDatabase::create(&["conduit"]).await?;
    let state = Arc::new(AppState {
        context: Context {
            database: test_db.database().clone(),
            config: Config::default(),
            hostname: "web1".to_owned(),
        },
        registry: Registry::default(),
        remarkup: phab_web::remarkup::new_engine(&Config::default()),
        php: None,
        login: None,
        shadow: None,
    });
    Some((test_db, phab_server::router(state)))
}

#[tokio::test]
async fn status_reports_the_database() {
    let Some((test_db, app)) = app().await else {
        return;
    };
    let response = app
        .oneshot(Request::get("/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["status"], "ok");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn status_keeps_database_errors_to_the_log() {
    // Nothing listens on port 1: every connection is refused.
    let pool = sqlx::mysql::MySqlPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_secs(1))
        .connect_lazy("mysql://root:secret@127.0.0.1:1")
        .unwrap();
    let state = Arc::new(AppState {
        context: Context {
            database: phab_db::Database::from_pool(pool, "phabricator"),
            config: Config::default(),
            hostname: "web1".to_owned(),
        },
        registry: Registry::default(),
        remarkup: phab_web::remarkup::new_engine(&Config::default()),
        php: None,
        login: None,
        shadow: None,
    });
    let response = phab_server::router(state)
        .oneshot(Request::get("/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(value["status"], "error");
    assert_eq!(value["database"], "unreachable");
}

#[tokio::test]
async fn unknown_methods_go_back_to_php() {
    let Some((test_db, app)) = app().await else {
        return;
    };
    let response = app
        .oneshot(
            Request::post("/api/maniphest.search")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("api.token=x"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(response.headers()[FALLBACK_HEADER], "method not ported");
    test_db.drop_databases().await;
}

#[tokio::test]
async fn bodies_of_a_few_mebibytes_reach_the_methods() {
    // A 4 MiB chunk of `file.uploadchunk`, base64-encoded: past axum's
    // default 2 MiB, below PHP's `post_max_size`.
    let Some((test_db, app)) = app().await else {
        return;
    };
    let body = format!("api.token=x&data={}", "A".repeat(5_600_000));
    let response = app
        .oneshot(
            Request::post("/api/maniphest.search")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    test_db.drop_databases().await;
}

#[tokio::test]
async fn envelopes_have_php_headers() {
    let response = phab_server::envelope_response(&Envelope::success(serde_json::json!("web1")));
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(headers["x-conduit-capabilities"], "gzip");
    let body = body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        &body[..],
        br#"{"result":"web1","error_code":null,"error_info":null}"#
    );
}
