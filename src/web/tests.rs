use axum::{
    Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use handlebars::Handlebars;
use serde::Serialize;
use serde_json::json;
use sqlx::{Error, Pool, Postgres};
use std::{cmp, collections::HashMap, sync::Arc, vec};

use crate::web::AppState;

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
}

#[derive(Serialize)]
struct GridLine {
    x: i32,
}

#[derive(Serialize)]
struct GraphData {
    path: String,
    color: String,
    axis: Vec<AxisInfo>,
    enhed: String,
    index: i32,
    key: String,
    source: String,
}

#[derive(Serialize)]
struct GraphState {
    from_ts: i32,
    to_ts: i32,
    name: String,
    color: String,
    text_x: i32,
}

#[derive(Serialize, sqlx::FromRow)]
struct RawData {
    id: i32,
    session_id: Option<i32>,
    timestamp: chrono::NaiveDateTime,
    source: String,
    key: String,
    value: f64,
}

struct GroupData {
    rows: Vec<SVGRow>,
    min_value: f32,
    max_value: f32,
    key: String,
    source: String,
}

struct SVGRow {
    from_ts: i32,
    to_ts: i32,
    value: f32,
}

const HEIGHT: f32 = 1080.0;
const WIDTH: f32 = 1920.0;

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/tests", get(get_tests))
        .route("/test/{slug}", get(get_test))
        .route("/test/{slug}/data", get(get_raw_data))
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

    let states = match sqlx::query_as::<_, States>("SELECT ts.id, ts.name, to_char(ts.start_time, 'YYYY-MM-DD HH24:MI:SS') AS start_time, to_char(ts.end_time - ts.start_time, 'HH24:MI:SS') AS duration_hms, ROUND(SUM(CASE WHEN m.key = 'joules' THEN m.value ELSE 0 END)::NUMERIC, 2)::FLOAT8 AS joules, ROUND(AVG(CASE WHEN m.key = 'apower' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_watt, ROUND(AVG(CASE WHEN m.key = 'cpu' THEN m.value END)::NUMERIC, 1)::FLOAT8 AS avg_cpu FROM test_states ts LEFT JOIN measurements m ON m.session_id = ts.session_id AND m.timestamp BETWEEN ts.start_time AND ts.end_time AND m.key IN ('joules', 'apower', 'cpu') WHERE ts.session_id = $1 GROUP BY ts.id ORDER BY id asc").bind(test.id).fetch_all(&state.db).await {
        Ok(data) => data,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let (graphs, axis, graph_states, lines) = get_graph(test.id, &state.db).await;

    render_with_layout(
        &state.hb,
        "test_details",
        &json!({ "title": &test.name, "slug": slug, "graphs": graphs, "axis": axis, "states": &states, "graph_states": graph_states, "lines": lines }),
        &slug,
    )
}

async fn get_raw_data(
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

    let rows = match sqlx::query_as::<_, RawData>(
        r#"
        SELECT id, session_id, timestamp, source, key, value
        FROM measurements
        where session_id = $1
        ORDER BY id
        "#,
    )
    .bind(test.id)
    .fetch_all(&state.db)
    .await
    {
        Ok(data) => data,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch data".to_string(),
            )
                .into_response();
        }
    };

    let mut wtr = csv::WriterBuilder::new()
        .delimiter(b';')
        .from_writer(vec![]);

    for row in rows {
        if let Err(_) = wtr.serialize(row) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to serialize CSV".to_string(),
            )
                .into_response();
        }
    }

    let csv_data = match String::from_utf8(wtr.into_inner().unwrap()) {
        Ok(csv) => csv,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to convert CSV to UTF-8".to_string(),
            )
                .into_response();
        }
    };

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv"),
            (
                header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{}_data.csv\"", slug),
            ),
        ],
        csv_data,
    )
        .into_response()
}

