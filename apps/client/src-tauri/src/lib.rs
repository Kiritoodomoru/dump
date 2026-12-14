mod bg_location;
mod crash_report;
mod engine;
mod location;
mod remote;
mod storage;
mod updater;

use dump_protocol::{
    ChatPayload, CodeType, CreateCodeResponse, GroupChatPayload, GroupSummary, LocationPrecision,
    PeerSummary,
};
use engine::{ClientEngine, ClientSnapshot, MyLocation, OutgoingCallSignal, WhoisInfo};
use std::sync::Arc;
use storage::ProfileStore;
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

#[tauri::command]
async fn get_snapshot(engine: State<'_, Arc<ClientEngine>>) -> Result<ClientSnapshot, String> {
    Ok(engine.snapshot().await)
}

#[tauri::command]
async fn redeem_onboarding(
    engine: State<'_, Arc<ClientEngine>>,
    server_url: String,
    code: String,
    callsign: String,
    device_label: String,
) -> Result<ClientSnapshot, String> {
    engine
        .redeem_onboarding(server_url, code, callsign, device_label)
        .await
}

#[tauri::command]
async fn redeem_link(
    engine: State<'_, Arc<ClientEngine>>,
    server_url: String,
    code: String,
    device_label: String,
) -> Result<ClientSnapshot, String> {
    engine.redeem_link(server_url, code, device_label).await
}

#[tauri::command]
async fn logout(engine: State<'_, Arc<ClientEngine>>) -> Result<(), String> {
    engine.logout().await
}

#[tauri::command]
async fn create_redeem_code(
    engine: State<'_, Arc<ClientEngine>>,
    code_type: CodeType,
    ttl_secs: Option<u64>,
    group_id: Option<Uuid>,
) -> Result<CreateCodeResponse, String> {
    engine.create_redeem_code(code_type, ttl_secs, group_id).await
}

#[tauri::command]
async fn create_group(
    engine: State<'_, Arc<ClientEngine>>,
    name: String,
    member_user_ids: Vec<Uuid>,
) -> Result<GroupSummary, String> {
    engine.create_group(name, member_user_ids).await
}

#[tauri::command]
async fn add_group_member(
    engine: State<'_, Arc<ClientEngine>>,
    group_id: Uuid,
    user_id: Uuid,
) -> Result<GroupSummary, String> {
    engine.add_group_member(group_id, user_id).await
}

#[tauri::command]
async fn redeem_group_code(
    engine: State<'_, Arc<ClientEngine>>,
    code: String,
) -> Result<GroupSummary, String> {
    engine.redeem_group_code(code).await
}

#[tauri::command]
async fn leave_group(engine: State<'_, Arc<ClientEngine>>, group_id: Uuid) -> Result<(), String> {
    engine.leave_group(group_id).await
}

#[tauri::command]
async fn send_group_message(
    engine: State<'_, Arc<ClientEngine>>,
    group_id: Uuid,
    body: String,
    image_data_url: Option<String>,
) -> Result<GroupChatPayload, String> {
    engine
        .send_group_message(group_id, body, image_data_url)
        .await
}

#[tauri::command]
async fn redeem_pair_code(
    engine: State<'_, Arc<ClientEngine>>,
    code: String,
) -> Result<PeerSummary, String> {
    engine.redeem_pair_code(code).await
}

#[tauri::command]
async fn send_chat_message(
    engine: State<'_, Arc<ClientEngine>>,
    peer_user_id: Uuid,
    body: String,
    image_data_url: Option<String>,
) -> Result<ChatPayload, String> {
    engine
        .send_chat_message(peer_user_id, body, image_data_url)
        .await
}

#[tauri::command]
async fn delete_chat_completely(
    engine: State<'_, Arc<ClientEngine>>,
    kind: String,
    channel_id: Uuid,
) -> Result<(), String> {
    engine.delete_chat_completely(kind, channel_id).await
}

