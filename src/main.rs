// src/main.rs
mod measurement;
mod web;
mod db;

use std::sync::Arc;
use std::collections::HashMap;
use std::env;
use time::{OffsetDateTime, PrimitiveDateTime};
use dotenvy::dotenv;
use prost::Message;
use sqlx::{postgres::PgPoolOptions, PgPool};
use tokio::{
    signal,
    sync::{mpsc::UnboundedSender, mpsc::unbounded_channel, Mutex},
    task,
    time::{Duration, interval},
};

use futures::future::join_all;

use measurement::measurement_api::MeasurementDevice;
use measurement::{get_handler_for, register_devices};
use web::{StreamCommand, StateAction};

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

    let (tx, mut rx) = unbounded_channel::<StreamCommand>();
    let clients: Arc<Mutex<Vec<UnboundedSender<Vec<u8>>>>> = Arc::new(Mutex::new(vec![]));
    let clients_clone = clients.clone();
    let pool_clone = pool.clone();

    task::spawn(async move {
        let mut ticker = interval(Duration::from_secs(1));
        let mut devices: Vec<Box<dyn MeasurementDevice>> =
            load_devices_from_db(&pool_clone).await;

        loop {
            ticker.tick().await;

            // Fælles timestamp afrundet til hele sekund
            let now: OffsetDateTime = OffsetDateTime::now_utc().replace_nanosecond(0).unwrap();
            let timestamp = PrimitiveDateTime::new(now.date(), now.time());

            // Håndter evt. kommandoer
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    StreamCommand::ReloadDevices => {
                        println!("[stream] Genindlæser devices fra DB...");
                        devices = load_devices_from_db(&pool_clone).await;
                    }
                    StreamCommand::UpdateState {
                        action,
                        name,
                        respond_to,
                    } => {
                        println!(
                            "[stream] Opdatering anmodet: {:?} {:?} @ {:?}",
                            action, name, timestamp
                        );

                        let action_str = match action {
                            StateAction::StartTest => "start",
                            StateAction::StopTest => "stop",
                            StateAction::ChangeState => "change",
                        };

                        let result = sqlx::query_scalar!(
                            "SELECT update_test_state($1, $2, $3)",
                            action_str,
                            name,
                            timestamp
                        )
                            .fetch_one(&pool_clone)
                        .await;

                        match result {
                            Ok(Some(msg)) if msg == "OK" => {
                                let _ = respond_to.send(Ok(()));
                            }
                            Ok(Some(msg)) => {
                                let _ = respond_to.send(Err(msg));
                            }
                            Ok(None) => {
                                let _ = respond_to.send(Err("Ingen svar fra SP".into()));
                            }
                            Err(e) => {
                                let _ = respond_to.send(Err(e.to_string()));
                            }
                        }
                    }
                }
            }

            // Hent målinger parallelt
            let results = join_all(devices.iter_mut().map(|dev| {
                let id = dev.id();
                async move {
                    let reading = dev.get_measurement(1.0).await;
                    (id, reading)
                }
            }))
            .await;

            let mut protobuf_devices = vec![];

            for (id, reading) in &results {
                let mut measurements = HashMap::new();
                for (k, v) in reading {
                    measurements.insert(k.clone(), *v);
                }

                protobuf_devices.push(DeviceMeasurements {
                    device_id: id.clone(),
                    measurements,
                });
            }

            // TODO: Hvis aktiv test => indsæt i DB med `timestamp`

            // Send til tilsluttede WebSocket-klienter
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

