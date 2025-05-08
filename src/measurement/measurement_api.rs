// src/measurement/measurement_api.rs
use std::collections::HashMap;
use async_trait::async_trait;

#[async_trait]
pub trait MeasurementDevice: Send + Sync {
    fn id(&self) -> String;
    async fn get_measurement(&mut self, delta_time: f64) -> HashMap<String, f64>;
}

pub trait DeviceWebSupport: Send + Sync {
    fn render_edit_page(&self, name: &str, ip: &str, setup: &serde_json::Value) -> (&'static str, serde_json::Value);
}