#[tauri::command]
async fn set_chat_timer(
    engine: State<'_, Arc<ClientEngine>>,
    kind: String,
    channel_id: Uuid,
    ttl_secs: Option<u64>,
) -> Result<(), String> {
    engine.set_chat_timer(kind, channel_id, ttl_secs).await
}

#[tauri::command]
async fn publish_location(
    engine: State<'_, Arc<ClientEngine>>,
    lat: f64,
    lon: f64,
    accuracy_m: f32,
    heading_deg: Option<f32>,
    speed_mps: Option<f32>,
    simulated: Option<bool>,
) -> Result<MyLocation, String> {
    engine
        .publish_location(
            lat,
            lon,
            accuracy_m,
            heading_deg,
            speed_mps,
            simulated.unwrap_or(false),
        )
        .await
}

#[tauri::command]
async fn set_location_precision(
    engine: State<'_, Arc<ClientEngine>>,
    mode: LocationPrecision,
    peer_user_id: Option<Uuid>,
) -> Result<LocationPrecision, String> {
    engine.set_location_precision(mode, peer_user_id).await
}

#[tauri::command]
async fn revoke_peer(
    engine: State<'_, Arc<ClientEngine>>,
    peer_user_id: Uuid,
) -> Result<(), String> {
    engine.revoke_peer(peer_user_id).await
}

#[tauri::command]
async fn revoke_device(
    engine: State<'_, Arc<ClientEngine>>,
    device_id: Uuid,
) -> Result<(), String> {
    engine.revoke_device(device_id).await
}

#[tauri::command]
async fn get_whois(
    engine: State<'_, Arc<ClientEngine>>,
    peer_user_id: Uuid,
) -> Result<WhoisInfo, String> {
    engine.get_whois(peer_user_id).await
}

#[tauri::command]
fn get_app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[tauri::command]
async fn check_for_update(app: AppHandle) -> Result<Option<updater::UpdateAvailableInfo>, String> {
    updater::check_for_update(&app).await
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<Option<String>, String> {
    updater::install_update(&app).await
}

#[tauri::command]
async fn trigger_account_update(
    engine: State<'_, Arc<ClientEngine>>,
    version: String,
) -> Result<(), String> {
    engine.trigger_account_update(version).await
}

#[tauri::command]
async fn reverse_geocode(
    engine: State<'_, Arc<ClientEngine>>,
    lat: f64,
    lon: f64,
) -> Result<String, String> {
    engine.reverse_geocode(lat, lon).await
}

#[tauri::command]
async fn send_ping(
    engine: State<'_, Arc<ClientEngine>>,
    active: Option<bool>,
) -> Result<engine::PingEvent, String> {
    engine.send_ping(active).await
}

#[tauri::command]
async fn get_device_location(
    engine: State<'_, Arc<ClientEngine>>,
) -> Result<location::DeviceLocationFix, String> {
    engine.get_device_location().await
}

#[tauri::command]
async fn set_my_color(engine: State<'_, Arc<ClientEngine>>, color: String) -> Result<(), String> {
    engine.set_my_color(color).await
}

#[tauri::command]
async fn set_my_avatar(
    engine: State<'_, Arc<ClientEngine>>,
    avatar_data_url: Option<String>,
) -> Result<Option<String>, String> {
    engine.set_my_avatar(avatar_data_url).await
}

#[cfg(target_os = "macos")]
extern "C" {
    fn dump_macos_set_dock_icon(png_bytes: *const u8, len: usize);
    fn dump_macos_start_ringtone();
    fn dump_macos_stop_ringtone();
}

pub(crate) fn start_desktop_ringtone(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    unsafe {
        dump_macos_start_ringtone();
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = app;
    }
}

pub(crate) fn stop_desktop_ringtone() {
    #[cfg(target_os = "macos")]
    unsafe {
        dump_macos_stop_ringtone();
    }
}

#[tauri::command]
fn stop_call_ringtone() {
    stop_desktop_ringtone();
}

#[cfg(target_os = "macos")]
fn theme_icon_png_bytes(theme: &str) -> &'static [u8] {
    match theme.trim().to_ascii_lowercase().as_str() {
        "amber" => include_bytes!("../icons/icon_amber.png"),
        "cyan" => include_bytes!("../icons/icon_cyan.png"),
        "mono" => include_bytes!("../icons/icon_mono.png"),
        _ => include_bytes!("../icons/icon_phosphor.png"),
    }
}

