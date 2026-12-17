use axum::http::{HeaderValue, header::CACHE_CONTROL};
use axum::{
    Router,
    extract::State,
    response::{Html, IntoResponse},
    routing::{get, post},
};
use handlebars::{handlebars_helper, Handlebars};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot};
use tower::ServiceBuilder;
use tower_http::{
    compression::CompressionLayer, services::ServeDir, set_header::SetResponseHeaderLayer,
};

mod setup;
use setup::{handle_new_device, setup_detail_page, setup_page, update_device};
mod tests;
mod state;
mod results;
pub use state::StateAction;

mod live;
use live::ws_handler;

use crate::web::setup::{check_connection, setup_server_detail_page, update_server};

#[derive(Debug)]
pub enum StreamCommand {
    ReloadDevices,
    UpdateState {
        action: StateAction,
        name: Option<String>,
        respond_to: oneshot::Sender<Result<(), String>>,
        initial_state_name: Option<String>,
        ref_test_id: Option<i32>,
        plan_session_id: Option<i32>,
    },
}

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub run_slot: Arc<tokio::sync::Semaphore>,
    pub hb: Arc<Handlebars<'static>>,
    pub stream_tx: tokio::sync::mpsc::UnboundedSender<StreamCommand>,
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

#[derive(Deserialize)]
pub struct NewDeviceForm {
    pub name: String,
    pub device_type: String,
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
        run_slot: Arc::new(tokio::sync::Semaphore::new(1)),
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
        .route("/setup/{slug}/interfaces", post(setup::cpu_net_interfaces))
        .route("/setup/server/{slug}", get(setup_server_detail_page))
        .route("/setup/server/{slug}", post(update_server))
        .route("/setup/server/{slug}/check", get(check_connection))
        .route(
            "/setup/server/{slug}/ssh-key",
            axum::routing::put(setup::upload_ssh_key)
                .delete(setup::delete_ssh_key)
                .layer(axum::extract::DefaultBodyLimit::max(crate::ssh::MAX_KEY_BYTES)),
        )
        .merge(state::router(state.clone().into()))
        .merge(results::router(state.clone().into()))
        .merge(tests::router(state.clone().into()))
        .route(
            "/ws",
            get({
                let clients_for_ws = clients.clone();
                move |ws| ws_handler(ws, clients_for_ws)
            }),
        )
        .fallback_service(static_service)
        .layer(CompressionLayer::new())
        .with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], 3000));
    println!("Server listening on http://{}", addr);

    let listener = TcpListener::bind(addr).await?;
    axum::serve(listener, app.into_make_service()).await
}

fn form_message(
    state: &AppState,
    status: axum::http::StatusCode,
    title: &str,
    message: &str,
    return_url: &str,
) -> axum::response::Response {
    let html = state.hb.render(
        "form_message",
        &serde_json::json!({ "title": title, "message": message, "return_url": return_url }),
    ).and_then(|body| state.hb.render("layout", &serde_json::json!({ "title": title, "body": body })));
    match html {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            eprintln!("Kunne ikke vise formularsvar: {error}");
            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke vise siden.").into_response()
        }
    }
}

fn setup_handlebars() -> Arc<Handlebars<'static>> {
    let mut handlebars = Handlebars::new();

    handlebars_helper!(lowercase: |s: str| s.to_lowercase());
    handlebars.register_helper("lowercase", Box::new(lowercase));

    handlebars.register_template_file("_inline_style", "./templates/_inline_style.hbs").unwrap();
    handlebars.register_template_file("layout", "./templates/layout.hbs").unwrap();
    handlebars.register_template_file("form_message", "./templates/form_message.hbs").unwrap();
    handlebars.register_template_file("index", "./templates/index.hbs").unwrap();
    handlebars.register_template_file("live", "./templates/live.hbs").unwrap();
    handlebars.register_template_file("setup", "./templates/setup.hbs").unwrap();
    handlebars.register_template_file("state", "./templates/state.hbs").unwrap();
    handlebars.register_template_file("results_tests", "./templates/results_tests.hbs").unwrap();
    handlebars.register_template_file("results_plans", "./templates/results_plans.hbs").unwrap();
    handlebars.register_template_file("result_test_details", "./templates/result_test_details.hbs").unwrap();
    handlebars.register_template_file("result_plan_details", "./templates/result_plan_details.hbs").unwrap();
    handlebars.register_template_file("edit_sut_cpu_net", "./templates/edit_sut_cpu_net.hbs").unwrap();
    handlebars.register_template_file("edit_shelly_plugsg3", "./templates/edit_shelly_plugsg3.hbs").unwrap();
    handlebars.register_template_file("edit_server", "./templates/edit_server.hbs").unwrap();
    handlebars.register_template_file("tests", "./templates/tests.hbs").unwrap();
    handlebars.register_template_file("edit_test", "./templates/edit_test.hbs").unwrap();
    handlebars.register_template_file("plans", "./templates/plans.hbs").unwrap();
    handlebars.register_template_file("edit_plan", "./templates/edit_plan.hbs").unwrap();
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
