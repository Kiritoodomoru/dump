use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicU64;
use tauri::AppHandle;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tauri::Emitter;

static REMOTE_CONTROL_ALLOWED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static MACOS_SCREEN_SESSION: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "macos")]
static EMERGENCY_WATCH_GEN: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "windows")]
static EMERGENCY_WATCH_RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenFrameEvent {
    pub data_url: String,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteInputEvent {
    pub kind: String,
    #[serde(default)]
    pub nx: Option<f64>,
    #[serde(default)]
    pub ny: Option<f64>,
    #[serde(default)]
    pub end_nx: Option<f64>,
    #[serde(default)]
    pub end_ny: Option<f64>,
    #[serde(default)]
    pub button: Option<String>,
    #[serde(default)]
    pub dx: Option<f64>,
    #[serde(default)]
    pub dy: Option<f64>,
    #[serde(default)]
    pub duration_ms: Option<u32>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub ctrl: Option<bool>,
    #[serde(default)]
    pub alt: Option<bool>,
    #[serde(default)]
    pub shift: Option<bool>,
    #[serde(default)]
    pub meta: Option<bool>,
    #[serde(default)]
    pub text: Option<String>,
}

/// Explicitly enables or revokes OS input injection on this device.
/// When enabled, shows a native always-on-top floating notification banner and starts a
/// global ESC key watcher so the host can kill remote control anytime, in any app.
pub fn set_remote_control_consent(app: AppHandle, allowed: bool, peer_label: Option<String>) {
    REMOTE_CONTROL_ALLOWED.store(allowed, Ordering::SeqCst);

    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        if allowed {
            let label = peer_label.unwrap_or_else(|| "peer".to_string());
            let cstr = CString::new(label).unwrap_or_default();
            unsafe { macos_ffi::dump_macos_show_remote_banner(cstr.as_ptr()) };
            let watch_gen = EMERGENCY_WATCH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
            let app_clone = app.clone();
            // Always use tauri::async_runtime::spawn so calling from a sync Tauri command
            // (which runs on the macOS AppKit main thread without a Tokio thread-local context)
            // never panics and aborts across the WebKit FFI boundary.
            tauri::async_runtime::spawn(async move {
                while REMOTE_CONTROL_ALLOWED.load(Ordering::SeqCst)
                    && EMERGENCY_WATCH_GEN.load(Ordering::SeqCst) == watch_gen
                {
                    if unsafe { macos_ffi::dump_macos_poll_emergency_stop() } != 0 {
                        REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                        EMERGENCY_WATCH_GEN.fetch_add(1, Ordering::SeqCst);
                        unsafe { macos_ffi::dump_macos_hide_remote_banner() };
                        let _ = app_clone.emit("dump://remote-emergency-stop", "esc");
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                }
            });
        } else {
            EMERGENCY_WATCH_GEN.fetch_add(1, Ordering::SeqCst);
            unsafe { macos_ffi::dump_macos_hide_remote_banner() };
        }
    }

    #[cfg(target_os = "windows")]
    {
        if allowed {
            let label = peer_label.unwrap_or_else(|| "peer".to_string());
            if !EMERGENCY_WATCH_RUNNING.swap(true, Ordering::SeqCst) {
                let app_clone = app.clone();
                std::thread::spawn(move || {
                    run_windows_remote_banner_and_esc_watch(app_clone, label);
                    EMERGENCY_WATCH_RUNNING.store(false, Ordering::SeqCst);
                });
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (app, peer_label);
    }
}

#[cfg(target_os = "macos")]
mod macos_ffi {
    use std::ffi::c_char;

    extern "C" {
        pub fn dump_macos_screen_start() -> i32;
        pub fn dump_macos_screen_status() -> i32;
        pub fn dump_macos_screen_poll(
            last_seq: u64,
            out_seq: *mut u64,
            out_buf: *mut *mut u8,
            out_len: *mut usize,
            out_w: *mut i32,
            out_h: *mut i32,
        ) -> i32;
        pub fn dump_macos_free_buf(ptr: *mut u8);
        pub fn dump_macos_screen_stop();
        pub fn dump_macos_check_accessibility(prompt: i32) -> i32;
        pub fn dump_macos_inject_mouse(
            action: i32,
            nx: f64,
            ny: f64,
            button: i32,
            dx: f64,
            dy: f64,
            end_nx: f64,
            end_ny: f64,
        ) -> i32;
        pub fn dump_macos_inject_key(
            action: i32,
            key_cstr: *const c_char,
            text_cstr: *const c_char,
            ctrl: i32,
            alt: i32,
            shift: i32,
            meta: i32,
        ) -> i32;
        pub fn dump_macos_show_remote_banner(peer_cstr: *const c_char);
        pub fn dump_macos_hide_remote_banner();
        pub fn dump_macos_poll_emergency_stop() -> i32;
    }
}

pub async fn start_native_screen_share(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use base64::{engine::general_purpose::STANDARD as B64, Engine as _};

        stop_native_screen_share();
        let rc = unsafe { macos_ffi::dump_macos_screen_start() };
        if rc <= 0 {
            return Err("Screen Recording permission required in macOS System Settings.".into());
        }

        // Wait up to 2.5s for ScreenCaptureKit async start confirmation
        let mut started = false;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let st = unsafe { macos_ffi::dump_macos_screen_status() };
            if st == 2 {
                started = true;
                break;
            }
            if st < 0 {
                unsafe { macos_ffi::dump_macos_screen_stop() };
                return Err(
                    "Screen Recording permission denied. Enable Dump in macOS System Settings → Privacy & Security → Screen Recording, then retry."
                        .into(),
                );
            }
        }
        if !started {
            let st = unsafe { macos_ffi::dump_macos_screen_status() };
            if st < 0 {
                unsafe { macos_ffi::dump_macos_screen_stop() };
                return Err(
                    "Screen Recording permission denied. Enable Dump in macOS System Settings → Privacy & Security → Screen Recording."
                        .into(),
                );
            }
        }

        let session_id = MACOS_SCREEN_SESSION.fetch_add(1, Ordering::SeqCst) + 1;
        tauri::async_runtime::spawn(async move {
            let mut last_seq: u64 = 0;
            while MACOS_SCREEN_SESSION.load(Ordering::SeqCst) == session_id {
                let frame_opt = {
                    let mut seq: u64 = 0;
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut len: usize = 0;
                    let mut w: i32 = 0;
                    let mut h: i32 = 0;

                    let res = unsafe {
                        macos_ffi::dump_macos_screen_poll(
                            last_seq,
                            &mut seq,
                            &mut ptr,
                            &mut len,
                            &mut w,
                            &mut h,
                        )
                    };
                    if res == 1 && !ptr.is_null() && len > 0 {
                        last_seq = seq;
                        let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
                        let data_url = format!("data:image/jpeg;base64,{}", B64.encode(bytes));
                        unsafe { macos_ffi::dump_macos_free_buf(ptr) };
                        Some(Ok(ScreenFrameEvent {
                            data_url,
                            width: w,
                            height: h,
                        }))
                    } else if res < 0 {
                        Some(Err(()))
                    } else {
                        None
                    }
                };
                if MACOS_SCREEN_SESSION.load(Ordering::SeqCst) != session_id {
                    break;
                }
                match frame_opt {
                    Some(Ok(ev)) => {
                        let _ = app.emit("dump://screen-frame", ev);
                    }
                    Some(Err(())) => {
                        let _ = MACOS_SCREEN_SESSION.compare_exchange(
                            session_id,
                            session_id.wrapping_add(1),
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        );
                        break;
                    }
                    None => {}
                }
                tokio::time::sleep(std::time::Duration::from_millis(65)).await;
            }
        });
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("use_browser_or_android_screen_share".into())
    }
}

pub fn stop_native_screen_share() {
    #[cfg(target_os = "macos")]
    {
        MACOS_SCREEN_SESSION.fetch_add(1, Ordering::SeqCst);
        unsafe { macos_ffi::dump_macos_screen_stop() };
    }
}

pub fn check_remote_control_permission(prompt: bool) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let ok = unsafe { macos_ffi::dump_macos_check_accessibility(if prompt { 1 } else { 0 }) };
        return Ok(ok != 0);
    }
    #[cfg(target_os = "windows")]
    {
        let _ = prompt;
        return Ok(true);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = prompt;
        Ok(false)
    }
}

