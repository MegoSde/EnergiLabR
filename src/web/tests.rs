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

use crate::{
    ssh::{Client, ConnectError, connect},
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
        .route("/tests/new", post(create_test))
        .route("/test/{slug}", get(get_test).post(save_test))
        .route("/test/{slug}/run", post(run_test))
        .route("/plans", get(get_plans))
        .route("/plans/new", post(create_plan))
        .route("/plan/{slug}", get(get_plan).post(save_plan))
        .route("/plan/{slug}/run", post(run_plan))
        .with_state(state)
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
            (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke oprette plan").into_response()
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
        &json!({"data": plan.data.to_string(), "slug": slug, "tests": tests}),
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

    let row = sqlx::query!(
        r#"
        SELECT ip, port, username, password
        FROM server_config
        where slug = $1
        "#,
        body
    )
    .fetch_one(&state.db)
    .await
    .expect("Fejl ved hentning af server");

    let username = row.username.unwrap_or_else(|| "root".to_string());
    let password = row.password.unwrap_or_default();
    let ip = row.ip.unwrap_or_default();
    let port = row.port as u16;

    let session = match connect(username, password, ip, port).await {
        Ok(session) => Arc::new(session),
        Err(ConnectError::InvalidCredentials) => {
            return format!("Forkert username eller password").into_response();
        }
        Err(ConnectError::ConnectionFailed(e)) => {
            return format!("Forbindelsen fejlede: {}", e).into_response();
        }
        Err(ConnectError::AuthFailed(e)) => {
            return format!("Auth fejlede: {}", e).into_response();
        }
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

            run(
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
            .await
        }
    });

    (StatusCode::OK, format!("Planen {} kører nu", plan.name)).into_response()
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
            (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke oprette test").into_response()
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
        &json!({"data": opgave.data.to_string(), "slug": slug}),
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

    let row = sqlx::query!(
        r#"
        SELECT ip, port, username, password
        FROM server_config
        where slug = $1
        "#,
        body
    )
    .fetch_one(&state.db)
    .await
    .expect("Fejl ved hentning af server");

    let username = row.username.unwrap_or_else(|| "root".to_string());
    let password = row.password.unwrap_or_default();
    let ip = row.ip.unwrap_or_default();
    let port = row.port as u16;

    let session = match connect(username, password, ip, port).await {
        Ok(session) => Arc::new(session),
        Err(ConnectError::InvalidCredentials) => {
            return format!("Forkert username eller password").into_response();
        }
        Err(ConnectError::ConnectionFailed(e)) => {
            return format!("Forbindelsen fejlede: {}", e).into_response();
        }
        Err(ConnectError::AuthFailed(e)) => {
            return format!("Auth fejlede: {}", e).into_response();
        }
    };

    let name = opgave.name.clone();

    task::spawn(async move {
        run(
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
        .await;
    });

    (StatusCode::OK, format!("Testen {} kører nu", name)).into_response()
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
) {
    let items: Vec<Block> = match serde_json::from_value(opgave_data) {
        Ok(v) => v,
        Err(e) => {
            println!("Failed to parse JSON: {}", e);
            return;
        }
    };

    if items.is_empty() {
        println!("Der er ingen blocks at køre");
        return;
    }

    let first_item = items.first().unwrap();
    let (tx, rx) = oneshot::channel();
    let cmd = match first_item.kind == 1 {
        true => StreamCommand::UpdateState {
            action: StateAction::StartTest,
            name: Some(opgave_name),
            respond_to: tx,
            initial_state_name: Some(first_item.data.clone()),
            ref_test_id: Some(test_id),
            plan_session_id: plan_id,
        },
        _ => StreamCommand::UpdateState {
            action: StateAction::StartTest,
            name: Some(opgave_name),
            respond_to: tx,
            initial_state_name: None,
            ref_test_id: None,
            plan_session_id: None,
        },
    };

    match state.stream_tx.send(cmd) {
        Err(_) => {
            println!("Kunne ikke sende kommando");
            return;
        }
        Ok(_) => match tokio::time::timeout(Duration::from_secs(1), rx).await {
            Ok(Ok(Ok(()))) => {
                println!("Ændring gennemført");
            }
            Ok(Ok(Err(e))) => {
                println!("Fejl: {}", e);
                return;
            }
            Ok(Err(_recv_err)) => {
                println!("Fejl: Kanal modtagelse fejlede");
                return;
            }
            Err(_timeout) => {
                println!("Timeout: Intet svar fra måletråd");
            }
        },
    };

    let start_index = if first_item.kind == 1 { 1 } else { 0 };

    for item in &items[start_index..] {
        match item.kind {
            1 => {
                let (tx, rx) = oneshot::channel();
                let cmd = StreamCommand::UpdateState {
                    action: StateAction::ChangeState,
                    name: Some(item.data.clone()),
                    respond_to: tx,
                    initial_state_name: None,
                    ref_test_id: None,
                    plan_session_id: None,
                };

                match state.stream_tx.send(cmd) {
                    Err(_) => {
                        println!("Kunne ikke sende kommando");
                        return;
                    }
                    Ok(_) => match tokio::time::timeout(Duration::from_secs(1), rx).await {
                        Ok(Ok(Ok(()))) => {
                            println!("Ændring gennemført");
                        }
                        Ok(Ok(Err(e))) => {
                            println!("Fejl: {}", e);
                            return;
                        }
                        Ok(Err(_recv_err)) => {
                            println!("Fejl: Kanal modtagelse fejlede");
                            return;
                        }
                        Err(_timeout) => {
                            println!("Timeout: Intet svar fra måletråd");
                        }
                    },
                };
            }
            2 => {
                if let Ok(secs) = item.data.parse::<u64>() {
                    tokio::time::sleep(Duration::from_secs(secs)).await;
                } else {
                    println!("Ugyldigt sleep-tid: {}", item.data);
                }
            }
            3 => {
                for _ in 0..item
                    .times
                    .clone()
                    .unwrap_or("1".to_string())
                    .parse()
                    .unwrap()
                {
                    let mut channel = match session.channel_open_session().await {
                        Ok(c) => c,
                        Err(e) => {
                            println!("Fejl under åbning af kanal: {}", e);
                            return;
                        }
                    };

                    if let Err(e) = channel.exec(true, item.data.clone()).await {
                        println!("Fejl under exec: {}", e);
                        return;
                    }

                    while let Some(msg) = channel.wait().await {
                        match msg {
                            russh::ChannelMsg::ExitStatus { exit_status } => {
                                println!("Command exited with status: {}", exit_status);
                            }
                            russh::ChannelMsg::Eof => {
                                println!("Remote command completed (EOF)");
                                break;
                            }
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

    let (tx, rx) = oneshot::channel();
    let cmd = StreamCommand::UpdateState {
        action: StateAction::StopTest,
        name: Some(Local::now().to_string()),
        respond_to: tx,
        initial_state_name: None,
        ref_test_id: None,
        plan_session_id: None,
    };

    match state.stream_tx.send(cmd) {
        Err(_) => {
            println!("Kunne ikke sende kommando");
            return;
        }
        Ok(_) => match tokio::time::timeout(Duration::from_secs(1), rx).await {
            Ok(Ok(Ok(()))) => {
                println!("Ændring gennemført");
            }
            Ok(Ok(Err(e))) => {
                println!("Fejl: {}", e);
                return;
            }
            Ok(Err(_recv_err)) => {
                println!("Fejl: Kanal modtagelse fejlede");
                return;
            }
            Err(_timeout) => {
                println!("Timeout: Intet svar fra måletråd");
                return;
            }
        },
    };
}