#[cfg(all(not(any(target_os = "android", target_os = "ios")), not(target_os = "macos")))]
fn render_theme_icon_rgba(theme: &str, size: u32) -> Vec<u8> {
    let (bg, bg_top, acc): ([f32; 3], [f32; 3], [f32; 3]) =
        match theme.trim().to_ascii_lowercase().as_str() {
            "amber" => ([12.0, 8.0, 4.0], [24.0, 17.0, 9.0], [255.0, 176.0, 0.0]),
            "cyan" => ([5.0, 11.0, 16.0], [11.0, 22.0, 31.0], [61.0, 232.0, 255.0]),
            "mono" => ([11.0, 11.0, 11.0], [24.0, 24.0, 24.0], [255.0, 255.0, 255.0]),
            _ => ([8.0, 13.0, 10.0], [16.0, 25.0, 20.0], [57.0, 255.0, 136.0]),
        };
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = (size as f32 - 1.0) * 0.5;
    let half_box = size as f32 * 0.44;
    let corner_r = half_box * 0.452;
    let inner = half_box - corner_r;
    let r_outer = half_box * 0.78;
    let r_inner = half_box * 0.41;
    let r_dot = half_box * 0.16;
    let stroke = (half_box * 0.032).max(1.0);
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let qx = (dx.abs() - inner).max(0.0);
            let qy = (dy.abs() - inner).max(0.0);
            let sd = if qx > 0.0 && qy > 0.0 {
                let p = 2.65_f32;
                ((qx / corner_r).powf(p) + (qy / corner_r).powf(p)).powf(1.0 / p) * corner_r
                    - corner_r
            } else {
                dx.abs().max(dy.abs()) - half_box
            };
            let alpha = (0.75 - sd).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let vt = ((dy + half_box) / (2.0 * half_box)).clamp(0.0, 1.0);
            let br = bg_top[0] + (bg[0] - bg_top[0]) * vt;
            let bg_c = bg_top[1] + (bg[1] - bg_top[1]) * vt;
            let bb = bg_top[2] + (bg[2] - bg_top[2]) * vt;
            let dist = (dx * dx + dy * dy).sqrt();
            let mut t: f32 = 0.0;
            if dist <= r_outer && (dx.abs() <= 0.65 || dy.abs() <= 0.65) {
                t = t.max(0.28);
            }
            let d_outer = (dist - r_outer).abs();
            if d_outer <= stroke {
                t = t.max((1.0 - (d_outer / stroke).powi(2)).clamp(0.0, 1.0));
            }
            let d_inner = (dist - r_inner).abs();
            if d_inner <= stroke {
                t = t.max((1.0 - (d_inner / stroke).powi(2)).clamp(0.0, 1.0));
            }
            if dist <= r_dot + 0.8 {
                t = t.max(((r_dot + 0.8 - dist) / 0.8).clamp(0.0, 1.0));
            }
            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = (br + (acc[0] - br) * t).round() as u8;
            rgba[idx + 1] = (bg_c + (acc[1] - bg_c) * t).round() as u8;
            rgba[idx + 2] = (bb + (acc[2] - bb) * t).round() as u8;
            rgba[idx + 3] = (alpha * 255.0).round() as u8;
        }
    }
    rgba
}

