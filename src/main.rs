// src/main.rs
mod measurement;
mod web;
mod db;

use std::sync::Arc;
use std::collections::HashMap;
use measurement::measurement_api::MeasurementDevice;
use measurement::{get_handler_for, register_devices};
use tokio::{task, time::{Instant, Duration, interval}};
use tokio::sync::{Mutex, mpsc::{UnboundedSender, unbounded_channel}};
use tokio::signal;
use prost::Message;
use std::env;
use dotenvy::dotenv;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use web::StreamCommand;
include!(concat!(env!("OUT_DIR"), "/live_data.rs"));

#[tokio::main]
async fn main() {
    register_devices();

    dotenv().ok();
    let database_url = env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .expect("Kunne ikke forbinde til database");

    let (tx, rx) = unbounded_channel::<StreamCommand>();
    let clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>> = Arc::new(Mutex::new(vec![]));
    let clients_clone = clients.clone();
    let pool_clone = pool.clone();

    // Tråd til måling og WebSocket broadcasting
    task::spawn(async move {
        let mut ticker = interval(Duration::from_secs(1));
        let mut last_time = Instant::now();
        let mut devices: Vec<Box<dyn MeasurementDevice>> = load_devices_from_db(&pool_clone).await;

        let mut rx = rx;

        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    let now = Instant::now();
                    let delta_time = now.duration_since(last_time).as_secs_f64();
                    last_time = now;

                    let mut protobuf_devices = vec![];
                    let mut snapshot = vec![];

                    for device in devices.iter_mut() {
                        let reading = device.get_measurement(delta_time).await;

                        snapshot.push((device.id(), reading.clone()));

                        let mut measurements = HashMap::new();
                        for (k, v) in &reading {
                            measurements.insert(k.clone(), *v);
                        }

                        protobuf_devices.push(DeviceMeasurements {
                            device_id: device.id(),
                            measurements,
                        });
                    }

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
                Some(StreamCommand::ReloadDevices) = rx.recv() => {
                    println!("[stream] Genindlæser devices fra DB...");
                    devices = load_devices_from_db(&pool_clone).await;
                }
            }
        }
    });

    // Start webserver og vent på Ctrl+C
    tokio::select! {
        res = web::run_server(pool, clients, tx) => {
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

async fn load_devices_from_db(pool: &PgPool) -> Vec<Box<dyn MeasurementDevice>> {
    let rows = sqlx::query!(
        r#"
        SELECT name, device_type, ip, setup
        FROM device_config
        WHERE ip IS NOT NULL AND ip <> ''
        ORDER BY id
        "#
    )
    .fetch_all(pool)
    .await
    .expect("Kunne ikke hente devices");

    let mut devices = vec![];
    for row in rows {
        if let Some(def) = get_handler_for(&row.device_type) {
            let ip = row.ip.unwrap_or_else(|| "127.0.0.1".to_string());
            let instance = (def.constructor)(row.name.clone(), ip, row.setup.clone());
            devices.push(instance);
        } else {
            eprintln!("Ukendt device_type: {}", row.device_type);
        }
    }

    devices
}

