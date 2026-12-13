use crate::storage::{ProfileStore, StoredProfile};
use chrono::Utc;
use dump_protocol::ClientErrorReport;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tracing::warn;

pub const DEFAULT_SERVER_URL: &str = "https://lil-mac.tail9795d9.ts.net";
const PENDING_FILE_NAME: &str = "pending_error_logs.jsonl";
const MAX_PENDING_REPORTS: usize = 50;
const MAX_PENDING_AGE_MS: i64 = 7 * 24 * 3600 * 1000;
const DEDUP_WINDOW_MS: i64 = 60_000;
const BURST_WINDOW_MS: i64 = 60_000;
const MAX_BURST_PER_MIN: usize = 25;

static DATA_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static SERVER_TARGET: OnceLock<Mutex<Option<(String, Option<String>)>>> = OnceLock::new();
static FILE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static RATE_STATE: OnceLock<Mutex<RateLimiterState>> = OnceLock::new();
static PANIC_HOOK_INSTALLED: OnceLock<()> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

#[derive(Default)]
struct RateLimiterState {
    recent_keys: HashMap<String, i64>,
    burst_timestamps: Vec<i64>,
}

fn data_dir_lock() -> &'static Mutex<Option<PathBuf>> {
    DATA_DIR.get_or_init(|| Mutex::new(None))
}

fn target_lock() -> &'static Mutex<Option<(String, Option<String>)>> {
    SERVER_TARGET.get_or_init(|| Mutex::new(None))
}

fn file_lock() -> &'static Mutex<()> {
    FILE_LOCK.get_or_init(|| Mutex::new(()))
}

fn rate_lock() -> &'static Mutex<RateLimiterState> {
    RATE_STATE.get_or_init(|| Mutex::new(RateLimiterState::default()))
}

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

pub fn set_data_dir(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    let mut guard = data_dir_lock().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(dir.to_path_buf());
}

fn get_data_dir() -> Option<PathBuf> {
    data_dir_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

pub fn sync_target_from_profile(profile: Option<&StoredProfile>) {
    let mut guard = target_lock().lock().unwrap_or_else(|e| e.into_inner());
    *guard = profile.map(|p| {
        (
            p.server_url.trim().trim_end_matches('/').to_string(),
            if p.auth_token.trim().is_empty() {
                None
            } else {
                Some(p.auth_token.clone())
            },
        )
    });
}

fn resolve_server_target() -> (String, Option<String>) {
    if let Some((url, tok)) = target_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        if !url.is_empty() {
            return (url, tok);
        }
    }
    if let Some(dir) = get_data_dir() {
        let candidates = [dir.clone(), dir.join("files")];
        for cand in candidates {
            if let Some(p) = ProfileStore::new(&cand).load() {
                let url = p.server_url.trim().trim_end_matches('/').to_string();
                if !url.is_empty() {
                    let tok = if p.auth_token.trim().is_empty() {
                        None
                    } else {
                        Some(p.auth_token)
                    };
                    return (url, tok);
                }
            }
        }
    }
    (DEFAULT_SERVER_URL.to_string(), None)
}

pub fn current_platform_str() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "android")]
    {
        "android"
    }
    #[cfg(target_os = "ios")]
    {
        "ios"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "android",
        target_os = "ios",
        target_os = "linux"
    )))]
    {
        "unknown"
    }
}

pub fn current_os_info() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

fn truncate_utf8(raw: &str, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &trimmed[..end])
}

pub fn build_report(
    level: &str,
    source: &str,
    message: &str,
    stack: Option<String>,
    context: Option<String>,
) -> ClientErrorReport {
    ClientErrorReport {
        level: level.to_string(),
        source: truncate_utf8(source, 64),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        platform: current_platform_str().to_string(),
        os_info: Some(current_os_info()),
        message: truncate_utf8(message, 4096),
        stack: stack
            .map(|s| truncate_utf8(&s, 16_384))
            .filter(|s| !s.is_empty()),
        context: context
            .map(|s| truncate_utf8(&s, 4096))
            .filter(|s| !s.is_empty()),
        client_ts_ms: Utc::now().timestamp_millis(),
    }
}

