use axum::{
    Form, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect},
    routing::{get, post},
};
use handlebars::Handlebars;
use serde::Serialize;
use serde_json::json;
use sqlx::Error;
use std::{collections::HashMap, sync::Arc, vec};
use time::PrimitiveDateTime;

use crate::web::{AppState, form_message};

#[derive(Serialize, sqlx::FromRow)]
struct ResultOverview {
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

#[derive(Serialize, sqlx::FromRow)]
struct RawData {
    id: i32,
    session_id: Option<i32>,
    timestamp: chrono::NaiveDateTime,
    source: String,
    key: String,
    value: f64,
}

#[derive(Serialize, Debug, Clone)]
struct TestCell {
    name: String,
    value: String,
    raw_value: Option<f64>,
}

#[derive(Serialize)]
struct TestsTable {
    headers: Vec<String>,
    minimum_width_rem: usize,
    rows: Vec<HashMap<String, TestCell>>,
}

#[derive(Debug)]
struct Row {
    test_type: String,
    test_name: String,
    start_time: PrimitiveDateTime,
    joules: Option<f64>,
    cpu_avg: Option<f64>,
    work_joules: Option<f64>,
    work_cpu_avg: Option<f64>,
}

pub fn router(state: Arc<AppState>) -> Router<AppState> {
    Router::new()
        .route("/results/tests", get(get_results_tests))
        .route("/results/plans", get(get_results_plans))
        .route("/results/tests/{slug}", get(get_test_result))
        .route("/results/tests/{slug}/delete", post(delete_test_result))
        .route("/results/plans/{slug}", get(get_plan_result))
        .route("/results/{slug}/data", get(get_raw_data))
        .with_state(state)
}

async fn get_results_tests(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let results: Vec<ResultOverview> = match sqlx::query_as::<_, ResultOverview>(
        "SELECT * FROM results_overview where plan_session_id is null ORDER BY start_ts DESC",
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
        "results_tests",
        &json!({ "results": results }),
        "Resultater",
    )
}

async fn delete_test_result(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    if form.get("confirm").map(String::as_str) != Some("yes") {
        return form_message(&state, StatusCode::BAD_REQUEST, "Kunne ikke slette resultatet", "Bekræft sletningen først.", "/results/tests");
    }

    let result = sqlx::query(
        "DELETE FROM test_sessions
         WHERE slug = $1 AND plan_session_id IS NULL AND end_time IS NOT NULL",
    )
    .bind(slug)
    .execute(&state.db)
    .await;

    match result {
        Ok(result) if result.rows_affected() == 0 => form_message(&state, StatusCode::NOT_FOUND, "Kunne ikke slette resultatet",
            "Der findes ingen afsluttet individuel kørsel, som kan slettes.", "/results/tests"),
        Ok(_) => Redirect::to("/results/tests").into_response(),
        Err(error) => {
            eprintln!("Kunne ikke slette testresultat: {error}");
            form_message(&state, StatusCode::INTERNAL_SERVER_ERROR, "Kunne ikke slette resultatet", "Prøv igen fra oversigten.", "/results/tests")
        }
    }
}

async fn get_results_plans(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let plan_sessions =
        sqlx::query!("select name, slug from plan_sessions order by started_at desc")
            .fetch_all(&state.db)
            .await
            .expect("Kunne ikke hente Plan Sessions");

    let plan_sessions_json: Vec<_> = plan_sessions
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
        "results_plans",
        &json!({ "plan_sessions": plan_sessions_json }),
        "Resultater",
    )
}

async fn get_test_result(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let test = match sqlx::query!(
        "SELECT id, name, graph_data FROM test_sessions WHERE slug = $1",
        slug
    )
    .fetch_one(&state.db)
    .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                format!("Ingen test resultat med slug: {}", slug),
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

    let graph_data = test.graph_data.unwrap_or_else(|| json!([]));

    let states = match sqlx::query_as::<_, States>(
        "WITH state_intervals AS (
                SELECT
                    id,
                    session_id,
                    name,
                    start_time,
                    -- End time is the start of the next state or far future for the last state
                    COALESCE(
                        LEAD(start_time) OVER (PARTITION BY session_id ORDER BY start_time),
                        (SELECT MAX(timestamp) FROM measurements WHERE session_id = $1)
                    ) AS end_time
                FROM test_states
                WHERE session_id = $1
            )
            SELECT
                si.id,
                si.name,
                to_char(si.start_time, 'YYYY-MM-DD HH24:MI:SS') AS start_time,
                to_char(si.end_time - si.start_time, 'HH24:MI:SS') AS duration_hms,

                ROUND(SUM(m.value) FILTER (WHERE m.key = 'joules')::NUMERIC, 2)::FLOAT8 AS joules,
                ROUND(AVG(m.value) FILTER (WHERE m.key = 'apower')::NUMERIC, 1)::FLOAT8 AS avg_watt,
                ROUND(AVG(m.value) FILTER (WHERE m.key = 'cpu')::NUMERIC, 1)::FLOAT8 AS avg_cpu

            FROM state_intervals si
            LEFT JOIN measurements m
                ON m.session_id = si.session_id
            AND m.key IN ('joules', 'apower', 'cpu')
            AND m.timestamp >= si.start_time
            AND m.timestamp < si.end_time

            GROUP BY si.id, si.name, si.start_time, si.end_time
            ORDER BY si.id ASC;",
    )
    .bind(test.id)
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
        "result_test_details",
        &json!({ "title": &test.name, "slug": slug,  "states": &states, "graph": graph_data }),
        &slug,
    )
}

