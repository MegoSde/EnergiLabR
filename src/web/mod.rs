use axum::{
    Router,
    routing::{get, post},
    extract::ws::{WebSocketUpgrade, WebSocket, Message::Binary},
    extract::{Form, State, Path},
    response::{Html, IntoResponse, Redirect},
    http::StatusCode,
};
use std::sync::Arc;
use std::collections::HashMap;
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc::UnboundedSender};
use tower_http::{services::ServeDir, compression::CompressionLayer, set_header::SetResponseHeaderLayer};
use tower::ServiceBuilder;
use axum::http::{HeaderValue, header::CACHE_CONTROL};
use handlebars::Handlebars;
use serde::{Serialize, Deserialize};
use sqlx::PgPool;
use slug::slugify;
use crate::db::DeviceConfig;
use crate::measurement::{get_registered_device_types, get_handler_for};

#[derive(Debug)]
pub enum StreamCommand {
    ReloadDevices,
}

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub hb: Arc<Handlebars<'static>>,
    pub stream_tx: tokio::sync::mpsc::UnboundedSender<StreamCommand>,
}

#[derive(Deserialize)]
pub struct NewDeviceForm {
    name: String,
    device_type: String,
}

#[derive(Serialize)]
pub struct Measurement {
    pub domid: String,
    pub value: f64,
}

#[derive(Serialize)]
pub struct Device {
    pub domid: String,
    pub measurements: HashMap<String, Measurement>,
}

#[derive(Serialize)]
pub struct TemplateContext {
    pub title: String,
    pub devices: HashMap<String, Device>,
}

#[derive(Serialize)]
struct TemplateContextWithBody {
    title: String,
    body: String,
}

pub async fn run_server(
    pool: sqlx::PgPool,
    clients: Arc<Mutex<Vec<tokio::sync::mpsc::UnboundedSender<Vec<u8>>>>>,
    stream_tx: tokio::sync::mpsc::UnboundedSender<StreamCommand>,
) -> Result<(), std::io::Error> {
    let handlebars = setup_handlebars();
    let state = AppState {
        db: pool,
        hb: handlebars.clone(),
        stream_tx,
    };

    let cache_layer = SetResponseHeaderLayer::overriding(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );

    let static_service = ServiceBuilder::new()
        .layer(CompressionLayer::new())
        .layer(cache_layer.clone())
        .service(ServeDir::new("./public"));

    let pkg_service = ServiceBuilder::new()
        .layer(CompressionLayer::new())
        .layer(cache_layer)
        .service(ServeDir::new("./pkg"));

    let app = Router::new()
        .nest_service("/pkg", pkg_service)
        .route("/", get(frontpage))
        .route("/setup", get(setup_page))
        .route("/setup/new", post(handle_new_device))
        .route("/setup/{slug}", get(setup_detail_page))
        .route("/setup/{slug}", post(update_device))
        .route("/ws", get({
            let clients_for_ws = clients.clone();
            move |ws| ws_handler(ws, clients_for_ws)
        }))
        .fallback_service(static_service)
        .layer(CompressionLayer::new())
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], 3000));
    println!("Server listening on http://{}", addr);

    let listener = TcpListener::bind(addr).await?;
    axum::serve(listener, app.into_make_service()).await
}

fn setup_handlebars() -> Arc<Handlebars<'static>> {
    let mut handlebars = Handlebars::new();
    handlebars.register_template_file("_inline_style", "./templates/_inline_style.hbs").unwrap();
    handlebars.register_template_file("layout", "./templates/layout.hbs").unwrap();
    handlebars.register_template_file("index", "./templates/index.hbs").unwrap();
    handlebars.register_template_file("live", "./templates/live.hbs").unwrap();
    handlebars.register_template_file("setup", "./templates/setup.hbs").unwrap();
    handlebars.register_template_file("edit_sut_cpu_net", "./templates/edit_sut_cpu_net.hbs").unwrap();
    Arc::new(handlebars)
}

pub async fn frontpage(State(state): State<AppState>) -> impl IntoResponse {
    let hb = &state.hb;
    println!("[frontpage] starter");

    let devices: HashMap<String, Device> = HashMap::new();

    let ctx = TemplateContext {
        title: "EnergiLab".to_string(),
        devices,
    };

    let body = match hb.render("index", &ctx) {
        Ok(b) => {
            println!("[frontpage] index.hbs renderet");
            b
        }
        Err(e) => {
            eprintln!("[frontpage] FEJL i index.hbs rendering: {e}");
            format!("<p>Rendering fejlede: {e}</p>")
        }
    };

    let layout_ctx = TemplateContextWithBody {
        title: ctx.title.clone(),
        body,
    };

    let full_page = match hb.render("layout", &layout_ctx) {
        Ok(p) => {
            println!("[frontpage] layout.hbs renderet");
            p
        }
        Err(e) => {
            eprintln!("[frontpage] FEJL i layout.hbs rendering: {e}");
            format!("<p>Layout rendering fejlede: {e}</p>")
        }
    };

    println!("[frontpage] returnerer HTML");

    Html(full_page)
}

async fn ws_handler(ws: WebSocketUpgrade, clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, clients))
}

async fn handle_socket(mut socket: WebSocket, clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();

    clients.lock().await.push(tx);

    while let Some(msg) = rx.recv().await {
        if socket.send(Binary(msg.into())).await.is_err() {
            println!("WebSocket send fejlede — lukker forbindelse.");
            break;
        }
    }

    clients.lock().await.retain(|t| !t.is_closed());
    println!("WebSocket klient afbrudt og fjernet");
}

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
        serde_json::json!({
            "name": d.name,
            "device_type": d.device_type,
            "slug": d.slug,
            "ip": d.ip
        })
    }).collect();

    let device_types = get_registered_device_types();

    let context = serde_json::json!({ "devices": device_list, "device_types" : device_types });

    let body = match hb.render("setup", &context) {
        Ok(b) => b,
        Err(e) => format!("<p>Render error: {}</p>", e),
    };

    let layout_ctx = serde_json::json!({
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
    println!("[setup_detail_page] slug = {}", slug);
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

            let layout_ctx = serde_json::json!({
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
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("DB-fejl: {}", e),
        )
            .into_response(),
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
        )
            .into_response(),
    }
}