fn should_allow_report(report: &ClientErrorReport, now_ms: i64) -> bool {
    if report.message.trim().is_empty() {
        return false;
    }
    // Fatal crashes always bypass deduplication/rate-limiting so they are never dropped.
    if report.level.eq_ignore_ascii_case("fatal") {
        return true;
    }
    let mut state = rate_lock().lock().unwrap_or_else(|e| e.into_inner());
    state
        .burst_timestamps
        .retain(|&ts| now_ms.saturating_sub(ts) < BURST_WINDOW_MS);
    if state.burst_timestamps.len() >= MAX_BURST_PER_MIN {
        return false;
    }
    state
        .recent_keys
        .retain(|_, &mut ts| now_ms.saturating_sub(ts) < DEDUP_WINDOW_MS);
    let key = format!(
        "{}|{}",
        report.source,
        truncate_utf8(&report.message, 200)
    );
    if state.recent_keys.contains_key(&key) {
        return false;
    }
    state.recent_keys.insert(key, now_ms);
    state.burst_timestamps.push(now_ms);
    true
}

fn pending_file_path_in(dir: &Path) -> PathBuf {
    dir.join(PENDING_FILE_NAME)
}

fn enqueue_pending_in(dir: &Path, report: &ClientErrorReport) {
    let _guard = file_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = pending_file_path_in(dir);
    let _ = fs::create_dir_all(dir);

    let mut lines: Vec<String> = fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect();

    if let Ok(line) = serde_json::to_string(report) {
        lines.push(line);
        if lines.len() > MAX_PENDING_REPORTS {
            let drain = lines.len() - MAX_PENDING_REPORTS;
            lines.drain(0..drain);
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
        {
            for l in &lines {
                let _ = writeln!(file, "{}", l);
            }
            let _ = file.sync_all();
        }
    }
}

pub fn enqueue_pending(report: &ClientErrorReport) {
    if let Some(dir) = get_data_dir() {
        enqueue_pending_in(&dir, report);
    }
}

/// Installs a global Rust panic hook that synchronously persists panic info + backtrace
/// to `pending_error_logs.jsonl` so it is guaranteed to upload on next launch.
pub fn install_panic_hook() {
    PANIC_HOOK_INSTALLED.get_or_init(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = info.payload().downcast_ref::<String>() {
                s.clone()
            } else {
                "Rust panic (non-string payload)".to_string()
            };

            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());

            let thread_name = std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string();

            let bt = std::backtrace::Backtrace::force_capture();
            let stack = format!("at {}\n{}", location, bt);
            let context = format!("thread={} location={}", thread_name, location);
            let report = build_report(
                "fatal",
                "rust_panic",
                &format!("PANIC at {}: {}", location, payload),
                Some(stack),
                Some(context),
            );
            // Synchronously persist before process termination so next launch always delivers it.
            enqueue_pending(&report);

            prev(info);
        }));
    });
}

enum PostOutcome {
    Delivered,
    PermanentReject,
    RetryLater,
}

async fn post_report(report: &ClientErrorReport) -> PostOutcome {
    let (base_url, auth_token) = resolve_server_target();
    let endpoint = format!("{}/v1/logs/error", base_url.trim_end_matches('/'));
    let mut req = http_client().post(&endpoint).json(report);
    if let Some(tok) = auth_token {
        req = req.bearer_auth(tok);
    }
    match req.send().await {
        Ok(resp) => {
            let code = resp.status().as_u16();
            if (200..300).contains(&code) {
                PostOutcome::Delivered
            } else if code == 400 || code == 404 || code == 422 {
                // Don't retry forever if server is older (404) or payload rejected (400).
                // Wait: for 404 (server not yet upgraded), keep fatal crashes queued?
                // Keep 404 as RetryLater so once the user upgrades the server, queued crashes arrive!
                if code == 404 {
                    PostOutcome::RetryLater
                } else {
                    PostOutcome::PermanentReject
                }
            } else {
                PostOutcome::RetryLater
            }
        }
        Err(_) => PostOutcome::RetryLater,
    }
}

