#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod autostart;
mod cli;
mod clipboard;
mod core;

use crate::core::{Config, Result};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    mem::{size_of, zeroed},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{DataExchange::RegisterClipboardFormatW, LibraryLoader::GetModuleHandleW},
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

const HOTKEY: i32 = 1;
const TRAY: u32 = WM_APP + 1;
const DONE: u32 = WM_APP + 2;
const READ_WATCHDOG: usize = 2;
const READ_TIMEOUT: Duration = Duration::from_secs(2);
const CACHE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const OPEN_CONFIG: usize = 100;
const OPEN_CACHE: usize = 101;
const QUIT: usize = 102;
static BUSY: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);
static TRAY_ACTIVE: AtomicBool = AtomicBool::new(false);
const ICON_RESOURCE_ID: u16 = 101;
const PREP_IDLE: u8 = 0;
const PREP_READING: u8 = 1;
const PREP_READY: u8 = 2;
const PREP_CANCELLED: u8 = 3;
static PREP_STATE: AtomicU8 = AtomicU8::new(PREP_IDLE);
static PREP_STARTED: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone)]
struct App {
    config: Config,
    dir: PathBuf,
    hotkey_vk: u32,
    paste: (u32, u32),
    png: u32,
    jpeg: u32,
    cached: Arc<Mutex<Option<core::CachedImage>>>,
}

