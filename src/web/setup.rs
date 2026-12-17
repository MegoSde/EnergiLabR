// src/web/setup.rs
use super::{AppState, NewDeviceForm, StreamCommand, form_message};
use crate::db::DeviceConfig;
use crate::measurement::{get_handler_for, get_registered_device_types};
use crate::ssh;
use axum::{
    body::Bytes,
    extract::{Form, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect},
};
use serde_json::json;
use slug::slugify;
use std::collections::HashMap;

pub async fn setup_page(State(state): State<AppState>) -> impl IntoResponse {
    let hb = &state.hb;
    let db = &state.db;
    let devices: Vec<DeviceConfig> =
        match sqlx::query_as::<_, DeviceConfig>("SELECT * FROM device_config ORDER BY id")
            .fetch_all(db)
            .await
        {
            Ok(rows) => rows,
            Err(e) => {
                eprintln!("DB error: {}", e);
                vec![]
            }
        };

    let device_list: Vec<_> = devices
        .iter()
        .map(|d| {
            json!({
                "name": d.name,
                "device_type": d.device_type,
                "slug": d.slug,
                "ip": d.ip
            })
        })
        .collect();

    let device_types = get_registered_device_types();

    let servers = sqlx::query_as::<_, (String, String, Option<String>)>(
        "SELECT name, slug, ip FROM server_config",
    )
    .fetch_all(db)
    .await
    .expect("Kunne ikke hente SUT");

    let server_list: Vec<_> = servers
        .into_iter()
        .map(|(name, slug, ip)| json!({"name": name, "slug": slug, "ip": ip}))
        .collect();

    let context =
        json!({ "devices": device_list, "device_types" : device_types, "servers": server_list });

    let body = match hb.render("setup", &context) {
        Ok(b) => b,
        Err(e) => format!("<p>Render error: {}</p>", e),
    };

    let layout_ctx = json!({
        "title": "Setup",
        "body": body
    });

    let full_page = hb
        .render("layout", &layout_ctx)
        .unwrap_or_else(|e| format!("<p>Layout render error: {}</p>", e));
    Html(full_page)
}

pub async fn handle_new_device(
    State(state): State<AppState>,
    Form(form): Form<NewDeviceForm>,
) -> impl IntoResponse {
    let db = &state.db;
    let slug = slugify(&form.name);

    if form.device_type == "server" {
        match sqlx::query!(
            r#"
        INSERT INTO server_config (name, slug)
        VALUES ($1, $2)
        "#,
            form.name,
            slug
        )
        .execute(db)
        .await
        {
            Ok(_) => Redirect::to(&format!("/setup/server/{}", slug)).into_response(),
            Err(e) => {
                eprintln!("Fejl ved indsættelse af device: {}", e);
                form_message(&state, StatusCode::INTERNAL_SERVER_ERROR,
                    "Oprettelse mislykkedes", "Kunne ikke oprette enheden.", "/setup")
            }
        }
    } else {
        match sqlx::query!(
            r#"
        INSERT INTO device_config (name, device_type, setup, slug, ip)
        VALUES ($1, $2, '{}'::jsonb, $3, NULL)
        "#,
            form.name,
            form.device_type,
            slug
        )
        .execute(db)
        .await
        {
            Ok(_) => {
                let _ = state.stream_tx.send(StreamCommand::ReloadDevices);
                Redirect::to(&format!("/setup/{}", slug)).into_response()
            }
            Err(e) => {
                eprintln!("Fejl ved indsættelse af device: {}", e);
                form_message(&state, StatusCode::INTERNAL_SERVER_ERROR,
                    "Oprettelse mislykkedes", "Kunne ikke oprette enheden.", "/setup")
            }
        }
    }
}

