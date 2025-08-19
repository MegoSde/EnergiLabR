use axum::{
    Router,
    extract::{Path, State},
    response::{Html, IntoResponse},
    routing::get,
};
use handlebars::Handlebars;
use serde::Serialize;
use serde_json::json;
use sqlx::{Error, Pool, Postgres};
use std::{collections::HashMap, sync::Arc, vec};

use crate::web::AppState;

include!(concat!(env!("OUT_DIR"), "/graph.rs"));

#[derive(Serialize, sqlx::FromRow)]
struct TestOverview {
    slug: String,
    test_id: i32,
    name: String,
    start_ts: chrono::NaiveDateTime,
    end_ts: Option<chrono::NaiveDateTime>,
    start_time: String,
    duration_hms: Option<String>,
    duration_sec: Option<f64>,
    joules: Option<String>,
    temperature: Option<String>,
}

#[derive(Serialize, sqlx::FromRow)]
struct States {
    id: i32,
    name: String,
    start_time: String,
    duration_hms: Option<String>,
    joules: Option<f64>,
    avg_watt: Option<f64>,
    avg_cpu: Option<f64>,
}

#[derive(Serialize)]
struct AxisInfo {
    value: String,
    x: i32,
    y: i32,
    x_axis: bool,
}

struct GroupData {
    rows: Vec<SVGRow>,
    min_value: f32,
    max_value: f32,
}

struct SVGRow {
    from_ts: i32,
    to_ts: i32,
    value: f32,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/tests", get(get_tests))
        .route("/test/{slug}", get(get_test))
        .with_state(state)
}

async fn get_tests(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let tests: Vec<TestOverview> = match sqlx::query_as::<_, TestOverview>(
        "SELECT * FROM tests_overview ORDER BY start_ts DESC",
    )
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

    render_with_layout(
        &state.hb,
        "tests",
        &json!({ "tests": tests }),
        "Testoversigt",
    )
}

async fn get_test(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let test = match sqlx::query!("SELECT id, name FROM test_sessions WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                format!("Ingen enhed med slug: {}", slug),
            )
                .into_response();
        }
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let states = match sqlx::query_as::<_, States>("SELECT ts.id, ts.name, to_char(ts.start_time, 'YYYY-MM-DD HH24:MI:SS') AS start_time, to_char(ts.end_time - ts.start_time, 'HH24:MI:SS') AS duration_hms, ROUND(SUM(CASE WHEN m.key = 'joules' THEN m.value ELSE 0 END)::NUMERIC, 2)::FLOAT8 AS joules, ROUND(AVG(CASE WHEN m.key = 'apower' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_watt, ROUND(AVG(CASE WHEN m.key = 'cpu' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_cpu FROM test_states ts LEFT JOIN measurements m ON m.session_id = ts.session_id AND m.timestamp BETWEEN ts.start_time AND ts.end_time AND m.key IN ('joules', 'apower', 'cpu') WHERE ts.session_id = $1 GROUP BY ts.id").bind(test.id).fetch_all(&state.db).await {
        Ok(data) => data,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let (paths, axis) = get_graph(test.id, &state.db).await;

    render_with_layout(
        &state.hb,
        "test_details",
        &json!({ "title": &test.name, "slug": slug, "paths": paths, "axis": axis, "states": &states }),
        &slug,
    )
}

async fn get_graph(id: i32, db: &Pool<Postgres>) -> (Vec<String>, Vec<AxisInfo>) {
    let mut paths: Vec<String> = vec![];
    let mut axis: Vec<AxisInfo> = vec![];

    let rows = match sqlx::query!(
        r#"
        SELECT source, key, extract(epoch from "from")::int AS from_ts, extract(epoch from "to")::int AS to_ts, value
        FROM compressed_measurements
        WHERE session_id = $1
        ORDER BY source, key, from_ts
        "#,
        id
        )
        .fetch_all(db)
        .await
        {
            Ok(data) => data,
            Err(_) => return (paths, axis),
    };

    let mut grouped: HashMap<(String, String), GroupData> = HashMap::new();
    let mut start_time = i32::MAX;
    let mut end_time = 0;

    for row in rows {
        let from_ts = row.from_ts.unwrap_or(0);
        let to_ts = row.to_ts.unwrap_or(0);

        let key = (row.source.clone(), row.key.clone());
        let val = row.value as f32;

        grouped
            .entry(key)
            .and_modify(|g| {
                g.rows.push(SVGRow {
                    from_ts: row.from_ts.unwrap_or(0),
                    to_ts: row.to_ts.unwrap_or(0),
                    value: val,
                });
                if val < g.min_value {
                    g.min_value = val;
                }
                if val > g.max_value {
                    g.max_value = val;
                }
            })
            .or_insert_with(|| GroupData {
                rows: vec![SVGRow {
                    from_ts: row.from_ts.unwrap_or(0),
                    to_ts: row.to_ts.unwrap_or(0),
                    value: val,
                }],
                min_value: val,
                max_value: val,
            });

        if from_ts < start_time {
            start_time = from_ts;
        }
        if to_ts > end_time {
            end_time = to_ts;
        }
    }

    let diff = end_time - start_time;
    let width: f32 = 1920.0 / diff as f32;

    let step = match diff {
        0..=10 => 1,
        11..=50 => 2,
        51..=100 => 5,
        101..=200 => 10,
        201..=500 => 20,
        _ => 50,
    };

    for n in (0..=diff).step_by(step) {
        axis.push(AxisInfo {
            value: n.to_string(),
            x: (n as f32 * width) as i32,
            y: 1100,
            x_axis: true,
        });
    }

    for (index, (_, group)) in grouped.iter().enumerate() {
        let mut path = String::new();

        let diff = group.max_value - group.min_value;
        let height: f32 = 1080.0 / diff as f32;

        let step = match diff {
            d if d <= 1.0 => 0.1,
            d if d <= 5.0 => 0.2,
            d if d <= 10.0 => 0.5,
            d if d <= 20.0 => 1.0,
            d if d <= 50.0 => 5.0,
            d if d <= 100.0 => 10.0,
            _ => 20.0,
        };

        let mut v = group.min_value;
        while v <= group.max_value {
            let label = if diff < 5.0 {
                format!("{:.1}", v)
            } else {
                format!("{:.0}", v)
            };

            axis.push(AxisInfo {
                value: label,
                x: -10 - index as i32 * 30,
                y: 1080 - ((v - group.min_value) * height).floor() as i32,
                x_axis: false,
            });

            v += step;
        }

        for row in &group.rows {
            let y = 1080.0 - ((row.value - group.min_value) as f32 * height).floor();

            if path.is_empty() {
                path.push_str(&format!(
                    "M {} {}",
                    ((row.from_ts - start_time) as f32 * width).floor(),
                    y
                ));

                if row.from_ts != row.to_ts {
                    path.push_str(&format!(
                        " {} {}",
                        ((row.to_ts - start_time) as f32 * width).floor(),
                        y
                    ));
                }
                continue;
            }

            if row.from_ts != row.to_ts {
                path.push_str(&format!(
                    " {} {}",
                    ((row.from_ts - start_time) as f32 * width).floor(),
                    y
                ));
            }

            path.push_str(&format!(
                " {} {}",
                ((row.to_ts - start_time) as f32 * width).floor(),
                y
            ));
        }

        paths.push(path);
    }

    return (paths, axis);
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