fn spawn_task<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        tauri::async_runtime::spawn(fut);
    }
}

/// Asynchronously reports an error to the relay server, falling back to the local disk queue
/// if the device is offline or the server is temporarily unavailable.
pub fn report_error_async(
    level: &str,
    source: &str,
    message: impl Into<String>,
    stack: Option<String>,
    context: Option<String>,
) {
    let report = build_report(level, source, &message.into(), stack, context);
    let now = Utc::now().timestamp_millis();
    if !should_allow_report(&report, now) {
        return;
    }
    spawn_task(async move {
        if let PostOutcome::RetryLater = post_report(&report).await {
            enqueue_pending(&report);
        }
    });
}

/// Drains `pending_error_logs.jsonl` and uploads queued crash/error reports to the relay server.
pub async fn flush_pending_reports() {
    let Some(dir) = get_data_dir() else {
        return;
    };
    let path = pending_file_path_in(&dir);

    let batch: Vec<ClientErrorReport> = {
        let _guard = file_lock().lock().unwrap_or_else(|e| e.into_inner());
        let Ok(raw) = fs::read_to_string(&path) else {
            return;
        };
        if raw.trim().is_empty() {
            return;
        }
        // Clear file while flushing; any failed items (plus any new items added concurrently)
        // will be re-appended below.
        let _ = fs::remove_file(&path);
        let now = Utc::now().timestamp_millis();
        raw.lines()
            .filter_map(|l| serde_json::from_str::<ClientErrorReport>(l).ok())
            .filter(|r| {
                r.client_ts_ms == 0 || now.saturating_sub(r.client_ts_ms) <= MAX_PENDING_AGE_MS
            })
            .collect()
    };

    if batch.is_empty() {
        return;
    }

    let mut remaining = Vec::new();
    let mut stop_trying = false;
    for report in batch {
        if stop_trying {
            remaining.push(report);
            continue;
        }
        match post_report(&report).await {
            PostOutcome::Delivered | PostOutcome::PermanentReject => {}
            PostOutcome::RetryLater => {
                warn!("Deferred pending crash/error report upload (server unreachable)");
                remaining.push(report);
                stop_trying = true;
            }
        }
    }

    if !remaining.is_empty() {
        for r in &remaining {
            enqueue_pending_in(&dir, r);
        }
    }
}

pub fn flush_pending_reports_async() {
    spawn_task(async move {
        flush_pending_reports().await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_pending_caps_size_and_roundtrips() {
        let tmp = std::env::temp_dir().join(format!(
            "dump_crash_test_{}_{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&tmp);
        for i in 0..55 {
            let r = build_report("error", "test", &format!("msg {}", i), None, None);
            enqueue_pending_in(&tmp, &r);
        }
        let raw = fs::read_to_string(pending_file_path_in(&tmp)).unwrap();
        let parsed: Vec<ClientErrorReport> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(parsed.len(), MAX_PENDING_REPORTS);
        assert_eq!(parsed.first().unwrap().message, "msg 5");
        assert_eq!(parsed.last().unwrap().message, "msg 54");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dedup_blocks_duplicate_non_fatal_but_allows_fatal() {
        let now = Utc::now().timestamp_millis() + 10_000_000;
        let r1 = build_report("error", "dedup_test_src", "same error", None, None);
        assert!(should_allow_report(&r1, now));
        assert!(!should_allow_report(&r1, now + 1000));

        let fatal = build_report("fatal", "dedup_test_src", "same crash", None, None);
        assert!(should_allow_report(&fatal, now));
        assert!(should_allow_report(&fatal, now + 1000));
    }
}
