use sqlx::FromRow;

#[derive(FromRow, Debug, Clone)]
pub struct DeviceConfig {
    pub name: String,
    pub slug: String,
    pub device_type: String,
    pub ip: Option<String>,
}

