use std::{collections::HashMap, sync::Arc, time::Duration};

use axum::{
    Form, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
};
use chrono::Local;
use handlebars::Handlebars;
use russh::client::Handle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slug::slugify;
use sqlx::Error;
use tokio::{sync::oneshot, task};

use super::{form_message, setup::connect_sut};

use crate::{
    ssh::Client,
    web::{AppState, StateAction, StreamCommand},
};

#[derive(Serialize, sqlx::FromRow)]
struct Tests {
    id: i32,
    slug: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct Block {
    data: String,
    #[serde(rename = "type")]
    kind: u8,
    times: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TestBlock {
    slug: String,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/tests", get(get_tests))
        .route("/runs/status", get(run_status))
        .route("/tests/new", post(create_test))
        .route("/test/{slug}", get(get_test).post(save_test))
        .route("/test/{slug}/rename", post(rename_test))
        .route("/test/{slug}/run", post(run_test))
        .route("/plans", get(get_plans))
        .route("/plans/new", post(create_plan))
        .route("/plan/{slug}", get(get_plan).post(save_plan))
        .route("/plan/{slug}/run", post(run_plan))
        .with_state(state)
}

const RUN_BUSY: &str = "Der er allerede en test eller plan i gang.";

async fn has_active_session(state: &AppState) -> Result<bool, (StatusCode, &'static str)> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM test_sessions WHERE end_time IS NULL)")
        .fetch_one(&state.db)
        .await
        .map_err(|error| {
            eprintln!("Kunne ikke kontrollere aktiv kørsel: {error}");
            (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke kontrollere kørslens status.")
        })
}

async fn reserve_run(
    state: &AppState,
) -> Result<tokio::sync::OwnedSemaphorePermit, (StatusCode, &'static str)> {
    let permit = state.run_slot.clone().try_acquire_owned()
        .map_err(|_| (StatusCode::CONFLICT, RUN_BUSY))?;
    if has_active_session(state).await? {
        return Err((StatusCode::CONFLICT, RUN_BUSY));
    }
    Ok(permit)
}

async fn run_status(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, &'static str)> {
    let busy = state.run_slot.available_permits() == 0 || has_active_session(&state).await?;
    Ok(Json(json!({ "busy": busy })))
}

async fn get_plans(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let plans: Vec<Tests> =
        match sqlx::query_as::<_, Tests>("SELECT id, slug, name FROM plans ORDER BY id")
            .fetch_all(&state.db)
            .await
        {
            Ok(data) => data,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Databasefejl: {}", e),
                )
                    .into_response();
            }
        };

    let servers = sqlx::query!("select name, slug from server_config")
        .fetch_all(&state.db)
        .await
        .expect("Kunne ikke hente servers");

    let server_list: Vec<_> = servers
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "slug": s.slug,
            })
        })
        .collect();

    render_with_layout(
        &state.hb,
        "plans",
        &json!({"plans": plans, "servers": server_list}),
        "Planer",
    )
}

async fn create_plan(
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let db = &state.db;
    let name = form.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return form_message(&state, StatusCode::BAD_REQUEST, "Kunne ikke oprette planen", "Planen skal have et navn.", "/plans");
    }
    let slug = slugify(&name);
    match sqlx::query!(
        r#"
        INSERT INTO plans (name, slug)
        VALUES ($1, $2)
        "#,
        name,
        slug
    )
    .execute(db)
    .await
    {
        Ok(_) => Redirect::to(&format!("/plan/{}", slug)).into_response(),
        Err(e) => {
            eprintln!("Fejl ved oprettelse af plan: {}", e);
            form_message(&state, StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke oprette planen", "Prøv igen fra oversigten.", "/plans")
        }
    }
}

