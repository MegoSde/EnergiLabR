use std::sync::Arc;

use axum::{
    Router,
    extract::State,
    response::{Html, IntoResponse},
    routing::get,
};
use handlebars::Handlebars;
use serde::Serialize;
use serde_json::json;

use crate::web::AppState;

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/opgaver", get(get_opgaver))
        .with_state(state)
}

async fn get_opgaver(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    render_with_layout(&state.hb, "opgaver", &json!({}), "Opgaver")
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
