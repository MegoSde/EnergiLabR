// src/web/state.rs
use crate::web::{AppState, StreamCommand, form_message};
use axum::{
    Router,
    extract::{Form, State},
    http::StatusCode,
    response::{Html, IntoResponse},
    routing::get,
};
use handlebars::Handlebars;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::oneshot;

#[derive(Serialize)]
struct StateContext {
    active_test: Option<String>,
    current_state: Option<String>,
    status_msg: Option<String>,
    status_class: Option<String>,
    suggested_name: Option<String>,
}
impl StateContext {
    fn with_suggestions(
        active_test: Option<String>,
        current_state: Option<String>,
        status_msg: Option<String>,
        status_class: Option<String>,
    ) -> Self {
        let suggested_name = match (&active_test, current_state.as_deref()) {
            (Some(_), Some("Idle")) => Some("Warmup".to_string()),
            (Some(_), Some("Warmup")) => Some("Work".to_string()),
            (Some(_), Some("Work")) => Some("Cooldown".to_string()),
            _ => None,
        };

        StateContext {
            active_test,
            current_state,
            status_msg,
            status_class,
            suggested_name,
        }
    }
}

#[derive(Deserialize)]
struct StateForm {
    action: String,
    name: Option<String>,
}

#[derive(Debug)]
pub enum StateAction {
    StartTest,
    StopTest,
    ChangeState,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/state", get(get_state).post(post_state))
        .with_state(state)
}

pub async fn get_state(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let (active_test, current_state) = get_active_test_and_state(&state.db).await;
    let context = StateContext::with_suggestions(active_test, current_state, None, None);

    render_with_layout(&state.hb, "state", &context, "Stateoversigt")
}

async fn post_state(
    State(state): State<Arc<AppState>>,
    Form(form): Form<StateForm>,
) -> impl IntoResponse {
    let (tx, rx) = oneshot::channel();
    let action = match form.action.as_str() {
        "start" => StateAction::StartTest,
        "stop" => StateAction::StopTest,
        "change" => StateAction::ChangeState,
        _ => {
            let context = StateContext::with_suggestions(
                None,
                None,
                Some("Ukendt handling".into()),
                Some("fail".into()),
            );
            return render_with_layout(&state.hb, "state", &context, "Statefejl");
        }
    };

    let _permit = if matches!(action, StateAction::StartTest) {
        match state.run_slot.try_acquire() {
            Ok(permit) => Some(permit),
            Err(_) => return form_message(&state, StatusCode::CONFLICT, "Kørslen kunne ikke starte", "Der er allerede en test eller plan i gang.", "/state"),
        }
    } else {
        None
    };

    let cmd = StreamCommand::UpdateState {
        action,
        name: form.name.clone(),
        respond_to: tx,
        initial_state_name: None,
        ref_test_id: None,
        plan_session_id: None,
    };

    let status = match state.stream_tx.send(cmd) {
        Err(_) => Err("Kunne ikke sende kommando".into()),
        Ok(_) => match rx.await {
            Ok(Ok(())) => Ok("Ændring gennemført".into()),
            Ok(Err(e)) => Err(format!("Fejl: {}", e)),
            Err(_recv_err) => Err("Fejl: Kanal modtagelse fejlede".into()),
        },
    };

    let (active_test, current_state) = get_active_test_and_state(&state.db).await;

    let context = StateContext::with_suggestions(
        active_test,
        current_state,
        Some(status.clone().unwrap_or_else(|e| e)),
        Some(if status.is_ok() { "success" } else { "fail" }.into()),
    );

    render_with_layout(&state.hb, "state", &context, "Resultat")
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
                StatusCode::INTERNAL_SERVER_ERROR,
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
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Layout render fejl: {}", e),
        )
            .into_response(),
    }
}

async fn get_active_test_and_state(db: &sqlx::PgPool) -> (Option<String>, Option<String>) {
    let row = sqlx::query!("SELECT test_name, state_name FROM current_test_state")
        .fetch_optional(db)
        .await
        .ok()
        .flatten();

    match row {
        Some(r) => (r.test_name, r.state_name),
        None => (None, None),
    }
}
