// src/measurement/shelly_plugsg3_measurement.rs
use crate::measurement::measurement_api::{DeviceWebSupport, MeasurementDevice};
use async_trait::async_trait;
use reqwest::Client;
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

pub struct ShellyPlugSG3Measurement {
    id: String,
    client: Client,
    endpoint: String,
}

impl ShellyPlugSG3Measurement {
    pub fn new(id: &str, ip: &str) -> Self {
        Self {
            id: id.to_string(),
            client: Client::builder()
                .timeout(Duration::from_secs(1))
                .build()
                .expect("Failed to build reqwest client with timeout"),
            endpoint: format!("http://{}/rpc/Switch.GetStatus?id=0", ip),
        }
    }

    pub fn construct(name: String, ip: String, _setup: Value) -> Box<dyn MeasurementDevice> {
        Box::new(Self::new(&name, &ip))
    }

    pub fn web_support() -> &'static dyn DeviceWebSupport {
        &ShellyPlugSG3WebSupport
    }
}

#[async_trait]
impl MeasurementDevice for ShellyPlugSG3Measurement {
    fn id(&self) -> String {
        self.id.clone()
    }

    async fn get_measurement(&mut self, delta_time: f64) -> HashMap<String, f64> {
        let mut result = HashMap::new();

        match self.client.get(&self.endpoint).send().await {
            Ok(resp) => match resp.json::<Value>().await {
                Ok(json) => {
                    if let Some(apower) = json["apower"].as_f64() {
                        result.insert("apower".into(), apower);
                        result.insert("joules".into(), apower * delta_time);
                    }
                    if let Some(current) = json["current"].as_f64() {
                        result.insert("current".into(), current);
                    }
                    if let Some(voltage) = json["voltage"].as_f64() {
                        result.insert("voltage".into(), voltage);
                    }
                    if let Some(freq) = json["freq"].as_f64() {
                        result.insert("freq".into(), freq);
                    }
                    if let Some(temp) = json.get("temperature").and_then(|t| t["tC"].as_f64()) {
                        result.insert("temperatureC".into(), temp);
                    }
                }
                Err(e) => {
                    eprintln!("[ShellyPlugSG3] Fejl ved parsing af JSON: {}", e);
                }
            },
            Err(e) => {
                if e.is_timeout() {
                    eprintln!("[ShellyPlugSG3] Request timed out: {}", e);
                } else {
                    eprintln!("[ShellyPlugSG3] HTTP-request fejlede: {}", e);
                }
            }
        }

        result
    }
}

struct ShellyPlugSG3WebSupport;

impl DeviceWebSupport for ShellyPlugSG3WebSupport {
    fn render_edit_page(&self, name: &str, ip: &str, _setup: &Value) -> (&'static str, Value) {
        let mut context = serde_json::Map::new();
        context.insert("name".into(), Value::String(name.to_string()));
        context.insert("ip".into(), Value::String(ip.to_string()));

        ("edit_shelly_plugsg3", Value::Object(context))
    }
}