pub async fn setup_detail_page(
    Path(slug): Path<String>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let db = &state.db;
    let hb = &state.hb;
    let row = sqlx::query!(
        r#"
        SELECT id, name, device_type, ip, setup
        FROM device_config
        WHERE slug = $1
        "#,
        slug
    )
    .fetch_optional(db)
    .await;

    match row {
        Ok(Some(row)) => {
            let Some(def) = get_handler_for(&row.device_type) else {
                return (
                    StatusCode::BAD_REQUEST,
                    format!("Ukendt device_type: {}", row.device_type),
                )
                    .into_response();
            };

            let web = (def.web_support)();
            let (template_name, context) =
                web.render_edit_page(&row.name, &row.ip.as_deref().unwrap_or(""), &row.setup);

            let mut context = context;
            if row.device_type == CPU_NET_DEVICE {
                context["slug"] = json!(slug);
            }

            let body = match hb.render(template_name, &context) {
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
                "title": format!("Redigér enhed: {}", row.name),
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
        Ok(None) => (
            StatusCode::NOT_FOUND,
            format!("Ingen enhed med slug: {}", slug),
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("DB-fejl: {}", e)).into_response(),
    }
}

const CPU_NET_DEVICE: &str = "sut-cpu-net";

async fn device_type(db: &sqlx::PgPool, slug: &str) -> Result<String, (StatusCode, &'static str)> {
    sqlx::query_scalar("SELECT device_type FROM device_config WHERE slug = $1")
        .bind(slug)
        .fetch_optional(db)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke hente måleren."))?
        .ok_or((StatusCode::NOT_FOUND, "Måleren findes ikke."))
}

pub async fn cpu_net_interfaces(
    Path(slug): Path<String>,
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> Result<axum::Json<Vec<String>>, (StatusCode, &'static str)> {
    if device_type(&state.db, &slug).await? != CPU_NET_DEVICE {
        return Err((StatusCode::BAD_REQUEST, "Enheden er ikke en CPU/net-måler."));
    }
    let ip = form.get("ip").map(String::as_str).unwrap_or_default();
    crate::measurement::cpu_net_measurement::available_interfaces(ip)
        .await
        .map(axum::Json)
        .map_err(|message| (StatusCode::UNPROCESSABLE_ENTITY, message))
}

pub async fn update_device(
    Path(slug): Path<String>,
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let db = &state.db;

    let name = form.get("name").cloned().unwrap_or_default();
    let ip = form.get("ip").cloned().unwrap_or_default();
    let new_slug = slugify(&name);

    let kind = match device_type(db, &slug).await {
        Ok(kind) => kind,
        Err((status, message)) => return form_message(&state, status, "Kunne ikke gemme måleren", message, "/setup"),
    };
    let result = if kind == CPU_NET_DEVICE {
        let interface = form.get("interface").map(String::as_str).unwrap_or_default();
        if new_slug.is_empty() || interface.is_empty() {
            return form_message(&state, StatusCode::BAD_REQUEST, "Kunne ikke gemme måleren", "Angiv et navn og vælg et netværksinterface.", &format!("/setup/{slug}"));
        }
        if let Err(message) = crate::measurement::cpu_net_measurement::verify_interface(&ip, interface).await {
            return form_message(&state, StatusCode::UNPROCESSABLE_ENTITY, "Kunne ikke gemme måleren", message, &format!("/setup/{slug}"));
        }
        sqlx::query(
            "UPDATE device_config SET name = $1, ip = $2, slug = $3,
             setup = setup || jsonb_build_object('interface', $4::text)
             WHERE slug = $5 AND device_type = $6",
        )
        .bind(name)
        .bind(ip.trim())
        .bind(&new_slug)
        .bind(interface)
        .bind(&slug)
        .bind(CPU_NET_DEVICE)
        .execute(db)
        .await
    } else {
        sqlx::query!(
            r#"
        UPDATE device_config
        SET name = $1, ip = $2, slug = $3
        WHERE slug = $4
        "#,
            name,
            ip,
            new_slug,
            slug
        )
        .execute(db)
        .await
    };

    match result {
        Ok(result) if result.rows_affected() != 0 => {
            let _ = state.stream_tx.send(StreamCommand::ReloadDevices);
            if new_slug != slug {
                Redirect::to(&format!("/setup/{}", new_slug)).into_response()
            } else {
                form_message(&state, StatusCode::OK, "Måleren er gemt",
                    "Ændringerne er gemt i opsætningen.", "/setup")
            }
        }
        Ok(_) => form_message(&state, StatusCode::NOT_FOUND, "Måleren findes ikke",
            "Find måleren i oversigten, og prøv igen.", "/setup"),
        Err(error) => {
            eprintln!("Kunne ikke opdatere måleren: {error}");
            form_message(&state, StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke gemme måleren",
                "Ændringerne blev ikke gemt.", &format!("/setup/{slug}"))
        }
    }
}

pub async fn setup_server_detail_page(
    Path(slug): Path<String>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let db = &state.db;
    let hb = &state.hb;
    let row = find_sut(db, &slug).await;

    match row {
        Ok(Some(row)) => {
            let context = json!({
                "name": row.name,
                "ip": row.ip,
                "port": row.port,
                "username": row.username,
                "has_key": ssh::key_exists(row.id),
                "slug": row.slug,
            });
            let body = match hb.render("edit_server", &context) {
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
                "title": format!("Redigér SUT: {}", row.name),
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
        Ok(None) => (
            StatusCode::NOT_FOUND,
            format!("Ingen enhed med slug: {}", slug),
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("DB-fejl: {}", e)).into_response(),
    }
}

pub async fn update_server(
    Path(slug): Path<String>,
    State(state): State<AppState>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    let db = &state.db;

    let name = form.get("name").cloned().unwrap_or_default();
    let ip = form.get("ip").cloned().unwrap_or_default();
    let port = form
        .get("port")
        .and_then(|p| p.parse::<i32>().ok())
        .unwrap_or_default();
    let username = form.get("username").cloned().unwrap_or_default();
    let new_slug = slugify(&name);

    if new_slug.is_empty()
        || ip.trim().is_empty()
        || username.trim().is_empty()
        || !(1..=65535).contains(&port)
    {
        return form_message(&state, StatusCode::BAD_REQUEST, "Kunne ikke gemme SUT", "Angiv navn, adresse, brugernavn og en gyldig SSH-port.", &format!("/setup/server/{slug}"));
    }
    let result = sqlx::query(
        "UPDATE server_config SET name = $1, ip = $2, slug = $3, port = $4, username = $5 WHERE slug = $6"
    )
    .bind(name)
    .bind(ip.trim())
    .bind(&new_slug)
    .bind(port)
    .bind(username.trim())
    .bind(&slug)
    .execute(db)
    .await;

    match result {
        Ok(result) if result.rows_affected() != 0 => {
            Redirect::to(&format!("/setup/server/{new_slug}")).into_response()
        }
        Ok(_) => form_message(&state, StatusCode::NOT_FOUND, "SUT findes ikke", "Find SUT’en i oversigten, og prøv igen.", "/setup"),
        Err(e) => {
            eprintln!("Kunne ikke gemme SUT: {e}");
            form_message(&state, StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke gemme SUT", "Ændringerne blev ikke gemt.", &format!("/setup/server/{slug}"))
        }
    }
}

#[derive(sqlx::FromRow)]
struct Sut {
    id: i32,
    name: String,
    slug: String,
    ip: Option<String>,
    port: i32,
    username: Option<String>,
}

async fn find_sut(db: &sqlx::PgPool, slug: &str) -> Result<Option<Sut>, sqlx::Error> {
    sqlx::query_as("SELECT id, name, slug, ip, port, username FROM server_config WHERE slug = $1")
        .bind(slug)
        .fetch_optional(db)
        .await
}

type SutError = (StatusCode, &'static str);

async fn require_sut(db: &sqlx::PgPool, slug: &str) -> Result<Sut, SutError> {
    find_sut(db, slug)
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke hente SUT."))?
        .ok_or((StatusCode::NOT_FOUND, "SUT findes ikke."))
}

pub(super) async fn connect_sut(
    db: &sqlx::PgPool,
    slug: &str,
) -> Result<russh::client::Handle<ssh::Client>, SutError> {
    let sut = require_sut(db, slug).await?;
    let (Some(host), Some(username), Ok(port)) = (sut.ip, sut.username, u16::try_from(sut.port)) else {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "Udfyld SSH-indstillinger for SUT."));
    };
    if host.trim().is_empty() || username.trim().is_empty() || port == 0 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "Udfyld SSH-indstillinger for SUT."));
    }
    ssh::connect(sut.id, &username, &host, port)
        .await
        .map_err(|message| (StatusCode::UNPROCESSABLE_ENTITY, message))
}

pub async fn check_connection(
    Path(slug): Path<String>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match connect_sut(&state.db, &slug).await {
        Ok(_) => form_message(&state, StatusCode::OK, "SSH-forbindelsen virker",
            "EnergiLabR har logget ind på SUT’en.", &format!("/setup/server/{slug}")),
        Err((status, message)) => form_message(&state, status, "SSH-forbindelsen fejlede",
            message, &format!("/setup/server/{slug}")),
    }
}

pub async fn upload_ssh_key(
    Path(slug): Path<String>,
    State(state): State<AppState>,
    headers: HeaderMap,
    key: Bytes,
) -> Result<StatusCode, SutError> {
    if headers.get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok())
        != Some("application/octet-stream")
    {
        return Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, "Vælg en privat SSH-nøglefil."));
    }
    let sut = require_sut(&state.db, &slug).await?;
    match ssh::store_key(sut.id, &key) {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Err((
            StatusCode::BAD_REQUEST,
            "Vælg en privat Ed25519-nøgle uden adgangsfrase.",
        )),
        Err(_) => Err((StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke gemme SSH-nøglen.")),
    }
}

pub async fn delete_ssh_key(
    Path(slug): Path<String>,
    State(state): State<AppState>,
) -> Result<StatusCode, SutError> {
    let sut = require_sut(&state.db, &slug).await?;
    ssh::remove_key(sut.id)
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke fjerne SSH-nøglen."))?;
    Ok(StatusCode::NO_CONTENT)
}
