// src/measurement/mod.rs
pub mod cpu_net_measurement;
pub mod shelly_plugsg3_measurement;
pub mod measurement_api;

use std::collections::HashMap;
use std::sync::Mutex;

use once_cell::sync::Lazy;
use serde_json::Value;
use crate::measurement::measurement_api::{MeasurementDevice, DeviceWebSupport};

pub type DeviceConstructor = fn(String, String, Value) -> Box<dyn MeasurementDevice>;
pub type WebSupportProvider = fn() -> &'static dyn DeviceWebSupport;

pub struct DeviceDefinition {
    pub constructor: DeviceConstructor,
    pub web_support: WebSupportProvider,
}
impl Clone for DeviceDefinition {
    fn clone(&self) -> Self {
        DeviceDefinition {
            constructor: self.constructor,
            web_support: self.web_support,
        }
    }
}


static DEVICE_REGISTRY: Lazy<Mutex<HashMap<String, DeviceDefinition>>> = Lazy::new(|| {
    let mut map = HashMap::new();
    map.insert(
        "sut-cpu-net".into(),
        DeviceDefinition {
            constructor: crate::measurement::cpu_net_measurement::CpuNetMeasurement::construct,
            web_support: crate::measurement::cpu_net_measurement::CpuNetMeasurement::web_support,
        },
    );
    map.insert(
        "Shelly-PlugSG3".into(),
        DeviceDefinition {
            constructor: crate::measurement::shelly_plugsg3_measurement::ShellyPlugSG3Measurement::construct,
            web_support: crate::measurement::shelly_plugsg3_measurement::ShellyPlugSG3Measurement::web_support,
        },
    );
    Mutex::new(map)
});

/// Kaldes én gang ved init (f.eks. i main.rs)
pub fn register_devices() {
    Lazy::force(&DEVICE_REGISTRY);
}

/// Returnerer constructor til et givent device_type
pub fn get_handler_for(device_type: &str) -> Option<DeviceDefinition> {
    DEVICE_REGISTRY
        .lock()
        .unwrap()
        .get(device_type)
        .cloned()
}

pub fn get_registered_device_types() -> Vec<String> {
    let reg = DEVICE_REGISTRY.lock().unwrap();
    reg.keys().cloned().collect()
}