pub fn inject_remote_input(ev: RemoteInputEvent) -> Result<(), String> {
    if !REMOTE_CONTROL_ALLOWED.load(Ordering::SeqCst) {
        return Err("Remote control is not currently permitted by this user.".into());
    }

    #[cfg(target_os = "macos")]
    {
        return inject_macos(ev);
    }

    #[cfg(target_os = "windows")]
    {
        return inject_windows(ev);
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = ev;
        Err("Remote input injection handled by Android bridge.".into())
    }
}

#[cfg(target_os = "macos")]
fn inject_macos(ev: RemoteInputEvent) -> Result<(), String> {
    use std::ffi::CString;

    let btn = match ev.button.as_deref() {
        Some("right") => 1,
        Some("middle") => 2,
        _ => 0,
    };
    let nx = ev.nx.unwrap_or(0.5).clamp(0.0, 1.0);
    let ny = ev.ny.unwrap_or(0.5).clamp(0.0, 1.0);
    let dx = ev.dx.unwrap_or(0.0);
    let dy = ev.dy.unwrap_or(0.0);
    let end_nx = ev.end_nx.unwrap_or(nx).clamp(0.0, 1.0);
    let end_ny = ev.end_ny.unwrap_or(ny).clamp(0.0, 1.0);

    let rc = match ev.kind.as_str() {
        "move" => unsafe { macos_ffi::dump_macos_inject_mouse(0, nx, ny, btn, 0.0, 0.0, nx, ny) },
        "down" => unsafe { macos_ffi::dump_macos_inject_mouse(1, nx, ny, btn, 0.0, 0.0, nx, ny) },
        "up" => unsafe { macos_ffi::dump_macos_inject_mouse(2, nx, ny, btn, 0.0, 0.0, nx, ny) },
        "click" => unsafe { macos_ffi::dump_macos_inject_mouse(3, nx, ny, btn, 0.0, 0.0, nx, ny) },
        "dblclick" => unsafe {
            macos_ffi::dump_macos_inject_mouse(4, nx, ny, btn, 0.0, 0.0, nx, ny)
        },
        "scroll" => unsafe { macos_ffi::dump_macos_inject_mouse(5, nx, ny, 0, dx, dy, nx, ny) },
        "swipe" => unsafe {
            macos_ffi::dump_macos_inject_mouse(6, nx, ny, 0, 0.0, 0.0, end_nx, end_ny)
        },
        "key" => {
            // Never allow remote peer to spoof the local Escape kill-switch
            if ev.key.as_deref() == Some("Escape") {
                return Ok(());
            }
            let act = match ev.action.as_deref() {
                Some("down") => 0,
                Some("up") => 1,
                _ => 2,
            };
            let key_c = CString::new(ev.key.unwrap_or_default()).unwrap_or_default();
            let empty_c = CString::default();
            unsafe {
                macos_ffi::dump_macos_inject_key(
                    act,
                    key_c.as_ptr(),
                    empty_c.as_ptr(),
                    if ev.ctrl.unwrap_or(false) { 1 } else { 0 },
                    if ev.alt.unwrap_or(false) { 1 } else { 0 },
                    if ev.shift.unwrap_or(false) { 1 } else { 0 },
                    if ev.meta.unwrap_or(false) { 1 } else { 0 },
                )
            }
        }
        "text" => {
            let empty_c = CString::default();
            let txt_c = CString::new(ev.text.unwrap_or_default()).unwrap_or_default();
            unsafe {
                macos_ffi::dump_macos_inject_key(3, empty_c.as_ptr(), txt_c.as_ptr(), 0, 0, 0, 0)
            }
        }
        _ => 0,
    };

    if rc < 0 {
        Err("Accessibility permission required in macOS System Settings.".into())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn inject_windows(ev: RemoteInputEvent) -> Result<(), String> {
    const INPUT_MOUSE: u32 = 0;
    const INPUT_KEYBOARD: u32 = 1;

    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
    const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
    const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
    const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
    const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
    const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
    const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;

    const KEYEVENTF_KEYUP: u32 = 0x0002;
    const KEYEVENTF_UNICODE: u32 = 0x0004;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MouseInput {
        dx: i32,
        dy: i32,
        mouse_data: u32,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct KeybdInput {
        w_vk: u16,
        w_scan: u16,
        dw_flags: u32,
        time: u32,
        dw_extra_info: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct HardwareInput {
        u_msg: u32,
        w_param_l: u16,
        w_param_h: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union InputUnion {
        mi: MouseInput,
        ki: KeybdInput,
        hi: HardwareInput,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Input {
        r#type: u32,
        u: InputUnion,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SendInput(c_inputs: u32, p_inputs: *const Input, cb_size: i32) -> u32;
    }

    fn send_inputs(inputs: &[Input]) {
        if inputs.is_empty() {
            return;
        }
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            );
        }
    }

    fn mouse_input(dx: i32, dy: i32, mouse_data: u32, dw_flags: u32) -> Input {
        Input {
            r#type: INPUT_MOUSE,
            u: InputUnion {
                mi: MouseInput {
                    dx,
                    dy,
                    mouse_data,
                    dw_flags,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        }
    }

    fn key_input(w_vk: u16, w_scan: u16, dw_flags: u32) -> Input {
        Input {
            r#type: INPUT_KEYBOARD,
            u: InputUnion {
                ki: KeybdInput {
                    w_vk,
                    w_scan,
                    dw_flags,
                    time: 0,
                    dw_extra_info: 0,
                },
            },
        }
    }

    fn abs_coord(n: f64) -> i32 {
        (n.clamp(0.0, 1.0) * 65535.0).round() as i32
    }

    fn map_vk(k: &str) -> Option<u16> {
        match k {
            "Backspace" => Some(0x08),
            "Tab" => Some(0x09),
            "Enter" => Some(0x0D),
            "Shift" => Some(0x10),
            "Control" => Some(0x11),
            "Alt" => Some(0x12),
            "Escape" => Some(0x1B),
            " " | "Space" => Some(0x20),
            "PageUp" => Some(0x21),
            "PageDown" => Some(0x22),
            "End" => Some(0x23),
            "Home" => Some(0x24),
            "ArrowLeft" => Some(0x25),
            "ArrowUp" => Some(0x26),
            "ArrowRight" => Some(0x27),
            "ArrowDown" => Some(0x28),
            "Delete" => Some(0x2E),
            "Meta" => Some(0x5B),
            "F1" => Some(0x70),
            "F2" => Some(0x71),
            "F3" => Some(0x72),
            "F4" => Some(0x73),
            "F5" => Some(0x74),
            "F6" => Some(0x75),
            "F7" => Some(0x76),
            "F8" => Some(0x77),
            "F9" => Some(0x78),
            "F10" => Some(0x79),
            "F11" => Some(0x7A),
            "F12" => Some(0x7B),
            s if s.len() == 1 => {
                let b = s.as_bytes()[0].to_ascii_uppercase();
                if b.is_ascii_alphanumeric() {
                    Some(b as u16)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    let ax = abs_coord(ev.nx.unwrap_or(0.5));
    let ay = abs_coord(ev.ny.unwrap_or(0.5));
    let (down_flag, up_flag) = match ev.button.as_deref() {
        Some("right") => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        Some("middle") => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };

    match ev.kind.as_str() {
        "move" => {
            send_inputs(&[mouse_input(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)]);
        }
        "down" => {
            send_inputs(&[mouse_input(
                ax,
                ay,
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | down_flag,
            )]);
        }
        "up" => {
            send_inputs(&[mouse_input(
                ax,
                ay,
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | up_flag,
            )]);
        }
        "click" => {
            send_inputs(&[
                mouse_input(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
                mouse_input(ax, ay, 0, down_flag),
                mouse_input(ax, ay, 0, up_flag),
            ]);
        }
        "dblclick" => {
            send_inputs(&[
                mouse_input(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE),
                mouse_input(ax, ay, 0, down_flag),
                mouse_input(ax, ay, 0, up_flag),
                mouse_input(ax, ay, 0, down_flag),
                mouse_input(ax, ay, 0, up_flag),
            ]);
        }
        "scroll" => {
            send_inputs(&[mouse_input(ax, ay, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)]);
            let dy = ev.dy.unwrap_or(0.0);
            let dx = ev.dx.unwrap_or(0.0);
            if dy.abs() > 0.5 {
                let delta = ((-dy * 1.8).clamp(-600.0, 600.0) as i32) as u32;
                send_inputs(&[mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL)]);
            }
            if dx.abs() > 0.5 {
                let delta = ((dx * 1.8).clamp(-600.0, 600.0) as i32) as u32;
                send_inputs(&[mouse_input(0, 0, delta, MOUSEEVENTF_HWHEEL)]);
            }
        }
        "swipe" => {
            let ex = abs_coord(ev.end_nx.unwrap_or(ev.nx.unwrap_or(0.5)));
            let ey = abs_coord(ev.end_ny.unwrap_or(ev.ny.unwrap_or(0.5)));
            send_inputs(&[mouse_input(
                ax,
                ay,
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTDOWN,
            )]);
            for i in 1..=8 {
                let t = i as f64 / 8.0;
                let cx = ax + ((ex - ax) as f64 * t) as i32;
                let cy = ay + ((ey - ay) as f64 * t) as i32;
                send_inputs(&[mouse_input(cx, cy, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE)]);
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            send_inputs(&[mouse_input(
                ex,
                ey,
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTUP,
            )]);
        }
        "text" => {
            if let Some(txt) = ev.text {
                let mut seq = Vec::new();
                for unit in txt.encode_utf16() {
                    seq.push(key_input(0, unit, KEYEVENTF_UNICODE));
                    seq.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
                send_inputs(&seq);
            }
        }
        "key" => {
            let key_str = ev.key.unwrap_or_default();
            // Never allow remote peer to spoof the local Escape kill-switch
            if key_str == "Escape" {
                return Ok(());
            }
            let act = ev.action.as_deref().unwrap_or("press");
            let use_mods = ev.ctrl.unwrap_or(false)
                || ev.alt.unwrap_or(false)
                || ev.meta.unwrap_or(false);
            if !use_mods && key_str.chars().count() == 1 && (act == "down" || act == "press") {
                let mut seq = Vec::new();
                for unit in key_str.encode_utf16() {
                    seq.push(key_input(0, unit, KEYEVENTF_UNICODE));
                    seq.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
                send_inputs(&seq);
            } else if let Some(vk) = map_vk(&key_str) {
                let mut seq = Vec::new();
                if act == "down" || act == "press" {
                    if ev.ctrl.unwrap_or(false) {
                        seq.push(key_input(0x11, 0, 0));
                    }
                    if ev.alt.unwrap_or(false) {
                        seq.push(key_input(0x12, 0, 0));
                    }
                    if ev.shift.unwrap_or(false) {
                        seq.push(key_input(0x10, 0, 0));
                    }
                    if ev.meta.unwrap_or(false) {
                        seq.push(key_input(0x5B, 0, 0));
                    }
                    seq.push(key_input(vk, 0, 0));
                }
                if act == "up" || act == "press" {
                    seq.push(key_input(vk, 0, KEYEVENTF_KEYUP));
                    if ev.meta.unwrap_or(false) {
                        seq.push(key_input(0x5B, 0, KEYEVENTF_KEYUP));
                    }
                    if ev.shift.unwrap_or(false) {
                        seq.push(key_input(0x10, 0, KEYEVENTF_KEYUP));
                    }
                    if ev.alt.unwrap_or(false) {
                        seq.push(key_input(0x12, 0, KEYEVENTF_KEYUP));
                    }
                    if ev.ctrl.unwrap_or(false) {
                        seq.push(key_input(0x11, 0, KEYEVENTF_KEYUP));
                    }
                }
                send_inputs(&seq);
            }
        }
        _ => {}
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn run_windows_remote_banner_and_esc_watch(app: AppHandle, peer_label: String) {
    use std::ffi::c_void;
    use std::sync::Mutex;

    const VK_ESCAPE: i32 = 0x1B;
    const SM_CXSCREEN: i32 = 0;
    const WS_POPUP: u32 = 0x80000000;
    const WS_VISIBLE: u32 = 0x10000000;
    const WS_EX_TOPMOST: u32 = 0x00000008;
    const WS_EX_TOOLWINDOW: u32 = 0x00000080;
    const WS_EX_NOACTIVATE: u32 = 0x08000000;
    const WM_PAINT: u32 = 0x000F;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const PM_REMOVE: u32 = 0x0001;
    const TRANSPARENT: i32 = 1;
    const DT_CENTER: u32 = 0x00000001;
    const DT_VCENTER: u32 = 0x00000004;
    const DT_SINGLELINE: u32 = 0x00000020;

    static WIN_BANNER_STOP: AtomicBool = AtomicBool::new(false);
    static WIN_BANNER_TEXT: Mutex<Option<Vec<u16>>> = Mutex::new(None);
    static WIN_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct PaintStruct {
        hdc: isize,
        f_erase: i32,
        rc_paint: Rect,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn GetSystemMetrics(n_index: i32) -> i32;
        fn RegisterClassW(lp_wnd_class: *const WndClassW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: isize,
            h_menu: isize,
            h_instance: isize,
            lp_param: *mut c_void,
        ) -> isize;
        fn DefWindowProcW(h_wnd: isize, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn PeekMessageW(
            lp_msg: *mut Msg,
            h_wnd: isize,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
            w_remove_msg: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn DestroyWindow(h_wnd: isize) -> i32;
        fn BeginPaint(h_wnd: isize, lp_paint: *mut PaintStruct) -> isize;
        fn EndPaint(h_wnd: isize, lp_paint: *const PaintStruct) -> i32;
        fn GetClientRect(h_wnd: isize, lp_rect: *mut Rect) -> i32;
        fn FillRect(h_dc: isize, lprc: *const Rect, hbr: isize) -> i32;
        fn DrawTextW(
            hdc: isize,
            lpch_text: *const u16,
            cch_text: i32,
            lprc: *mut Rect,
            format: u32,
        ) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(color: u32) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: isize,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        match msg {
            WM_LBUTTONDOWN => {
                WIN_BANNER_STOP.store(true, Ordering::SeqCst);
                0
            }
            WM_PAINT => {
                let mut ps: PaintStruct = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc: Rect = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                // BGR color for deep red (#b41626 -> 0x002616B4)
                let brush = CreateSolidBrush(0x0026_16B4);
                FillRect(hdc, &rc, brush);
                DeleteObject(brush);
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, 0x00FF_FFFF);
                if let Ok(guard) = WIN_BANNER_TEXT.lock() {
                    if let Some(ref text_u16) = *guard {
                        let len = text_u16.len().saturating_sub(1) as i32;
                        DrawTextW(
                            hdc,
                            text_u16.as_ptr(),
                            len,
                            &mut rc,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                    }
                }
                EndPaint(hwnd, &ps);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }

    WIN_BANNER_STOP.store(false, Ordering::SeqCst);
    let banner_str = format!(
        "● @{} REMOTE ACTIVE — Press ESC anywhere or CLICK HERE to STOP\0",
        peer_label
    );
    if let Ok(mut guard) = WIN_BANNER_TEXT.lock() {
        *guard = Some(banner_str.encode_utf16().collect());
    }

    let class_name: Vec<u16> = "DumpRemoteBannerClass\0".encode_utf16().collect();
    let title: Vec<u16> = "Dump Remote Control Active\0".encode_utf16().collect();

    let hwnd = unsafe {
        if !WIN_CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: Some(wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: 0,
                h_icon: 0,
                h_cursor: 0,
                hbr_background: 0,
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            RegisterClassW(&wc);
        }
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let w = 520;
        let h = 38;
        let x = (screen_w - w) / 2;
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE,
            x,
            8,
            w,
            h,
            0,
            0,
            0,
            std::ptr::null_mut(),
        )
    };

    // Wait briefly if ESC was already held when starting
    let mut esc_was_down = unsafe { (GetAsyncKeyState(VK_ESCAPE) as u16 & 0x8000) != 0 };

    while REMOTE_CONTROL_ALLOWED.load(Ordering::SeqCst) {
        if hwnd != 0 {
            unsafe {
                let mut msg: Msg = std::mem::zeroed();
                while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        let esc_down = unsafe { (GetAsyncKeyState(VK_ESCAPE) as u16 & 0x8000) != 0 };
        let esc_pressed = esc_down && !esc_was_down;
        esc_was_down = esc_down;

        if esc_pressed || WIN_BANNER_STOP.load(Ordering::SeqCst) {
            REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
            let _ = app.emit("dump://remote-emergency-stop", "esc");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    if hwnd != 0 {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}
