use chrono::Local;
use dump_crypto::DeviceKeyBundle;
use dump_geo::haversine_distance_m;
use dump_protocol::{
    ChatPayload, DeviceInfo, GroupChatPayload, HomeLocation, LocationPrecision, PeerSummary,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;

static STORE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn store_lock() -> &'static Mutex<()> {
    STORE_LOCK.get_or_init(|| Mutex::new(()))
}

pub const HOME_CLUSTER_RADIUS_M: f64 = 120.0;
pub const HOME_DWELL_THRESHOLD_MS: i64 = 8 * 3600 * 1000;
const MAX_DWELL_GAP_MS: i64 = 4 * 3600 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DwellBucket {
    pub day: String,
    pub lat: f64,
    pub lon: f64,
    pub dwell_ms: i64,
    pub last_ts_ms: i64,
}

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
    #[serde(default)]
    pub home: Option<HomeLocation>,
    #[serde(default)]
    pub avatar_data_url: Option<String>,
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
    #[serde(default)]
    pub my_home: Option<HomeLocation>,
    #[serde(default)]
    pub dwell_buckets: Vec<DwellBucket>,
    #[serde(default)]
    pub my_avatar: Option<String>,
    #[serde(default)]
    pub my_avatar_updated_at_ms: i64,
}

/// Records real GPS dwell time at `(lat, lon)` for the current local calendar day.
/// If accumulated dwell at a single location (within 120m) reaches 8 hours in a day,
/// sets/updates `profile.my_home` and returns `true` when home was newly detected or moved.
pub fn record_location_dwell(
    profile: &mut StoredProfile,
    lat: f64,
    lon: f64,
    ts_ms: i64,
    simulated: bool,
) -> bool {
    if simulated || !lat.is_finite() || !lon.is_finite() {
        return false;
    }
    let today = Local::now().format("%Y-%m-%d").to_string();
    profile.dwell_buckets.retain(|b| b.day == today);

    let matched_idx = profile
        .dwell_buckets
        .iter()
        .position(|b| haversine_distance_m(b.lat, b.lon, lat, lon) <= HOME_CLUSTER_RADIUS_M);

    let idx = if let Some(i) = matched_idx {
        let b = &mut profile.dwell_buckets[i];
        let delta = ts_ms.saturating_sub(b.last_ts_ms);
        if delta > 0 && delta <= MAX_DWELL_GAP_MS {
            b.dwell_ms = b.dwell_ms.saturating_add(delta);
        }
        // Gently refine cluster centroid while staying anchored to the house
        b.lat = b.lat * 0.9 + lat * 0.1;
        b.lon = b.lon * 0.9 + lon * 0.1;
        if ts_ms > b.last_ts_ms {
            b.last_ts_ms = ts_ms;
        }
        i
    } else {
        profile.dwell_buckets.push(DwellBucket {
            day: today,
            lat,
            lon,
            dwell_ms: 0,
            last_ts_ms: ts_ms,
        });
        if profile.dwell_buckets.len() > 32 {
            if let Some((min_i, _)) = profile
                .dwell_buckets
                .iter()
                .enumerate()
                .min_by_key(|(_, b)| b.dwell_ms)
            {
                profile.dwell_buckets.remove(min_i);
            }
        }
        profile.dwell_buckets.len() - 1
    };

    let b = &profile.dwell_buckets[idx];
    if b.dwell_ms >= HOME_DWELL_THRESHOLD_MS {
        let should_set = match &profile.my_home {
            None => true,
            Some(prev) => haversine_distance_m(prev.lat, prev.lon, b.lat, b.lon) > HOME_CLUSTER_RADIUS_M,
        };
        if should_set {
            profile.my_home = Some(HomeLocation {
                lat: b.lat,
                lon: b.lon,
                detected_at_ms: ts_ms,
            });
            return true;
        }
    }
    false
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

    fn backup_path(&self) -> PathBuf {
        self.path.with_extension("json.bak")
    }

    fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
        if let Some(parent) = dest.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dest.with_extension(format!("tmp.{}.{}", std::process::id(), seq));
        let write_res = (|| -> Result<(), String> {
            let mut file = File::create(&tmp).map_err(|e| e.to_string())?;
            file.write_all(bytes).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(e) = fs::rename(&tmp, dest) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(())
    }

    pub fn load(&self) -> Option<StoredProfile> {
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(data) = fs::read_to_string(&self.path) {
            if let Ok(profile) = serde_json::from_str::<StoredProfile>(&data) {
                return Some(profile);
            }
        }
        // Fallback to backup copy if primary file was truncated or corrupted by an OS kill/crash.
        let bak = self.backup_path();
        if let Ok(data) = fs::read_to_string(&bak) {
            if let Ok(profile) = serde_json::from_str::<StoredProfile>(&data) {
                let _ = Self::write_atomic(&self.path, data.as_bytes());
                return Some(profile);
            }
        }
        None
    }

    pub fn save(&self, profile: &StoredProfile) -> Result<(), String> {
        let json = serde_json::to_string_pretty(profile).map_err(|e| e.to_string())?;
        let bytes = json.as_bytes();
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        Self::write_atomic(&self.path, bytes)?;
        let _ = Self::write_atomic(&self.backup_path(), bytes);
        Ok(())
    }

    pub fn clear(&self) -> Result<(), String> {
        let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        if self.path.exists() {
            fs::remove_file(&self.path).map_err(|e| e.to_string())?;
        }
        let bak = self.backup_path();
        if bak.exists() {
            let _ = fs::remove_file(&bak);
        }
        Ok(())
    }
}
