use axum::{
    Router,
    extract::{Path, State},
    response::{Html, IntoResponse},
    routing::get,
};
use handlebars::Handlebars;
use prost::Message;
use serde::Serialize;
use serde_json::json;
use sqlx::Error;
use std::{collections::HashMap, sync::Arc};

use crate::web::AppState;

include!(concat!(env!("OUT_DIR"), "/graph.rs"));

#[derive(Serialize, sqlx::FromRow)]
struct TestOverview {
    slug: String,
    test_id: i32,
    name: String,
    start_ts: chrono::NaiveDateTime,
    end_ts: Option<chrono::NaiveDateTime>,
    start_time: String,
    duration_hms: Option<String>,
    duration_sec: Option<f64>,
    joules: Option<String>,
    temperature: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct States {
    id: i32,
    name: String,
    start_time: String,
    duration_hms: Option<String>,
    joules: Option<f64>,
    avg_watt: Option<f64>,
    avg_cpu: Option<f64>,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/tests", get(get_tests))
        .route("/test/{slug}", get(get_test))
        .route("/test/{slug}/graph", get(get_graph))
        .with_state(state)
}

async fn get_tests(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tests: Vec<TestOverview> = match sqlx::query_as::<_, TestOverview>(
        "SELECT * FROM tests_overview ORDER BY start_ts DESC",
    )
    .fetch_all(&state.db)
    .await
    {
        Ok(data) => data,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    render_with_layout(
        &state.hb,
        "tests",
        &json!({ "tests": tests }),
        "Testoversigt",
    )
}

async fn get_test(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let test = match sqlx::query!("SELECT id, name FROM test_sessions WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                format!("Ingen enhed med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let states = match sqlx::query_as::<_, States>("SELECT ts.id, ts.name, to_char(ts.start_time, 'YYYY-MM-DD HH24:MI:SS') AS start_time, to_char(ts.end_time - ts.start_time, 'HH24:MI:SS') AS duration_hms, ROUND(SUM(CASE WHEN m.key = 'joules' THEN m.value ELSE 0 END)::NUMERIC, 2)::FLOAT8 AS joules, ROUND(AVG(CASE WHEN m.key = 'apower' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_watt, ROUND(AVG(CASE WHEN m.key = 'cpu' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_cpu FROM test_states ts LEFT JOIN measurements m ON m.session_id = ts.session_id AND m.timestamp BETWEEN ts.start_time AND ts.end_time AND m.key IN ('joules', 'apower', 'cpu') WHERE ts.session_id = $1 GROUP BY ts.id").bind(test.id).fetch_all(&state.db).await {
        Ok(data) => data,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    render_with_layout(
        &state.hb,
        "test_details",
        &json!({ "title": &test.name, "slug": slug, "states": &states }),
        &slug,
    )
}

async fn get_graph(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let id = match sqlx::query!("SELECT id FROM test_sessions WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data.id,
        Err(Error::RowNotFound) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                format!("Ingen enhed med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let rows = match sqlx::query!(
        r#"
        SELECT source, key, extract(epoch from "from")::int AS from_ts, extract(epoch from "to")::int AS to_ts, value
        FROM compressed_measurements
        WHERE session_id = $1
        ORDER BY source, key, from_ts
        "#,
        id
        )
        .fetch_all(&state.db)
        .await
    {
        Ok(data) => data,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let mut grouped: HashMap<(String, String), Vec<Measurement>> = HashMap::new();

    for row in rows {
        let value = row.value as f32;
        let from = row.from_ts.unwrap();
        let to = row.to_ts.unwrap();

        grouped
            .entry((row.source.clone(), row.key.clone()))
            .or_default()
            .push(Measurement { value, from, to });
    }

    let sources = grouped
        .into_iter()
        .map(|((source, key), measurements)| Source {
            source,
            key,
            measurements,
        })
        .collect();

    let graph_data = GraphData { sources };

    let mut buf = Vec::new();
    if graph_data.encode(&mut buf).is_err() {
        return (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            format!("Encoding Failed"),
        )
            .into_response();
    }
    return buf.into_response();
}

fn render_with_layout<T: Serialize>(
    hb: &Handlebars<'_>,
    template_name: &str,
    context: &T,
    title: &str,
) -> axum::response::Response {
    let body = match hb.render(template_name, context) {
        Ok(b) => b,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Template fejl: {}", e),
            )
                .into_response();
        }
    };

    let layout_ctx = json!({
        "title": title,
        "body": body
    });

    match hb.render("layout", &layout_ctx) {
        Ok(full_page) => Html(full_page).into_response(),
        Err(e) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            format!("Layout render fejl: {}", e),
        )
            .into_response(),
    }
}