async fn get_plan_result(
    Path(slug): Path<String>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let plan = match sqlx::query!("SELECT id, name FROM plan_sessions WHERE slug = $1", slug)
        .fetch_one(&state.db)
        .await
    {
        Ok(data) => data,
        Err(Error::RowNotFound) => {
            return (
                axum::http::StatusCode::NOT_FOUND,
                format!("Ingen plan resultat med slug: {}", slug),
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

    let rows: Vec<Row> = match sqlx::query_as!(
        Row,
        r#"
        WITH state_intervals AS (
            SELECT
                id,
                session_id,
                name,
                start_time,
                COALESCE(
                    LEAD(start_time) OVER (PARTITION BY session_id ORDER BY start_time),
                    '9999-12-31'::timestamp
                ) AS end_time
            FROM test_states
            WHERE session_id IN (
                SELECT id FROM test_sessions WHERE plan_session_id = $1
            )
        )
        SELECT
            t.name AS test_type,
            ts.name AS test_name,
            ts.start_time,

            SUM(m.value) FILTER (WHERE m.key = 'joules' 
                                AND m.timestamp >= si.start_time 
                                AND m.timestamp < si.end_time) AS joules,

            AVG(m.value) FILTER (WHERE m.key = 'cpu' 
                                AND m.timestamp >= si.start_time 
                                AND m.timestamp < si.end_time) AS cpu_avg,

            SUM(m.value) FILTER (WHERE m.key = 'joules' 
                                AND LOWER(si.name) = 'work'
                                AND m.timestamp >= si.start_time 
                                AND m.timestamp < si.end_time) AS work_joules,

            AVG(m.value) FILTER (WHERE m.key = 'cpu' 
                                AND LOWER(si.name) = 'work'
                                AND m.timestamp >= si.start_time 
                                AND m.timestamp < si.end_time) AS work_cpu_avg

        FROM test_sessions ts
        JOIN tests t 
            ON ts.ref_test_id = t.id

        LEFT JOIN state_intervals si
            ON si.session_id = ts.id

        LEFT JOIN measurements m
            ON m.session_id = ts.id
        AND m.key IN ('joules', 'cpu')
        AND m.timestamp >= si.start_time
        AND m.timestamp < si.end_time

        WHERE ts.plan_session_id = $1
        GROUP BY t.name, ts.name, ts.start_time
        ORDER BY ts.start_time ASC;
        "#,
        plan.id
    )
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                format!("Databasefejl: {}", e),
            )
                .into_response();
        }
    };

    let has_work_data = rows
        .iter()
        .any(|r| r.work_joules.is_some() || r.work_cpu_avg.is_some());

    let joules_table = build_tests_table(
        &rows,
        |r: &Row| r.joules,
        |r: &Row| r.test_type.clone(),
        |r: &Row| r.test_name.clone(),
        |r: &Row| r.start_time,
        "J",
    );

    let cpu_table = build_tests_table(
        &rows,
        |r: &Row| r.cpu_avg.map(round2),
        |r: &Row| r.test_type.clone(),
        |r: &Row| r.test_name.clone(),
        |r: &Row| r.start_time,
        "%",
    );

    let work_joules_table = if has_work_data {
        Some(build_tests_table(
            &rows,
            |r: &Row| r.work_joules,
            |r: &Row| r.test_type.clone(),
            |r: &Row| r.test_name.clone(),
            |r: &Row| r.start_time,
            "J",
        ))
    } else {
        None
    };

    let work_cpu_table = if has_work_data {
        Some(build_tests_table(
            &rows,
            |r: &Row| r.work_cpu_avg.map(round2),
            |r: &Row| r.test_type.clone(),
            |r: &Row| r.test_name.clone(),
            |r: &Row| r.start_time,
            "%",
        ))
    } else {
        None
    };

    let mut tables = vec![
        json!({"data": joules_table, "name": "Total Joules", "column": "Joules"}),
        json!({"data": cpu_table, "name": "Total CPU %", "column": "CPU %"}),
    ];

    if let Some(work_joules) = work_joules_table {
        tables.push(json!({"data": work_joules, "name": "Work State Joules", "column": "Joules"}));
    }
    if let Some(work_cpu) = work_cpu_table {
        tables.push(json!({"data": work_cpu, "name": "Work State CPU %", "column": "CPU %"}));
    }

    let results: Vec<ResultOverview> = match sqlx::query_as::<_, ResultOverview>(
        "SELECT * FROM results_overview where plan_session_id = $1 ORDER BY start_ts DESC",
    )
    .bind(plan.id)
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
        "result_plan_details",
        &json!({
            "name": plan.name,
            "results": results,
            "tables": tables,
        }),
        "Resultater",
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
                format!("Ingen resultat med slug: {}", slug),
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

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().copied().sum::<f64>() / values.len() as f64)
    }
}

fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let len = values.len();
    Some(if len % 2 == 0 {
        (values[len / 2 - 1] + values[len / 2]) / 2.0
    } else {
        values[len / 2]
    })
}

fn stddev(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return None;
    }
    let m = mean(values)?;
    let variance =
        values.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (values.len() as f64 - 1.0);
    Some(variance.sqrt())
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn build_tests_table<F, G, H, T>(
    rows: &[Row],
    value_fn: F,
    group_by_fn: G,
    name_fn: H,
    time_fn: T,
    unit: &str,
) -> TestsTable
where
    F: Fn(&Row) -> Option<f64>,
    G: Fn(&Row) -> String,
    H: Fn(&Row) -> String,
    T: Fn(&Row) -> PrimitiveDateTime,
{
    let mut grouped: HashMap<String, Vec<TestCell>> = HashMap::new();
    let mut first_seen: HashMap<String, PrimitiveDateTime> = HashMap::new();

    for row in rows {
        let test_type = group_by_fn(row);
        let cell = TestCell {
            name: name_fn(row),
            raw_value: value_fn(row),
            value: value_fn(row)
                .map(|v| format!("{:.2} {}", v, unit))
                .unwrap_or_else(|| "-".to_string()),
        };
        grouped.entry(test_type.clone()).or_default().push(cell);
        first_seen.entry(test_type.clone()).or_insert(time_fn(row));
    }

    let mut headers: Vec<(String, PrimitiveDateTime)> = first_seen.into_iter().collect();
    headers.sort_by_key(|(_, time)| *time);
    let headers: Vec<String> = headers.into_iter().map(|(name, _)| name).collect();

    let max_len = grouped.values().map(|v| v.len()).max().unwrap_or(0);
    let mut table_rows: Vec<HashMap<String, TestCell>> = Vec::new();

    for i in 0..max_len {
        let mut row_map: HashMap<String, TestCell> = HashMap::new();
        for header in &headers {
            if let Some(cell_list) = grouped.get(header) {
                if let Some(cell) = cell_list.get(i) {
                    row_map.insert(header.clone(), cell.clone());
                }
            }
        }
        table_rows.push(row_map);
    }

    let mut avg_row: HashMap<String, TestCell> = HashMap::new();
    let mut median_row: HashMap<String, TestCell> = HashMap::new();
    let mut stddev_row: HashMap<String, TestCell> = HashMap::new();

    for header in &headers {
        let mut values: Vec<f64> = grouped
            .get(header)
            .unwrap_or(&vec![])
            .iter()
            .filter_map(|c| c.raw_value)
            .collect();

        if values.is_empty() {
            continue;
        }

        let avg = mean(&values).map(round2);
        let med = median(&mut values).map(round2);
        let std = stddev(&values);
        let std_percent = match (std, avg) {
            (Some(s), Some(m)) if m != 0.0 => Some(round2((s / m) * 100.0)),
            _ => None,
        };

        avg_row.insert(
            header.clone(),
            TestCell {
                name: "Gennemsnit".into(),
                raw_value: None,
                value: avg
                    .map(|v| format!("{:.2} {}", v, unit))
                    .unwrap_or_else(|| "-".to_string()),
            },
        );
        median_row.insert(
            header.clone(),
            TestCell {
                name: "Median".into(),
                raw_value: None,
                value: med
                    .map(|v| format!("{:.2} {}", v, unit))
                    .unwrap_or_else(|| "-".to_string()),
            },
        );
        stddev_row.insert(
            header.clone(),
            TestCell {
                name: "Std. afvigelse (%)".into(),
                raw_value: None,
                value: std_percent
                    .map(|v| format!("{:.2} %", v))
                    .unwrap_or_else(|| "-".to_string()),
            },
        );
    }

    let mut table_rows_with_stats = Vec::new();
    table_rows_with_stats.push(avg_row);
    table_rows_with_stats.push(median_row);
    table_rows_with_stats.push(stddev_row);
    table_rows_with_stats.extend(table_rows);

    TestsTable {
        minimum_width_rem: headers.len() * 14,
        headers,
        rows: table_rows_with_stats,
    }
}
