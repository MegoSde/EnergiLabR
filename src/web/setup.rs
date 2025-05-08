// src/web/setup.rs
use axum::{extract::{Form, Path, State}, response::{Html, IntoResponse, Redirect}, http::StatusCode};
use serde_json::json;
use slug::slugify;
use std::collections::HashMap;
use crate::db::DeviceConfig;
use crate::measurement::{get_registered_device_types, get_handler_for};
use super::{AppState, StreamCommand, NewDeviceForm };

pub async fn setup_page(State(state): State<AppState>) -> impl IntoResponse {
    let hb = &state.hb;
    let db  = &state.db;
    let devices: Vec<DeviceConfig> = match sqlx::query_as::<_, DeviceConfig>("SELECT * FROM device_config ORDER BY id")
        .fetch_all(db)
        .await {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("DB error: {}", e);
            vec![]
        }
    };

    let device_list: Vec<_> = devices.iter().map(|d| {
        json!({
            "name": d.name,
            "device_type": d.device_type,
            "slug": d.slug,
            "ip": d.ip
        })
    }).collect();

    let device_types = get_registered_device_types();

    let context = json!({ "devices": device_list, "device_types" : device_types });

    let body = match hb.render("setup", &context) {
        Ok(b) => b,
        Err(e) => format!("<p>Render error: {}</p>", e),
    };

    let layout_ctx = json!({
        "title": "Setup",
        "body": body
    });

    let full_page = hb.render("layout", &layout_ctx).unwrap_or_else(|e| format!("<p>Layout render error: {}</p>", e));
    Html(full_page)
}

pub async fn handle_new_device(
    State(state): State<AppState>,
    Form(form): Form<NewDeviceForm>,
) -> impl IntoResponse {
    let db = &state.db;
    let slug = slugify(&form.name);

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
        },
        Err(e) => {
            eprintln!("Fejl ved indsættelse af device: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke oprette device").into_response()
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
                ).into_response();
            };

            let web = (def.web_support)();
            let (template_name, context) =
                web.render_edit_page(&row.name, &row.ip.as_deref().unwrap_or(""), &row.setup);

            let body = match hb.render(template_name, &context) {
                Ok(b) => b,
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("Template fejl: {}", e),
                    ).into_response();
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
                ).into_response(),
            }
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            format!("Ingen enhed med slug: {}", slug),
        ).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("DB-fejl: {}", e),
        ).into_response(),
    }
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

    let result = sqlx::query!(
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
    .await;

    match result {
        Ok(_) => {
            let _ = state.stream_tx.send(StreamCommand::ReloadDevices);
            if new_slug != slug {
                Redirect::to(&format!("/setup/{}", new_slug)).into_response()
            } else {
                Html("<p>Ændringer gemt. <a href=\"/setup\">Tilbage til oversigt</a></p>").into_response()
            }
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Kunne ikke opdatere: {}", e),
        ).into_response(),
    }
}