fn config_dir() -> Result<PathBuf> {
    let local =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is unavailable")?);
    core::config_directory(&local)
}
fn log(dir: &std::path::Path, text: &str) {
    let path = dir.join("performance.log");
    // Keep diagnostics bounded and do not log filenames or clipboard contents.
    if fs::metadata(&path).is_ok_and(|m| m.len() > 1024 * 1024) {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{text}");
    }
}
fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut n: NOTIFYICONDATAW = unsafe { zeroed() };
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n
}
fn tray_add(hwnd: HWND) -> bool {
    unsafe {
        let mut n = tray_data(hwnd);
        n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        n.uCallbackMessage = TRAY;
        n.hIcon = load_tray_icon();
        if n.hIcon.is_null() {
            return false;
        }
        let tip = clipboard::wide("AiImgPaste - image path bridge");
        n.szTip[..tip.len()].copy_from_slice(&tip);
        Shell_NotifyIconW(NIM_ADD, &n) != 0
    }
}
fn load_tray_icon() -> HICON {
    unsafe {
        LoadImageW(
            GetModuleHandleW(null()),
            ICON_RESOURCE_ID as usize as *const u16,
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
    }
}
fn notify(hwnd: HWND, text: &str) {
    // Hidden mode never creates a notification-area icon or balloon.
    if !TRAY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    unsafe {
        let mut n = tray_data(hwnd);
        n.uFlags = NIF_INFO;
        let title = clipboard::wide("AiImgPaste");
        n.szInfoTitle[..title.len()].copy_from_slice(&title);
        let msg: Vec<u16> = text.encode_utf16().take(254).chain([0]).collect();
        n.szInfo[..msg.len()].copy_from_slice(&msg);
        n.dwInfoFlags = NIIF_WARNING;
        Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

fn perform(owner: HWND, target: HWND, app: &App, current_stage: &mut &'static str) -> Result<()> {
    let c = &app.config;
    let dir = &app.dir;
    let start = Instant::now();
    let mut stage = |name: &'static str| {
        *current_stage = name;
    };
    stage("clipboard_read");
    let sequence_now = clipboard::sequence();
    let cached_path = app
        .cached
        .lock()
        .map_err(|_| "Image cache unavailable")?
        .as_ref()
        .and_then(|cached| cached.for_sequence(sequence_now));
    let read_result = if let Some(path) = cached_path {
        Ok((core::Source::Reference(path), sequence_now))
    } else {
        clipboard::read(owner, app.png, app.jpeg, c, || {
            PREP_STATE.load(Ordering::Acquire) == PREP_CANCELLED
        })
    };
    // A timed-out native read may return later. It must never save or inject
    // stale input. Cancel before crossing into the file-writing phase.
    if start.elapsed() >= READ_TIMEOUT
        && PREP_STATE
            .compare_exchange(
                PREP_READING,
                PREP_CANCELLED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    {
        notify(
            owner,
            "Clipboard preparation timed out; no input dispatched.",
        );
    }
    if PREP_STATE
        .compare_exchange(
            PREP_READING,
            PREP_READY,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err("Clipboard preparation cancelled; no input dispatched".into());
    }
    let (source, sequence) = read_result?;
    let read_ms = start.elapsed().as_secs_f64() * 1000.0;
    let (text, kind, resolve_ms, path_ms) = if matches!(source, core::Source::PlainText) {
        (None, "text", 0.0, 0.0)
    } else {
        let t = Instant::now();
        stage("file_resolve");
        let (path, kind) = core::resolve(source, c)?;
        let resolve_ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        stage("path_format");
        let text = core::format_reference(&path, c)?;
        // Retain only the path, never image bytes. A new clipboard sequence
        // invalidates the cache, and an externally removed file is recreated.
        if sequence != 0 {
            *app.cached.lock().map_err(|_| "Image cache unavailable")? =
                Some(core::CachedImage { sequence, path });
        }
        (
            Some(text),
            kind,
            resolve_ms,
            t.elapsed().as_secs_f64() * 1000.0,
        )
    };
    let t = Instant::now();
    stage("key_release");
    clipboard::wait_keys_up(app.hotkey_vk)?;
    let key_ms = t.elapsed().as_secs_f64() * 1000.0;
    if unsafe { GetForegroundWindow() } != target {
        return Err("Active window changed; paste cancelled".into());
    }
    stage("clipboard_verify");
    let t = Instant::now();
    if sequence == 0 || clipboard::sequence() != sequence {
        return Err("Clipboard changed while preparing input; paste cancelled".into());
    }
    let verify_ms = t.elapsed().as_secs_f64() * 1000.0;
    stage("final_focus");
    if unsafe { GetForegroundWindow() } != target {
        return Err("Active window changed before paste; paste cancelled".into());
    }
    let t = Instant::now();
    stage("send_input");
    let method = if let Some(text) = text {
        clipboard::send_text(&text)?;
        "unicode"
    } else {
        clipboard::send_paste(app.paste.0, app.paste.1)?;
        "native_paste"
    };
    let send_ms = t.elapsed().as_secs_f64() * 1000.0;
    if c.performance_log {
        log(dir, &format!("source={kind} method={method} read_ms={read_ms:.2} resolve_ms={resolve_ms:.2} path_ms={path_ms:.2} key_wait_ms={key_ms:.2} clipboard_write_ms=0.00 verify_ms={verify_ms:.2} send_ms={send_ms:.2} total_ms={:.2}", start.elapsed().as_secs_f64()*1000.0));
    }
    Ok(())
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    for (id, name) in [
        (OPEN_CONFIG, "Open configuration"),
        (OPEN_CACHE, "Open image folder"),
        (QUIT, "Exit"),
    ] {
        AppendMenuW(menu, MF_STRING, id, clipboard::wide(name).as_ptr());
    }
    let mut pt: POINT = zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null(),
    );
    DestroyMenu(menu);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    if cmd != 0 {
        PostMessageW(hwnd, WM_COMMAND, cmd as usize, 0);
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    match msg {
        WM_HOTKEY if wp == HOTKEY as usize && !app.is_null() => {
            if CLOSING.load(Ordering::Acquire) {
                return 0;
            }
            if BUSY.swap(true, Ordering::AcqRel) {
                if PREP_STATE.load(Ordering::Acquire) == PREP_CANCELLED {
                    notify(
                        hwnd,
                        "Clipboard provider is still blocked. Wait or exit and restart AiImgPaste.",
                    );
                }
                return 0;
            }
            let target = GetForegroundWindow();
            if target.is_null() || target == hwnd {
                BUSY.store(false, Ordering::Release);
                return 0;
            }
            let a = (&*app).clone();
            PREP_STATE.store(PREP_READING, Ordering::Release);
            *PREP_STARTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            if SetTimer(hwnd, READ_WATCHDOG, 250, None) == 0 {
                PREP_STATE.store(PREP_IDLE, Ordering::Release);
                BUSY.store(false, Ordering::Release);
                notify(hwnd, "Could not start clipboard watchdog");
                return 0;
            }
            let (owner, target) = (hwnd as usize, target as usize);
            let spawn = std::thread::Builder::new()
                .name("clipboard-worker".into())
                .spawn(move || {
                    let started = Instant::now();
                    let mut stage = "start";
                    let result = perform(owner as HWND, target as HWND, &a, &mut stage);
                    if let Err(e) = result {
                        // Display a short message; avoid logging personal filenames.
                        if a.config.performance_log {
                            log(
                                &a.dir,
                                &format!(
                                    "status=failed stage={stage} total_ms={:.2}",
                                    started.elapsed().as_secs_f64() * 1000.0
                                ),
                            );
                        }
                        if PREP_STATE.load(Ordering::Acquire) != PREP_CANCELLED {
                            notify(owner as HWND, &e.to_string());
                        }
                    }
                    PostMessageW(owner as HWND, DONE, 0, 0);
                });
            if spawn.is_err() {
                KillTimer(hwnd, READ_WATCHDOG);
                PREP_STATE.store(PREP_IDLE, Ordering::Release);
                BUSY.store(false, Ordering::Release);
                notify(hwnd, "Cannot start clipboard worker");
            }
            0
        }
        DONE => {
            KillTimer(hwnd, READ_WATCHDOG);
            PREP_STATE.store(PREP_IDLE, Ordering::Release);
            BUSY.store(false, Ordering::Release);
            if CLOSING.load(Ordering::Acquire) {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_TIMER if wp == READ_WATCHDOG => {
            if PREP_STATE.load(Ordering::Acquire) != PREP_READING {
                KillTimer(hwnd, READ_WATCHDOG);
                return 0;
            }
            let expired = PREP_STARTED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|t| t.elapsed() >= READ_TIMEOUT);
            if expired
                && PREP_STATE
                    .compare_exchange(
                        PREP_READING,
                        PREP_CANCELLED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
            {
                KillTimer(hwnd, READ_WATCHDOG);
                notify(hwnd, "Clipboard preparation timed out. Late input cancelled. If blocked, exit or restart AiImgPaste.");
                if !app.is_null() && (&*app).config.performance_log {
                    log(
                        &(&*app).dir,
                        "status=timeout stage=clipboard_read limit_ms=2000",
                    );
                }
            }
            0
        }
        TRAY => {
            if (lp as u32) == WM_RBUTTONUP || (lp as u32) == WM_LBUTTONUP {
                show_menu(hwnd);
            }
            0
        }
        WM_COMMAND if !app.is_null() => {
            let a = &*app;
            match wp & 0xffff {
                OPEN_CONFIG => {
                    let result = std::process::Command::new("notepad.exe")
                        .arg(a.dir.join("config.ini"))
                        .spawn();
                    if result.is_err() {
                        notify(hwnd, "Cannot open config.ini");
                    }
                }
                OPEN_CACHE => {
                    let result = std::process::Command::new("explorer.exe")
                        .arg(&a.config.directory)
                        .spawn();
                    if result.is_err() {
                        notify(hwnd, "Cannot open image folder");
                    }
                }
                QUIT => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            CLOSING.store(true, Ordering::Release);
            UnregisterHotKey(hwnd, HOTKEY);
            // During read-only preparation we can cancel safely. If the native
            // provider never returns, process exit releases its clipboard lock.
            // Never terminate a worker midway through a file write or input.
            let cancelled = PREP_STATE
                .compare_exchange(
                    PREP_READING,
                    PREP_CANCELLED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
                || PREP_STATE.load(Ordering::Acquire) == PREP_CANCELLED;
            if !BUSY.load(Ordering::Acquire) || cancelled {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, READ_WATCHDOG);
            UnregisterHotKey(hwnd, HOTKEY);
            if TRAY_ACTIVE.swap(false, Ordering::AcqRel) {
                Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd));
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn close_existing(class_name: &[u16], replace: bool) -> Result<()> {
    unsafe {
        let existing = FindWindowW(class_name.as_ptr(), null());
        if existing.is_null() {
            return Ok(());
        }
        if !replace {
            return Err("AiImgPaste Rust is already running. Use --replace to restart it.".into());
        }
        if PostMessageW(existing, WM_CLOSE, 0, 0) == 0 {
            return Err(
                "Cannot ask the existing AiImgPaste to exit. Close it from the tray.".into(),
            );
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while IsWindow(existing) != 0 {
            if Instant::now() >= deadline {
                return Err("The existing AiImgPaste did not exit within 5 seconds. Try again after it finishes.".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !FindWindowW(class_name.as_ptr(), null()).is_null() {
            return Err("Another AiImgPaste instance started during replacement.".into());
        }
        Ok(())
    }
}

fn run() -> Result<()> {
    let options = cli::Options::parse(std::env::args_os().skip(1))?;
    if options.help {
        unsafe {
            MessageBoxW(
                null_mut(),
                clipboard::wide(cli::HELP).as_ptr(),
                clipboard::wide("AiImgPaste").as_ptr(),
                MB_OK,
            );
        }
        return Ok(());
    }
    let class_name = clipboard::wide("AiImgPasteRust2");
    if options.exit {
        return close_existing(&class_name, true);
    }
    let dir = config_dir()?;
    let mut config = Config::load(&dir)?;
    // A stale login entry must not launch the app after the user disables it.
    if options.startup && !config.auto_start {
        return autostart::sync(false);
    }
    if options.startup && unsafe { !FindWindowW(class_name.as_ptr(), null()).is_null() } {
        return Ok(());
    }
    options.apply(&mut config);
    config.prepare()?;
    let (mods, key) = clipboard::parse_hotkey(&config.hotkey)?;
    let paste = clipboard::parse_hotkey(&config.paste_key)?;
    close_existing(&class_name, options.replace)?;
    // Cleanup only files created by this program, outside the hotkey path.
    if !config.permanent && config.retention_days != 0 {
        let cleanup = config.clone();
        let cleanup_log = dir.clone();
        std::thread::spawn(move || loop {
            match core::clean_cache(&cleanup) {
                Ok(count) if count != 0 && cleanup.performance_log => {
                    log(&cleanup_log, &format!("cache_cleanup removed={count}"))
                }
                Err(_) if cleanup.performance_log => {
                    log(&cleanup_log, "cache_cleanup status=failed")
                }
                _ => {}
            }
            std::thread::sleep(CACHE_INTERVAL);
        });
    }
    unsafe {
        if !FindWindowW(class_name.as_ptr(), null()).is_null() {
            return Err("AiImgPaste Rust is already running".into());
        }
        let instance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.lpszClassName = class_name.as_ptr();
        if RegisterClassW(&wc) == 0 {
            return Err("RegisterClassW failed".into());
        }
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err("CreateWindowExW failed".into());
        }
        let app = Box::new(App {
            config,
            dir,
            hotkey_vk: key,
            paste,
            png: RegisterClipboardFormatW(clipboard::wide("PNG").as_ptr()),
            jpeg: RegisterClipboardFormatW(clipboard::wide("JFIF").as_ptr()),
            cached: Arc::new(Mutex::new(None)),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*app as *const App) as isize);
        if RegisterHotKey(hwnd, HOTKEY, mods | MOD_NOREPEAT, key) == 0 {
            DestroyWindow(hwnd);
            return Err(
                "Cannot register hotkey. Exit the legacy AHK tool or change Hotkey in config.ini."
                    .into(),
            );
        }
        if app.config.show_tray_icon {
            if !tray_add(hwnd) {
                DestroyWindow(hwnd);
                return Err("Could not create system tray icon".into());
            }
            TRAY_ACTIVE.store(true, Ordering::Release);
        }
        if let Err(error) = autostart::sync(app.config.auto_start) {
            if app.config.performance_log {
                log(&app.dir, "autostart status=failed");
            }
            let message = format!("Cannot update login startup: {error}");
            if app.config.show_tray_icon {
                notify(hwnd, &message);
            } else {
                // Startup registration is an explicit setting; report failure
                // even when ordinary clipboard warning balloons are hidden.
                MessageBoxW(
                    hwnd,
                    clipboard::wide(message).as_ptr(),
                    clipboard::wide("AiImgPaste").as_ptr(),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
        let mut msg: MSG = zeroed();
        loop {
            let result = GetMessageW(&mut msg, null_mut(), 0, 0);
            if result <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(app);
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        unsafe {
            MessageBoxW(
                null_mut(),
                clipboard::wide(e.to_string()).as_ptr(),
                clipboard::wide("AiImgPaste").as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tray_tests {
    use super::*;

    #[test]
    fn embedded_icon_loads() {
        assert!(!load_tray_icon().is_null());
    }
}
