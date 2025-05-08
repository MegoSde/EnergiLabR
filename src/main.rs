// src/main.rs
mod measurement;
mod web;
mod db;

use std::sync::Arc;
use std::collections::HashMap;
use measurement::measurement_api::MeasurementDevice;
use measurement::{get_handler_for, register_devices};
use tokio::{task, time::{Instant, Duration, interval}};
use tokio::sync::{Mutex, mpsc::UnboundedSender};
use tokio::signal;
use prost::Message;
use std::env;
use dotenvy::dotenv;
use sqlx::postgres::PgPoolOptions;

include!(concat!(env!("OUT_DIR"), "/live_data.rs"));

#[tokio::main]
async fn main() {
    // Init device registry
    register_devices();

    // Load environment and connect to DB
    dotenv().ok();
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .expect("Kunne ikke forbinde til database");

    // Hent aktive devices fra DB
    let device_rows = sqlx::query!(
        r#"
        SELECT name, device_type, ip, setup
        FROM device_config
        WHERE ip IS NOT NULL AND ip <> ''
        ORDER BY id
        "#
    )
    .fetch_all(&pool)
    .await
    .expect("Kunne ikke hente device konfigurationer");

    let mut loaded_devices: Vec<Box<dyn MeasurementDevice>> = vec![];

    for row in device_rows {
        if let Some(def) = get_handler_for(&row.device_type) {
            let instance = (def.constructor)(row.name.clone(), row.ip.clone().unwrap_or_else(|| "127.0.0.1".to_string()), row.setup.clone());
            loaded_devices.push(instance);
        } else {
            eprintln!("Advarsel: Ukendt device_type '{}'", row.device_type);
        }
    }

    let devices: Arc<Mutex<Vec<Box<dyn MeasurementDevice>>>> = Arc::new(Mutex::new(loaded_devices));

    // Live måledata til HTML-side (SSR)
    let live_data = Arc::new(Mutex::new(vec![]));

    // Liste over aktive WebSocket-klienter
    let clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>> = Arc::new(Mutex::new(vec![]));

    let devices_clone = devices.clone();
    let live_data_clone = live_data.clone();
    let clients_clone = clients.clone();

    // Tråd til måling og WebSocket broadcasting
    task::spawn(async move {
        let mut ticker = interval(Duration::from_secs(1));
        let mut last_time = Instant::now();

        loop {
            ticker.tick().await;

            let now = Instant::now();
            let delta_time = now.duration_since(last_time).as_secs_f64();
            last_time = now;

            let mut devices = devices_clone.lock().await;
            let mut protobuf_devices = vec![];
            let mut snapshot = vec![];

            for device in devices.iter_mut() {
                let reading = device.get_measurement(delta_time).await;

                snapshot.push((device.id(), reading.clone())); // til SSR

                let mut measurements = HashMap::new();
                for (k, v) in &reading {
                    measurements.insert(k.clone(), *v);
                }

                protobuf_devices.push(DeviceMeasurements {
                    device_id: device.id(),
                    measurements,
                });
            }

            // Opdater live-data (SSR)
            {
                let mut live = live_data_clone.lock().await;
                live.clear();
                live.extend(snapshot);
            }

            // Send data til alle websocket-klienter
            let message = LiveMeasurements {
                devices: protobuf_devices,
            };

            let mut buf = Vec::new();
            if message.encode(&mut buf).is_ok() {
                let clients = clients_clone.lock().await;
                for client in clients.iter() {
                    let _ = client.send(buf.clone());
                }
            }
        }
    });

    // Start webserver og vent på Ctrl+C
    tokio::select! {
        res = web::run_server(pool, clients) => {
            if let Err(e) = res {
                eprintln!("Webserveren stoppede med fejl: {}", e);
            }
        }
        _ = signal::ctrl_c() => {
            println!("Ctrl+C modtaget, lukker serveren ned...");
        }
    }

    println!("Server stoppet. Farvel!");
}

