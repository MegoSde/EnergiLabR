use axum::{
    extract::State,
    response::{Html, IntoResponse},
    routing::get,
    Router,
};
use handlebars::Handlebars;
use serde::Serialize;
use serde_json::json;
use std::sync::Arc;

use crate::web::AppState;

#[derive(Serialize, sqlx::FromRow)]
struct TestOverview {
    slug: String,
    test_id: i32,
    name: String,
    start_ts: chrono::NaiveDateTime,
    end_ts: Option<chrono::NaiveDateTime>,
    start_time: String,
    duration_hms: String,
    duration_sec: Option<f64>,   
    joules: Option<String>,
    temperature: Option<String>,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/tests", get(get_tests))
        .with_state(state)
}

async fn get_tests(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tests: Vec<TestOverview> = match sqlx::query_as::<_, TestOverview>("SELECT * FROM tests_overview ORDER BY start_ts DESC")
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

    render_with_layout(&state.hb, "tests", &json!({ "tests": tests }), "Testoversigt")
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

