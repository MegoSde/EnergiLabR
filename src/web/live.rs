use axum::{Router, routing::get, response::{Response, IntoResponse}};
use std::{sync::Arc, collections::HashMap};
use tokio::sync::Mutex;
use prost::Message;
use bytes::Bytes;

include!(concat!(env!("OUT_DIR"), "/live_data.rs"));

pub async fn live_data_handler(data: Arc<Mutex<Vec<(String, std::collections::HashMap<String, f64>)>>>) -> Response {
    let data = data.lock().await;

    let mut devices = vec![];

    for (device_id, measurements) in data.iter() {
        let device = DeviceMeasurements {
            device_id: device_id.clone(),
            measurements: measurements.clone(),
        };
        devices.push(device);
    }

    let live_measurements = LiveMeasurements {
        devices,
    };
    
    let mut buf = Vec::new();
    live_measurements.encode(&mut buf).unwrap();

    (
        axum::http::StatusCode::OK,
        [("Content-Type", "application/octet-stream")],
        Bytes::from(buf),
    ).into_response()
}

