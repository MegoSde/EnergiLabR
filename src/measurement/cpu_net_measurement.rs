// src/measurement/cpu_net_measurement.rs
use crate::measurement::measurement_api::{DeviceWebSupport, MeasurementDevice};
use async_trait::async_trait;
use prost::Message;
use reqwest::{Client, Url};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};

include!(concat!(env!("OUT_DIR"), "/cpu_net_status.rs"));

pub struct CpuNetMeasurement {
    id: String,
    client: Client,
    endpoint: Result<Url, &'static str>,
    interface: Option<String>,
    last_rx: HashMap<String, u64>,
    last_tx: HashMap<String, u64>,
}

impl CpuNetMeasurement {
    pub fn construct(name: String, ip: String, setup: Value) -> Box<dyn MeasurementDevice> {
        let interface = setup["interface"].as_str().filter(|name| !name.is_empty());
        Box::new(Self {
            id: name,
            client: monitor_client(),
            endpoint: monitor_url(&ip, interface),
            interface: interface.map(str::to_owned),
            last_rx: HashMap::new(),
            last_tx: HashMap::new(),
        })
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

        let status = match &self.endpoint {
            Ok(endpoint) => fetch_status(&self.client, endpoint, self.interface.as_deref()).await,
            Err(error) => Err(*error),
        };
        let status = match status {
            Ok(status) => status,
            Err(error) => {
                eprintln!("[CpuNet] {}: {}", self.id, error);
                return result;
            }
        };

        result.insert("cpu".into(), status.cpu as f64);
        for (iface, stats) in status.interfaces {
            let rx_prev = self.last_rx.insert(iface.clone(), stats.rx).unwrap_or(stats.rx);
            let tx_prev = self.last_tx.insert(iface.clone(), stats.tx).unwrap_or(stats.tx);
            let rx_delta = stats.rx.saturating_sub(rx_prev) as f64 / delta_time;
            let tx_delta = stats.tx.saturating_sub(tx_prev) as f64 / delta_time;
            result.insert(format!("{iface}.rx"), rx_delta.round());
            result.insert(format!("{iface}.tx"), tx_delta.round());
        }

        result
    }
}

fn monitor_client() -> Client {
    Client::builder()
        .timeout(Duration::from_secs(1))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("Failed to build CPU/network monitor client")
}

fn monitor_url(address: &str, interface: Option<&str>) -> Result<Url, &'static str> {
    let mut url = Url::parse(&format!("http://{}", address.trim()))
        .map_err(|_| "Angiv målerens adresse og port.")?;
    if url.host().is_none() || !url.username().is_empty() || url.password().is_some()
        || url.path() != "/" || url.query().is_some() || url.fragment().is_some()
    {
        return Err("Angiv målerens adresse og port.");
    }
    url.set_path("/get_status");
    if let Some(interface) = interface {
        url.path_segments_mut().map_err(|_| "Ugyldig måleradresse.")?.push(interface);
    }
    Ok(url)
}

async fn fetch_status(
    client: &Client,
    url: &Url,
    interface: Option<&str>,
) -> Result<CpuNetStatus, &'static str> {
    let response = client.get(url.clone()).send().await
        .map_err(|_| "Kunne ikke kontakte CPU/net-måleren.")?;
    if !response.status().is_success() {
        return Err(if interface.is_some() {
            "Måleren svarer ikke på /get_status/{interface}. Kontrollér interface og monitorversion."
        } else {
            "Måleren svarer ikke på /get_status."
        });
    }
    let bytes = response.bytes().await.map_err(|_| "Kunne ikke læse målerens svar.")?;
    let status = CpuNetStatus::decode(bytes.as_ref()).map_err(|_| "Målerens svar er ikke gyldigt.")?;
    if let Some(interface) = interface {
        if status.interfaces.len() != 1 || !status.interfaces.contains_key(interface) {
            return Err("Måleren returnerede ikke præcis det valgte interface.");
        }
    }
    Ok(status)
}

pub async fn available_interfaces(address: &str) -> Result<Vec<String>, &'static str> {
    let url = monitor_url(address, None)?;
    let status = fetch_status(&monitor_client(), &url, None).await?;
    let mut names: Vec<_> = status.interfaces.into_keys().collect();
    names.sort_unstable();
    if names.is_empty() {
        return Err("Måleren returnerede ingen netværksinterfaces.");
    }
    Ok(names)
}

pub async fn verify_interface(address: &str, interface: &str) -> Result<(), &'static str> {
    let client = monitor_client();
    let all = fetch_status(&client, &monitor_url(address, None)?, None).await?;
    if !all.interfaces.contains_key(interface) {
        return Err("Det valgte interface findes ikke på måleren.");
    }
    fetch_status(&client, &monitor_url(address, Some(interface))?, Some(interface)).await?;
    Ok(())
}

struct CpuNetWebSupport;

impl DeviceWebSupport for CpuNetWebSupport {
    fn render_edit_page(&self, name: &str, ip: &str, setup: &Value) -> (&'static str, Value) {
        ("edit_sut_cpu_net", json!({
            "name": name,
            "ip": ip,
            "interface": setup["interface"].as_str(),
        }))
    }
}