async fn get_plan(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let plan = match sqlx::query!("SELECT name, data FROM plans WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                format!("Ingen plan med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let tests: Vec<Tests> =
        match sqlx::query_as::<_, Tests>("SELECT id, slug, name FROM tests ORDER BY id")
            .fetch_all(&state.db)
            .await
        {
            Ok(data) => data,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Databasefejl: {}", e),
                )
                    .into_response();
            }
        };

    render_with_layout(
        &state.hb,
        "edit_plan",
        &json!({"data": plan.data.to_string(), "slug": slug, "name": plan.name, "tests": tests}),
        format!("Redigér plan: {}", plan.name).as_str(),
    )
}

async fn save_plan(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    Json(data): Json<Value>,
) -> impl IntoResponse {
    match sqlx::query!("UPDATE plans SET data = $1 WHERE slug = $2", data, slug)
        .execute(&state.db)
        .await
    {
        Ok(_) => (StatusCode::OK, "Gemt!").into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Databasefejl: {}", e),
        )
            .into_response(),
    }
}

async fn run_plan(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    body: String,
) -> impl IntoResponse {
    let permit = match reserve_run(&state).await {
        Ok(permit) => permit,
        Err(error) => return error.into_response(),
    };

    let plan = match sqlx::query!("SELECT id, name, data FROM plans WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                format!("Ingen plan med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let items: Vec<TestBlock> = serde_json::from_value(plan.data).expect("Failed to parse JSON");

    if items.len() == 0 {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Der er ingen test at køre"),
        )
            .into_response();
    }

    let session = match connect_sut(&state.db, &body).await {
        Ok(session) => Arc::new(session),
        Err(error) => return error.into_response(),
    };

    let plan_session_name = format!("{}: {}", plan.name, Local::now().format("%d-%m-%Y %H:%M"));
    let plan_session_slug = slugify(&plan_session_name);

    let plan_session_id = match sqlx::query!(
        r#"
        INSERT INTO plan_sessions (name, slug, plan_id)
        VALUES ($1, $2, $3)
        RETURNING id
        "#,
        plan_session_name,
        plan_session_slug,
        plan.id
    )
    .fetch_one(&state.db)
    .await
    {
        Ok(record) => record.id,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Fejl ved oprettelse af plan session: {}", e),
            )
                .into_response();
        }
    };

    task::spawn(async move {
        let _permit = permit;
        let mut counters: HashMap<String, usize> = HashMap::new();

        for item in items {
            let opgave = match sqlx::query!(
                "SELECT id, name, data FROM tests WHERE slug = $1",
                item.slug
            )
            .fetch_one(&state.db)
            .await
            {
                Ok(data) => data,
                Err(Error::RowNotFound) => {
                    println!("Ingen test med slug: {}", item.slug);
                    continue;
                }
                Err(e) => {
                    println!("Databasefejl: {}", e);
                    return;
                }
            };

            let count = counters
                .entry(item.slug.clone())
                .and_modify(|c| *c += 1)
                .or_insert(1);

            if let Err(error) = run(
                opgave.id,
                Some(plan_session_id),
                format!(
                    "{} #{}: {}",
                    opgave.name,
                    count,
                    Local::now().format("%d-%m-%Y %H:%M")
                ),
                opgave.data,
                session.clone(),
                state.clone(),
            )
            .await {
                eprintln!("Planen blev afbrudt: {error}");
                break;
            }
        }
    });

    (StatusCode::OK, format!("Start af planen {} er sat i gang.", plan.name)).into_response()
}

async fn get_tests(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tests: Vec<Tests> =
        match sqlx::query_as::<_, Tests>("SELECT id, slug, name FROM tests ORDER BY id")
            .fetch_all(&state.db)
            .await
        {
            Ok(data) => data,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Databasefejl: {}", e),
                )
                    .into_response();
            }
        };

    let servers = sqlx::query!("select name, slug from server_config")
        .fetch_all(&state.db)
        .await
        .expect("Kunne ikke hente servers");

    let server_list: Vec<_> = servers
        .iter()
        .map(|s| {
            json!({
                "name": s.name,
                "slug": s.slug,
            })
        })
        .collect();

    render_with_layout(
        &state.hb,
        "tests",
        &json!({"tests": tests, "servers": server_list}),
        "Test",
    )
}

