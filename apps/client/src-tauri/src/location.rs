use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceLocationFix {
    pub lat: f64,
    pub lon: f64,
    pub accuracy_m: f32,
    pub heading_deg: Option<f32>,
    pub speed_mps: Option<f32>,
    /// "os" when obtained from native macOS CoreLocation / Windows Location Service,
    /// "network" when obtained from HTTPS IP geolocation fallback.
    pub provider: String,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn dump_macos_start_location();
    fn dump_macos_poll_location(
        lat: *mut f64,
        lon: *mut f64,
        acc: *mut f64,
        heading: *mut f64,
        speed: *mut f64,
    ) -> i32;
}

#[cfg(target_os = "macos")]
async fn try_os_location() -> Option<DeviceLocationFix> {
    unsafe {
        dump_macos_start_location();
    }
    // Wait up to 4.5s for CoreLocation to deliver a fix (returns immediately once cached)
    for _ in 0..30 {
        let mut lat = 0.0f64;
        let mut lon = 0.0f64;
        let mut acc = 0.0f64;
        let mut heading = -1.0f64;
        let mut speed = -1.0f64;
        let status = unsafe {
            dump_macos_poll_location(&mut lat, &mut lon, &mut acc, &mut heading, &mut speed)
        };
        if status == 1 && lat.is_finite() && lon.is_finite() {
            return Some(DeviceLocationFix {
                lat,
                lon,
                accuracy_m: if acc.is_finite() && acc > 0.0 {
                    acc as f32
                } else {
                    25.0
                },
                heading_deg: if heading >= 0.0 && heading.is_finite() {
                    Some(heading as f32)
                } else {
                    None
                },
                speed_mps: if speed >= 0.0 && speed.is_finite() {
                    Some(speed as f32)
                } else {
                    None
                },
                provider: "os".into(),
            });
        }
        if status < 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
    None
}

#[cfg(target_os = "windows")]
async fn try_os_location() -> Option<DeviceLocationFix> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script = r#"
Add-Type -AssemblyName System.Device
$w = New-Object System.Device.Location.GeoCoordinateWatcher([System.Device.Location.GeoPositionAccuracy]::High)
$w.Start()
for ($i = 0; $i -lt 50; $i++) {
    if ($w.Permission -eq 'Denied') { break }
    $c = $w.Position.Location
    if (-not $c.IsUnknown) {
        $acc = if ([double]::IsNaN($c.HorizontalAccuracy)) { 50 } else { $c.HorizontalAccuracy }
        $spd = if ([double]::IsNaN($c.Speed)) { -1 } else { $c.Speed }
        $crs = if ([double]::IsNaN($c.Course)) { -1 } else { $c.Course }
        Write-Output "$($c.Latitude),$($c.Longitude),$acc,$crs,$spd"
        break
    }
    Start-Sleep -Milliseconds 120
}
$w.Stop()
$w.Dispose()
"#;

    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()
    })
    .await
    .ok()
    .flatten()?;

    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    let parts: Vec<&str> = line.split(',').collect();
    if parts.len() < 3 {
        return None;
    }
    let lat: f64 = parts[0].trim().parse().ok()?;
    let lon: f64 = parts[1].trim().parse().ok()?;
    let acc: f32 = parts[2].trim().parse().unwrap_or(50.0);
    let heading: Option<f32> = parts
        .get(3)
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0);
    let speed: Option<f32> = parts
        .get(4)
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0);

    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    Some(DeviceLocationFix {
        lat,
        lon,
        accuracy_m: if acc.is_finite() && acc > 0.0 { acc } else { 50.0 },
        heading_deg: heading,
        speed_mps: speed,
        provider: "os".into(),
    })
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
async fn try_os_location() -> Option<DeviceLocationFix> {
    None
}

async fn try_network_location(http: &reqwest::Client) -> Option<DeviceLocationFix> {
    // Primary: ipwho.is (HTTPS, no API key required)
    if let Ok(resp) = http
        .get("https://ipwho.is/")
        .timeout(std::time::Duration::from_secs(6))
        .header("User-Agent", concat!("DumpTerminal/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if val.get("success").and_then(|v| v.as_bool()).unwrap_or(true) {
                    if let (Some(lat), Some(lon)) = (
                        val.get("latitude").and_then(|v| v.as_f64()),
                        val.get("longitude").and_then(|v| v.as_f64()),
                    ) {
                        if lat.is_finite() && lon.is_finite() {
                            return Some(DeviceLocationFix {
                                lat,
                                lon,
                                accuracy_m: 1500.0,
                                heading_deg: None,
                                speed_mps: None,
                                provider: "network".into(),
                            });
                        }
                    }
                }
            }
        }
    }

    // Secondary fallback: ipapi.co
    if let Ok(resp) = http
        .get("https://ipapi.co/json/")
        .timeout(std::time::Duration::from_secs(6))
        .header("User-Agent", concat!("DumpTerminal/", env!("CARGO_PKG_VERSION")))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if let (Some(lat), Some(lon)) = (
                    val.get("latitude").and_then(|v| v.as_f64()),
                    val.get("longitude").and_then(|v| v.as_f64()),
                ) {
                    if lat.is_finite() && lon.is_finite() {
                        return Some(DeviceLocationFix {
                            lat,
                            lon,
                            accuracy_m: 1500.0,
                            heading_deg: None,
                            speed_mps: None,
                            provider: "network".into(),
                        });
                    }
                }
            }
        }
    }

    None
}

pub async fn resolve_device_location(http: &reqwest::Client) -> Result<DeviceLocationFix, String> {
    if let Some(fix) = try_os_location().await {
        return Ok(fix);
    }
    if let Some(fix) = try_network_location(http).await {
        return Ok(fix);
    }
    Err("Unable to get device location. Enable Location Services in OS Settings or check your internet connection.".into())
}
