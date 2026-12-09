use dump_crypto::DeviceKeyBundle;
use dump_protocol::{
    ChatPayload, DeviceInfo, GroupChatPayload, LocationPrecision, PeerSummary,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyLocation {
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f32,
    pub heading_deg: Option<f32>,
    pub speed_mps: Option<f32>,
    pub ts_ms: i64,
    #[serde(default)]
    pub simulated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveDeviceTelemetry {
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub callsign: String,
    pub device_label: String,
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f32,
    pub heading_deg: Option<f32>,
    pub speed_mps: Option<f32>,
    pub precision: LocationPrecision,
    pub ts_ms: i64,
    pub distance_m: Option<f64>,
    pub distance_label: Option<String>,
    pub bearing_deg: Option<f64>,
    pub cardinal: Option<String>,
    pub arrow: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub simulated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredProfile {
    pub server_url: String,
    pub user_id: Uuid,
    pub device_id: Uuid,
    pub callsign: String,
    pub device_label: String,
    pub auth_token: String,
    pub keys: DeviceKeyBundle,
    #[serde(default)]
    pub precision: LocationPrecision,
    #[serde(default)]
    pub messages: HashMap<Uuid, Vec<ChatPayload>>,
    #[serde(default)]
    pub group_messages: HashMap<Uuid, Vec<GroupChatPayload>>,
    #[serde(default)]
    pub chat_timers: HashMap<Uuid, u64>,
    #[serde(default)]
    pub my_color: Option<String>,
    #[serde(default)]
    pub theme: Option<String>,
    #[serde(default)]
    pub last_location: Option<MyLocation>,
    #[serde(default)]
    pub peer_locations: HashMap<Uuid, LiveDeviceTelemetry>,
    #[serde(default)]
    pub cached_peers: Vec<PeerSummary>,
    #[serde(default)]
    pub cached_own_devices: Vec<DeviceInfo>,
}

pub struct ProfileStore {
    path: PathBuf,
}

impl ProfileStore {
    pub fn new(base_dir: &Path) -> Self {
        let _ = fs::create_dir_all(base_dir);
        let profile_name = std::env::var("DUMP_PROFILE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());
        let safe_name: String = profile_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let path = base_dir.join(format!("profile_{}.json", safe_name));
        Self { path }
    }

    pub fn load(&self) -> Option<StoredProfile> {
        let data = fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&data).ok()
    }

    pub fn save(&self, profile: &StoredProfile) -> Result<(), String> {
        let json = serde_json::to_string_pretty(profile).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn clear(&self) -> Result<(), String> {
        if self.path.exists() {
            fs::remove_file(&self.path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
