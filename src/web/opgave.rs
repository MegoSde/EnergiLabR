use std::{collections::HashMap, sync::Arc, thread, time::Duration};

use axum::{
    Form, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
};
use chrono::Local;
use handlebars::Handlebars;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slug::slugify;
use sqlx::Error;
use tokio::{sync::oneshot, task};

use crate::{
    ssh::{ConnectError, connect},
    web::{AppState, StateAction, StreamCommand},
};

#[derive(Serialize, sqlx::FromRow)]
struct Opgaver {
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

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/opgaver", get(get_opgaver))
        .route("/opgaver/new", post(create))
        .route("/opgave/{slug}", get(get_opgave).post(save_opgave))
        .route("/opgave/{slug}/run", post(run))
        .with_state(state)
}

async fn get_opgaver(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let opgaver: Vec<Opgaver> =
        match sqlx::query_as::<_, Opgaver>("SELECT id, slug, name FROM opgaver ORDER BY id")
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
        "opgaver",
        &json!({"opgaver": opgaver, "servers": server_list}),
        "Opgaver",
    )
}

async fn create(
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let db = &state.db;
    let name = form.get("name").cloned().unwrap_or_default();
    let slug = slugify(&name);
    match sqlx::query!(
        r#"
        INSERT INTO opgaver (name, slug)
        VALUES ($1, $2)
        "#,
        name,
        slug
    )
    .execute(db)
    .await
    {
        Ok(_) => Redirect::to(&format!("/opgave/{}", slug)).into_response(),
        Err(e) => {
            eprintln!("Fejl ved oprettelse af opgave: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Kunne ikke oprette opgave",
            )
                .into_response()
        }
    }
}

async fn get_opgave(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let opgave = match sqlx::query!("SELECT name, data FROM opgaver WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                format!("Ingen enhed med slug: {}", slug),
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
        "edit_opgave",
        &json!({"data": opgave.data.to_string(), "slug": slug}),
        format!("Redigér opgave: {}", opgave.name).as_str(),
    )
}

async fn save_opgave(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    Json(data): Json<Value>,
) -> impl IntoResponse {
    match sqlx::query!("UPDATE opgaver SET data = $1 WHERE slug = $2", data, slug)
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

async fn run(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    Json(data): Json<String>,
) -> impl IntoResponse {
    let opgave = match sqlx::query!("SELECT name, data FROM opgaver WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                StatusCode::NOT_FOUND,
                format!("Ingen enhed med slug: {}", slug),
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

    let items: Vec<Block> = serde_json::from_value(opgave.data).expect("Failed to parse JSON");

    if items.len() == 0 {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Der er ingen blocks at køre"),
        )
            .into_response();
    }

    let row = sqlx::query!(
        r#"
        SELECT ip, port, username, password
        FROM server_config
        where slug = $1
        "#,
        data
    )
    .fetch_one(&state.db)
    .await
    .expect("Fejl ved hentning af server");

    let username = row.username.unwrap_or_else(|| "root".to_string());
    let password = row.password.unwrap_or_default();
    let ip = row.ip.unwrap_or_default();
    let port = row.port as u16;

    let session = match connect(username, password, ip, port).await {
        Ok(session) => session,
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

    let first_item = items.first().unwrap();
    let (tx, rx) = oneshot::channel();
    let cmd = match first_item.kind == 1 {
        true => StreamCommand::UpdateState {
            action: StateAction::StartTest,
            name: Some(format!(
                "{}: {}",
                opgave.name,
                Local::now().format("%d-%m-%Y %H:%M").to_string(),
            )),
            respond_to: tx,
            initial_state_name: Some(first_item.data.clone()),
        },
        _ => StreamCommand::UpdateState {
            action: StateAction::StartTest,
            name: Some(format!(
                "{}: {}",
                opgave.name,
                Local::now().format("%d-%m-%Y %H:%M").to_string(),
            )),
            respond_to: tx,
            initial_state_name: None,
        },
    };

    match state.stream_tx.send(cmd) {
        Err(_) => {
            return format!("Kunne ikke sende kommando").into_response();
        }
        Ok(_) => match tokio::time::timeout(Duration::from_secs(1), rx).await {
            Ok(Ok(Ok(()))) => {
                println!("Ændring gennemført");
            }
            Ok(Ok(Err(e))) => {
                return format!("Fejl: {}", e).into_response();
            }
            Ok(Err(_recv_err)) => {
                return format!("Fejl: Kanal modtagelse fejlede").into_response();
            }
            Err(_timeout) => {
                println!("Timeout: Intet svar fra måletråd")
            }
        },
    };

    let start_index = if first_item.kind == 1 { 1 } else { 0 };

    task::spawn(async move {
        for item in &items[start_index..] {
            match item.kind {
                1 => {
                    let (tx, rx) = oneshot::channel();
                    let cmd = StreamCommand::UpdateState {
                        action: StateAction::ChangeState,
                        name: Some(item.data.clone()),
                        respond_to: tx,
                        initial_state_name: None,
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
                2 => thread::sleep(Duration::from_secs(item.data.parse().unwrap())),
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
    });

    (StatusCode::OK, format!("Opgave {} kører nu", opgave.name)).into_response()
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
