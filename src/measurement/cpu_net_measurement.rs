// src/measurement/cpu_net_measurement.rs
use crate::measurement::measurement_api::{DeviceWebSupport, MeasurementDevice};
use async_trait::async_trait;
use prost::Message;
use reqwest::Client;
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

include!(concat!(env!("OUT_DIR"), "/cpu_net_status.rs"));

pub struct CpuNetMeasurement {
    id: String,
    client: Client,
    endpoint: String,
    last_rx: HashMap<String, u64>,
    last_tx: HashMap<String, u64>,
}

impl CpuNetMeasurement {
    pub fn new(id: &str, ip: &str) -> Self {
        Self {
            id: id.to_string(),
            client: Client::builder()
                .timeout(Duration::from_secs(1))
                .build()
                .expect("Failed to build reqwest client with timeout"),
            endpoint: format!("http://{}/get_status", ip),
            last_rx: HashMap::new(),
            last_tx: HashMap::new(),
        }
    }

    pub fn construct(name: String, ip: String, _setup: Value) -> Box<dyn MeasurementDevice> {
        Box::new(Self::new(&name, &ip))
    }

    pub fn web_support() -> &'static dyn DeviceWebSupport {
        &CpuNetWebSupport
    }
}

#[async_trait]
impl MeasurementDevice for CpuNetMeasurement {
    fn id(&self) -> String {
        self.id.clone()
    }

    async fn get_measurement(&mut self, delta_time: f64) -> HashMap<String, f64> {
        let mut result = HashMap::new();

        match self.client.get(&self.endpoint).send().await {
            Ok(resp) => match resp.bytes().await {
                Ok(bytes) => match CpuNetStatus::decode(bytes.as_ref()) {
                    Ok(status) => {
                        result.insert("cpu".into(), status.cpu as f64);

                        for (iface, stats) in status.interfaces {
                            let rx_prev = self.last_rx.get(&iface).copied().unwrap_or(stats.rx);
                            let tx_prev = self.last_tx.get(&iface).copied().unwrap_or(stats.tx);

                            let rx_delta = (stats.rx.saturating_sub(rx_prev)) as f64 / delta_time;
                            let tx_delta = (stats.tx.saturating_sub(tx_prev)) as f64 / delta_time;

                            result.insert(format!("{}.rx", iface), rx_delta.round());
                            result.insert(format!("{}.tx", iface), tx_delta.round());

                            self.last_rx.insert(iface.clone(), stats.rx);
                            self.last_tx.insert(iface, stats.tx);
                        }
                    }
                    Err(e) => {
                        eprintln!("[CpuNet] Decode FEJL: {:?}", e);
                    }
                },
                Err(e) => {
                    eprintln!("[CpuNet] Fejl ved læsning af bytes: {}", e);
                }
            },
            Err(e) => {
                if e.is_timeout() {
                    eprintln!("[CpuNet] Request timed out: {}", e);
                } else {
                    eprintln!("[CpuNet] HTTP-request fejlede: {}", e);
                }
            }
        }

        result
    }
}

struct CpuNetWebSupport;

impl DeviceWebSupport for CpuNetWebSupport {
    fn render_edit_page(&self, name: &str, ip: &str, _setup: &Value) -> (&'static str, Value) {
        let mut context = serde_json::Map::new();
        context.insert("name".into(), Value::String(name.to_string()));
        context.insert("ip".into(), Value::String(ip.to_string()));

        ("edit_sut_cpu_net", Value::Object(context))
    }
}
