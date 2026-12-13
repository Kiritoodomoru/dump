use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::AppHandle;
#[cfg(target_os = "macos")]
use tauri::Emitter;

static REMOTE_CONTROL_ALLOWED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static MACOS_SCREEN_RUNNING: AtomicBool = AtomicBool::new(false);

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
/// Must ONLY be set to `true` after the local user clicks "ALLOW CONTROL".
pub fn set_remote_control_consent(allowed: bool) {
    REMOTE_CONTROL_ALLOWED.store(allowed, Ordering::SeqCst);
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

        MACOS_SCREEN_RUNNING.store(true, Ordering::SeqCst);
        tokio::spawn(async move {
            let mut last_seq: u64 = 0;
            while MACOS_SCREEN_RUNNING.load(Ordering::SeqCst) {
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
                match frame_opt {
                    Some(Ok(ev)) => {
                        let _ = app.emit("dump://screen-frame", ev);
                    }
                    Some(Err(())) => {
                        MACOS_SCREEN_RUNNING.store(false, Ordering::SeqCst);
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
        MACOS_SCREEN_RUNNING.store(false, Ordering::SeqCst);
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
            let act = match ev.action.as_deref() {
                Some("down") => 0,
                Some("up") => 1,
                _ => 2,
            };
            let key_c = CString::new(ev.key.unwrap_or_default()).unwrap_or_default();
            let empty_c = CString::new("").unwrap();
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
            let empty_c = CString::new("").unwrap();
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