async fn create_test(
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let db = &state.db;
    let name = form.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return form_message(&state, StatusCode::BAD_REQUEST, "Kunne ikke oprette testen", "Testen skal have et navn.", "/tests");
    }
    let slug = slugify(&name);
    match sqlx::query!(
        r#"
        INSERT INTO tests (name, slug)
        VALUES ($1, $2)
        "#,
        name,
        slug
    )
    .execute(db)
    .await
    {
        Ok(_) => Redirect::to(&format!("/test/{}", slug)).into_response(),
        Err(e) => {
            eprintln!("Fejl ved oprettelse af test: {}", e);
            form_message(&state, StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke oprette testen", "Prøv igen fra oversigten.", "/tests")
        }
    }
}

async fn rename_test(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let name = form.get("name").map(|name| name.trim()).unwrap_or_default();
    if name.is_empty() {
        return form_message(&state, StatusCode::BAD_REQUEST, "Kunne ikke omdøbe testen", "Testen skal have et navn.", "/tests");
    }

    // Plans refer to the stable slug, and recorded sessions refer to the test ID.
    let result = sqlx::query("UPDATE tests SET name = $1 WHERE slug = $2")
        .bind(name)
        .bind(slug)
        .execute(&state.db)
        .await;

    match result {
        Ok(result) if result.rows_affected() == 0 => {
            form_message(&state, StatusCode::NOT_FOUND, "Kunne ikke omdøbe testen", "Testen findes ikke.", "/tests")
        }
        Ok(_) => Redirect::to("/tests").into_response(),
        Err(Error::Database(error)) if error.is_unique_violation() => {
            form_message(&state, StatusCode::CONFLICT, "Kunne ikke omdøbe testen", "Der findes allerede en test med det navn.", "/tests")
        }
        Err(error) => {
            eprintln!("Kunne ikke omdøbe test: {error}");
            form_message(&state, StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke omdøbe testen", "Kunne ikke omdøbe testen.", "/tests")
        }
    }
}

async fn get_test(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let opgave = match sqlx::query!("SELECT name, data FROM tests WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                format!("Ingen test med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    render_with_layout(
        &state.hb,
        "edit_test",
        &json!({"data": opgave.data.to_string(), "slug": slug, "name": opgave.name}),
        format!("Redigér test: {}", opgave.name).as_str(),
    )
}

async fn save_test(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    Json(data): Json<Value>,
) -> impl IntoResponse {
    match sqlx::query!("UPDATE tests SET data = $1 WHERE slug = $2", data, slug)
        .execute(&state.db)
        .await
    {
        Ok(_) => (StatusCode::OK, "Gemt!").into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Databasefejl: {}", e),
        )
            .into_response(),
    }
}

async fn run_test(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    body: String,
) -> impl IntoResponse {
    let permit = match reserve_run(&state).await {
        Ok(permit) => permit,
        Err(error) => return error.into_response(),
    };

    let opgave = match sqlx::query!("SELECT id, name, data FROM tests WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                format!("Ingen test med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let session = match connect_sut(&state.db, &body).await {
        Ok(session) => Arc::new(session),
        Err(error) => return error.into_response(),
    };

    let name = opgave.name.clone();

    task::spawn(async move {
        let _permit = permit;
        if let Err(error) = run(
            opgave.id,
            None,
            format!(
                "{}: {}",
                opgave.name,
                Local::now().format("%d-%m-%Y %H:%M").to_string(),
            ),
            opgave.data,
            session,
            state,
        )
        .await {
            eprintln!("Testen blev afbrudt: {error}");
        }
    });

    (StatusCode::OK, format!("Start af testen {} er sat i gang.", name)).into_response()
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

async fn run(
    test_id: i32,
    plan_id: Option<i32>,
    opgave_name: String,
    opgave_data: serde_json::Value,
    session: Arc<Handle<Client>>,
    state: Arc<AppState>,
) -> Result<(), String> {
    let items: Vec<Block> = serde_json::from_value(opgave_data).map_err(|error| error.to_string())?;
    let first = items.first().ok_or("Der er ingen trin at køre.")?;
    let initial_state = (first.kind == 1).then(|| first.data.clone());

    update_run_state(
        &state,
        StateAction::StartTest,
        Some(opgave_name),
        initial_state,
        Some(test_id),
        plan_id,
    ).await?;

    let result = run_blocks(&state, &session, &items[usize::from(first.kind == 1)..]).await;
    let stop = update_run_state(&state, StateAction::StopTest, None, None, None, None).await;
    result.and(stop)
}

async fn update_run_state(
    state: &AppState,
    action: StateAction,
    name: Option<String>,
    initial_state_name: Option<String>,
    ref_test_id: Option<i32>,
    plan_session_id: Option<i32>,
) -> Result<(), String> {
    let (respond_to, response) = oneshot::channel();
    state.stream_tx.send(StreamCommand::UpdateState {
        action,
        name,
        respond_to,
        initial_state_name,
        ref_test_id,
        plan_session_id,
    }).map_err(|_| "Kunne ikke sende kommando til måletråden.")?;
    response.await.map_err(|_| "Måletråden lukkede, før den svarede.")?
}

async fn run_blocks(
    state: &AppState,
    session: &Handle<Client>,
    items: &[Block],
) -> Result<(), String> {
    for item in items {
        match item.kind {
            1 => {
                update_run_state(
                    state, StateAction::ChangeState, Some(item.data.clone()), None, None, None,
                ).await?;
            }
            2 => {
                if let Ok(secs) = item.data.parse::<u64>() {
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                } else {
                    println!("Ugyldigt sleep-tid: {}", item.data);
                }
            }
            3 => {
                let repeats = item.times.as_deref().unwrap_or("1").parse::<u64>()
                    .map_err(|_| "Ugyldigt antal gentagelser.")?;
                for _ in 0..repeats {
                    let mut channel = session.channel_open_session().await
                        .map_err(|error| format!("Fejl under åbning af SSH-kanal: {error}"))?;
                    channel.exec(true, item.data.clone()).await
                        .map_err(|error| format!("Fejl under SSH-kommando: {error}"))?;

                    while let Some(msg) = channel.wait().await {
                        match msg {
                            russh::ChannelMsg::ExitStatus { exit_status } => {
                                println!("Command exited with status: {}", exit_status);
                            }
                            russh::ChannelMsg::Eof => {}
                            russh::ChannelMsg::Close => break,
                            russh::ChannelMsg::Data { ref data } => {
                                println!("stdout: {}", String::from_utf8_lossy(data));
                            }
                            russh::ChannelMsg::ExtendedData { ref data, .. } => {
                                println!("stderr: {}", String::from_utf8_lossy(data));
                            }
                            other => {
                                println!("Other channel message: {:?}", other);
                            }
                        }
                    }
                }
            }
            _ => println!("Unknown type: {}", item.kind),
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::{Semaphore, mpsc};

    #[tokio::test]
    async fn test_and_plan_starts_reject_an_existing_reservation() {
        let state = Arc::new(AppState {
            db: sqlx::PgPool::connect_lazy("postgres://unused@localhost/unused").unwrap(),
            run_slot: Arc::new(Semaphore::new(1)),
            hb: Arc::new(Handlebars::new()),
            stream_tx: mpsc::unbounded_channel().0,
        });
        let _reservation = state.run_slot.clone().try_acquire_owned().unwrap();
        let test = run_test(Path("test".into()), State(state.clone()), "sut".into()).await;
        let plan = run_plan(Path("plan".into()), State(state), "sut".into()).await;
        assert_eq!(test.into_response().status(), StatusCode::CONFLICT);
        assert_eq!(plan.into_response().status(), StatusCode::CONFLICT);
    }
}
