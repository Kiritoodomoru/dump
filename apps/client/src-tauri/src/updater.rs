use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateAvailableInfo {
    pub current_version: String,
    pub version: String,
    pub notes: String,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgressEvent {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub percent: Option<u8>,
    pub stage: String,
}

#[allow(dead_code)]
pub fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split('-').next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    Some((major, minor, patch))
}

#[allow(dead_code)]
pub fn is_newer_semver(current: &str, candidate: &str) -> bool {
    match (parse_semver_tuple(current), parse_semver_tuple(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub async fn check_for_update(app: &AppHandle) -> Result<Option<UpdateAvailableInfo>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let updater = app.updater().map_err(|e| e.to_string())?;
    let update = updater.check().await.map_err(|e| e.to_string())?;
    Ok(update.map(|u| UpdateAvailableInfo {
        current_version: u.current_version.to_string(),
        version: u.version.clone(),
        notes: u.body.unwrap_or_default(),
        platform: std::env::consts::OS.to_string(),
    }))
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub async fn install_update(app: &AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let updater = app.updater().map_err(|e| e.to_string())?;
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };

    let app_for_progress = app.clone();
    let app_for_finish = app.clone();
    let mut downloaded_total: u64 = 0;

    update
        .download_and_install(
            move |chunk_len, content_len| {
                downloaded_total += chunk_len as u64;
                let percent = content_len.and_then(|tot| {
                    if tot > 0 {
                        Some(((downloaded_total.saturating_mul(100)) / tot).min(100) as u8)
                    } else {
                        None
                    }
                });
                let _ = app_for_progress.emit(
                    "dump://update-progress",
                    UpdateProgressEvent {
                        downloaded: downloaded_total,
                        total: content_len,
                        percent,
                        stage: "downloading".to_string(),
                    },
                );
            },
            move || {
                let _ = app_for_finish.emit(
                    "dump://update-progress",
                    UpdateProgressEvent {
                        downloaded: 0,
                        total: None,
                        percent: Some(100),
                        stage: "installing".to_string(),
                    },
                );
            },
        )
        .await
        .map_err(|e| e.to_string())?;

    app.restart();
}

#[cfg(target_os = "android")]
const ANDROID_MANIFEST_URL: &str = "https://lil-mac.tail9795d9.ts.net/v1/updates/android.json";

#[cfg(target_os = "android")]
#[derive(Debug, Deserialize)]
struct AndroidManifest {
    version: String,
    notes: Option<String>,
    url: String,
    sha256: Option<String>,
}

#[cfg(target_os = "android")]
pub async fn check_for_update(_app: &AppHandle) -> Result<Option<UpdateAvailableInfo>, String> {
    let resp = reqwest::Client::new()
        .get(ANDROID_MANIFEST_URL)
        .send()
        .await
        .map_err(|e| format!("Update check failed: {}", e))?;

    if resp.status() == reqwest::StatusCode::NO_CONTENT
        || resp.status() == reqwest::StatusCode::NOT_FOUND
    {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("Update server returned HTTP {}", resp.status()));
    }

    let manifest: AndroidManifest = resp.json().await.map_err(|e| e.to_string())?;
    let current = env!("CARGO_PKG_VERSION").to_string();
    if is_newer_semver(&current, &manifest.version) {
        Ok(Some(UpdateAvailableInfo {
            current_version: current,
            version: manifest.version,
            notes: manifest.notes.unwrap_or_default(),
            platform: "android".to_string(),
        }))
    } else {
        Ok(None)
    }
}

#[cfg(target_os = "android")]
pub async fn install_update(app: &AppHandle) -> Result<Option<String>, String> {
    use futures_util::StreamExt;
    use sha2::{Digest, Sha256};
    use tauri::Manager;
    use tokio::io::AsyncWriteExt;

    let client = reqwest::Client::new();
    let resp = client
        .get(ANDROID_MANIFEST_URL)
        .send()
        .await
        .map_err(|e| format!("Update check failed: {}", e))?;

    if resp.status() == reqwest::StatusCode::NO_CONTENT
        || resp.status() == reqwest::StatusCode::NOT_FOUND
    {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("Update server returned HTTP {}", resp.status()));
    }

    let manifest: AndroidManifest = resp.json().await.map_err(|e| e.to_string())?;
    let current = env!("CARGO_PKG_VERSION");
    if !is_newer_semver(current, &manifest.version) {
        return Ok(None);
    }

    let cache_dir = app.path().cache_dir().map_err(|e| e.to_string())?;

    // If the periodic background worker already downloaded & verified this exact APK,
    // install it immediately with zero extra network traffic.
    if let (Some((maj, min, pat)), Some(expected)) = (
        parse_semver_tuple(&manifest.version),
        manifest
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        let code = maj * 1_000_000 + min * 1_000 + pat;
        let bg_apk = cache_dir
            .join("updates")
            .join(format!("dump-v{}.apk", code));
        if let Ok(bytes) = tokio::fs::read(&bg_apk).await {
            let mut h = Sha256::new();
            h.update(&bytes);
            let actual: String = h.finalize().iter().map(|b| format!("{:02x}", b)).collect();
            if actual == expected.to_ascii_lowercase() {
                let _ = app.emit(
                    "dump://update-progress",
                    UpdateProgressEvent {
                        downloaded: bytes.len() as u64,
                        total: Some(bytes.len() as u64),
                        percent: Some(100),
                        stage: "installing".to_string(),
                    },
                );
                return Ok(Some(bg_apk.to_string_lossy().to_string()));
            }
        }
    }

    let dl = client
        .get(&manifest.url)
        .send()
        .await
        .map_err(|e| format!("Failed to download APK: {}", e))?;
    if !dl.status().is_success() {
        return Err(format!("APK download returned HTTP {}", dl.status()));
    }

    let total = dl.content_length();
    let _ = tokio::fs::create_dir_all(&cache_dir).await;
    let apk_path = cache_dir.join("dump-update.apk");
    let mut file = tokio::fs::File::create(&apk_path)
        .await
        .map_err(|e| format!("Failed to create APK file: {}", e))?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut stream = dl.bytes_stream();

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| format!("Download interrupted: {}", e))?;
        file.write_all(&chunk)
            .await
            .map_err(|e| format!("Write failed: {}", e))?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;

        let percent = total.and_then(|tot| {
            if tot > 0 {
                Some(((downloaded.saturating_mul(100)) / tot).min(100) as u8)
            } else {
                None
            }
        });
        let _ = app.emit(
            "dump://update-progress",
            UpdateProgressEvent {
                downloaded,
                total,
                percent,
                stage: "downloading".to_string(),
            },
        );
    }

    file.flush().await.map_err(|e| e.to_string())?;
    drop(file);

    if let Some(expected) = manifest.sha256.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let actual: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect();
        if actual != expected.to_ascii_lowercase() {
            let _ = tokio::fs::remove_file(&apk_path).await;
            return Err("Downloaded APK SHA-256 verification failed".to_string());
        }
    }

    let _ = app.emit(
        "dump://update-progress",
        UpdateProgressEvent {
            downloaded,
            total,
            percent: Some(100),
            stage: "installing".to_string(),
        },
    );

    Ok(Some(apk_path.to_string_lossy().to_string()))
}

#[cfg(target_os = "ios")]
pub async fn check_for_update(_app: &AppHandle) -> Result<Option<UpdateAvailableInfo>, String> {
    Ok(None)
}

#[cfg(target_os = "ios")]
pub async fn install_update(_app: &AppHandle) -> Result<Option<String>, String> {
    Err("iOS updates use TestFlight/App Store".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_semver("0.1.0", "0.1.1"));
        assert!(is_newer_semver("0.1.0", "v0.2.0"));
        assert!(is_newer_semver("0.1.9", "0.2.0"));
        assert!(!is_newer_semver("0.1.0", "0.1.0"));
        assert!(!is_newer_semver("0.2.0", "0.1.9"));
    }
}