pub(crate) fn apply_desktop_app_icon(app: &AppHandle, theme: &str) {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        let bytes = theme_icon_png_bytes(theme);
        unsafe {
            dump_macos_set_dock_icon(bytes.as_ptr(), bytes.len());
        }
    }
    #[cfg(all(not(any(target_os = "android", target_os = "ios")), not(target_os = "macos")))]
    {
        if let Some(win) = app.get_webview_window("main") {
            let rgba = render_theme_icon_rgba(theme, 64);
            let _ = win.set_icon(tauri::image::Image::new_owned(rgba, 64, 64));
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (app, theme);
    }
}

#[tauri::command]
fn set_app_icon_theme(app: AppHandle, theme: String) {
    apply_desktop_app_icon(&app, &theme);
}

#[tauri::command]
async fn set_theme(
    app: AppHandle,
    engine: State<'_, Arc<ClientEngine>>,
    theme: String,
) -> Result<String, String> {
    let applied = engine.set_theme(theme).await?;
    apply_desktop_app_icon(&app, &applied);
    Ok(applied)
}

#[tauri::command]
async fn send_call_signal(
    engine: State<'_, Arc<ClientEngine>>,
    signal: OutgoingCallSignal,
) -> Result<(), String> {
    engine.send_call_signal(signal).await
}

#[tauri::command]
fn take_pending_incoming_call() -> Vec<engine::IncomingCallSignalEvent> {
    bg_location::take_pending_incoming_call()
}

#[tauri::command]
async fn start_native_screen_share(app: AppHandle) -> Result<(), String> {
    remote::start_native_screen_share(app).await
}

#[tauri::command]
fn stop_native_screen_share() {
    remote::stop_native_screen_share();
}

#[tauri::command]
fn check_remote_control_permission(prompt: bool) -> Result<bool, String> {
    remote::check_remote_control_permission(prompt)
}

#[tauri::command]
fn set_remote_control_consent(app: AppHandle, allowed: bool, peer_label: Option<String>) {
    remote::set_remote_control_consent(app, allowed, peer_label);
}

#[tauri::command]
async fn inject_remote_input(event: remote::RemoteInputEvent) -> Result<(), String> {
    tokio::task::spawn_blocking(move || remote::inject_remote_input(event))
        .await
        .map_err(|e| format!("Remote input task error: {}", e))?
}

#[tauri::command]
fn report_client_error(
    level: String,
    source: String,
    message: String,
    stack: Option<String>,
    context: Option<String>,
) {
    crash_report::report_error_async(&level, &source, message, stack, context);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    crash_report::install_panic_hook();

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init());
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }

    builder
        .setup(|app| {
            bg_location::stop_standalone_relay_sync();
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("dump_client"));
            crash_report::set_data_dir(&data_dir);
            let store = ProfileStore::new(&data_dir);
            if let Some(saved_theme) = store.load().and_then(|p| p.theme) {
                apply_desktop_app_icon(app.handle(), &saved_theme);
            }
            let engine = ClientEngine::new(app.handle().clone(), store);
            bg_location::register_global_engine(engine.clone());
            crash_report::flush_pending_reports_async();
            app.manage(engine);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            redeem_onboarding,
            redeem_link,
            logout,
            create_redeem_code,
            create_group,
            add_group_member,
            redeem_group_code,
            leave_group,
            send_group_message,
            redeem_pair_code,
            send_chat_message,
            delete_chat_completely,
            set_chat_timer,
            publish_location,
            set_location_precision,
            revoke_peer,
            revoke_device,
            get_whois,
            get_app_version,
            check_for_update,
            install_update,
            trigger_account_update,
            reverse_geocode,
            send_ping,
            get_device_location,
            set_my_color,
            set_my_avatar,
            set_theme,
            set_app_icon_theme,
            send_call_signal,
            take_pending_incoming_call,
            stop_call_ringtone,
            start_native_screen_share,
            stop_native_screen_share,
            check_remote_control_permission,
            set_remote_control_consent,
            inject_remote_input,
            report_client_error,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Dump application");
}
