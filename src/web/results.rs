use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use handlebars::Handlebars;
use serde::Serialize;
use serde_json::json;
use sqlx::Error;
use std::{sync::Arc, vec};

use crate::web::AppState;

#[derive(Serialize, sqlx::FromRow)]
struct ResultOverview {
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

#[derive(Serialize, sqlx::FromRow)]
struct RawData {
    id: i32,
    session_id: Option<i32>,
    timestamp: chrono::NaiveDateTime,
    source: String,
    key: String,
    value: f64,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/results", get(get_results))
        .route("/result/{slug}", get(get_result))
        .route("/result/{slug}/data", get(get_raw_data))
        .with_state(state)
}

async fn get_results(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let results: Vec<ResultOverview> = match sqlx::query_as::<_, ResultOverview>(
        "SELECT * FROM results_overview ORDER BY start_ts DESC",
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
        "results",
        &json!({ "results": results }),
        "Resultater",
    )
}

async fn get_result(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let test = match sqlx::query!(
        "SELECT id, name, graph_data FROM test_sessions WHERE slug = $1",
        slug
    )
    .fetch_one(&state.db)
    .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                format!("Ingen resultat med slug: {}", slug),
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

    let graph_data = test.graph_data.unwrap_or_else(|| json!([]));

    let states = match sqlx::query_as::<_, States>("SELECT ts.id, ts.name, to_char(ts.start_time, 'YYYY-MM-DD HH24:MI:SS') AS start_time, to_char(ts.end_time - ts.start_time, 'HH24:MI:SS') AS duration_hms, ROUND(SUM(CASE WHEN m.key = 'joules' THEN m.value ELSE 0 END)::NUMERIC, 2)::FLOAT8 AS joules, ROUND(AVG(CASE WHEN m.key = 'apower' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_watt, ROUND(AVG(CASE WHEN m.key = 'cpu' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_cpu FROM test_states ts LEFT JOIN measurements m ON m.session_id = ts.session_id AND m.timestamp BETWEEN ts.start_time AND ts.end_time AND m.key IN ('joules', 'apower', 'cpu') WHERE ts.session_id = $1 GROUP BY ts.id ORDER BY id asc").bind(test.id).fetch_all(&state.db).await {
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
        "result_details",
        &json!({ "title": &test.name, "slug": slug,  "states": &states, "graph": graph_data }),
        &slug,
    )
}

async fn get_raw_data(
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
                format!("Ingen resultat med slug: {}", slug),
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

    let rows = match sqlx::query_as::<_, RawData>(
        r#"
        SELECT id, session_id, timestamp, source, key, value
        FROM measurements
        where session_id = $1
        ORDER BY id
        "#,
    )
    .bind(test.id)
    .fetch_all(&state.db)
    .await
    {
        Ok(data) => data,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch data".to_string(),
            )
                .into_response();
        }
    };

    let mut wtr = csv::WriterBuilder::new()
        .delimiter(b';')
        .from_writer(vec![]);

    for row in rows {
        if let Err(_) = wtr.serialize(row) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to serialize CSV".to_string(),
            )
                .into_response();
        }
    }

    let csv_data = match String::from_utf8(wtr.into_inner().unwrap()) {
        Ok(csv) => csv,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to convert CSV to UTF-8".to_string(),
            )
                .into_response();
        }
    };

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv"),
            (
                header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{}_data.csv\"", slug),
            ),
        ],
        csv_data,
    )
        .into_response()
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