async fn get_graph(
    id: i32,
    db: &Pool<Postgres>,
) -> (
    Vec<GraphData>,
    Vec<AxisInfo>,
    Vec<GraphState>,
    Vec<GridLine>,
) {
    let mut graphs: Vec<GraphData> = vec![];
    let mut axis: Vec<AxisInfo> = vec![];
    let mut graph_states: Vec<GraphState> = vec![];
    let mut lines: Vec<GridLine> = vec![];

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
            Err(_) => return (graphs, axis, graph_states, lines),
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
                key: row.key.clone(),
                source: row.source.clone(),
            });

        if from_ts < start_time {
            start_time = from_ts;
        }
        if to_ts > end_time {
            end_time = to_ts;
        }
    }

    let diff = end_time - start_time;
    let width: f32 = WIDTH / diff as f32;

    let states = sqlx::query!(
        r#"
        SELECT name, extract(epoch from start_time)::int AS start_ts, extract(epoch from end_time)::int AS end_ts
        FROM test_states
        WHERE session_id = $1
        ORDER BY start_time
        "#,
        id
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();

    graph_states = states
        .into_iter()
        .map(|s| {
            let from = ((s.start_ts.unwrap_or(0) - start_time) as f32 * width).floor() as i32;
            let to =
                (cmp::min(s.end_ts.unwrap_or(0) - start_time, diff) as f32 * width).floor() as i32;

            let color = match s.name.as_str() {
                "Idle" => "#e7e7e7",
                "Warmup" => "#f6f2cf",
                "Work" => "#d2e6d3",
                "Cooldown" => "#f6e1c3",
                _ => "#eee",
            }
            .to_string();
            GraphState {
                name: s.name,
                from_ts: from,
                to_ts: to - from,
                color,
                text_x: (to + from) / 2,
            }
        })
        .collect();

    let step = match diff {
        0..=10 => 1,
        11..=50 => 2,
        51..=100 => 5,
        101..=200 => 10,
        201..=500 => 20,
        501..=1000 => 50,
        1001..=2000 => 100,
        2001..=5000 => 200,
        _ => 500,
    };

    axis.push(AxisInfo {
        value: "0".to_string(),
        x: 0,
        y: 1100,
    });

    for n in ((step as i32)..=diff).step_by(step) {
        let x = (n as f32 * width) as i32;
        axis.push(AxisInfo {
            value: n.to_string(),
            x,
            y: 1100,
        });
        lines.push(GridLine { x });
    }

    let mut grouped_vec: Vec<((String, String), GroupData)> = grouped.into_iter().collect();
    grouped_vec.sort_by(|a, b| a.0.cmp(&b.0));

    for (index, (_, group)) in grouped_vec.iter_mut().enumerate() {
        let mut graph = GraphData {
            path: String::new(),
            color: match group.key.as_str() {
                "cpu" => "red",
                "apower" => "#3da6cc",
                _ => "black",
            }
            .to_string(),
            axis: vec![],
            enhed: match group.key.as_str() {
                "cpu" => "%",
                "apower" => "W",
                _ => "",
            }
            .to_string(),
            index: -10 - index as i32 * 30,
            key: group.key.clone(),
            source: group.source.clone(),
        };

        let mut diff = group.max_value - group.min_value;
        if diff == 0.0 {
            let label = format!("{:.1}", group.min_value);
            let y = (1080.0 / 2.0) as i32;

            graph.axis.push(AxisInfo {
                value: label,
                x: -10 - index as i32 * 30,
                y: y,
            });

            let row = &group.rows[0];
            graph.path.push_str(&format!(
                "M {} {}",
                ((row.from_ts - start_time) as f32 * width).floor(),
                y
            ));

            if row.from_ts != row.to_ts {
                graph.path.push_str(&format!(
                    " {} {}",
                    ((row.to_ts - start_time) as f32 * width).floor(),
                    y
                ));
            }
            graphs.push(graph);
            continue;
        }

        let factor = match diff {
            0.0..=10.0 => 10.0,
            10.1..=100.0 => 1.0,
            _ => 0.1,
        };

        let step = (diff / 5.0 * factor).ceil() / factor;
        diff = step * 5.0;

        let height: f32 = HEIGHT / diff as f32;

        let mut v = 0.0;
        while v <= diff {
            let label = if diff < 5.0 {
                format!("{:.1}", v + group.min_value)
            } else {
                format!("{:.0}", v + group.min_value)
            };

            graph.axis.push(AxisInfo {
                value: label,
                x: -10 - index as i32 * 30,
                y: 1080 - (v * height).floor() as i32,
            });

            v += step;
        }

        for row in &group.rows {
            let y = 1080.0 - ((row.value - group.min_value) as f32 * height).floor();

            if graph.path.is_empty() {
                graph.path.push_str(&format!(
                    "M {} {}",
                    ((row.from_ts - start_time) as f32 * width).floor(),
                    y
                ));

                if row.from_ts != row.to_ts {
                    graph.path.push_str(&format!(
                        " {} {}",
                        ((row.to_ts - start_time) as f32 * width).floor(),
                        y
                    ));
                }
                continue;
            }

            if row.from_ts != row.to_ts {
                graph.path.push_str(&format!(
                    " {} {}",
                    ((row.from_ts - start_time) as f32 * width).floor(),
                    y
                ));
            }

            graph.path.push_str(&format!(
                " {} {}",
                ((row.to_ts - start_time) as f32 * width).floor(),
                y
            ));
        }

        graphs.push(graph);
    }

    return (graphs, axis, graph_states, lines);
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
