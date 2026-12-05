#![windows_subsystem = "windows"]
//! Islet — a native, event-driven Dynamic Island for Windows.
//!
//! One process, one window, one UI thread. Idle = blocked in `GetMessageW`
//! (0 % CPU). While a spring is moving, frames are paced by the compositor
//! clock (one frame per display refresh).

/// The product name people see. Internal ids (data folder, window classes, autostart value,
/// SMB share, exe) keep the original `Islet` so existing setups and data carry over.
pub const APP_NAME: &str = "Perch";

mod anim;
mod calc;
mod calendar;
mod downloads;
mod launcher;
mod menu;
mod quick;
mod conn;
mod tray;
mod kdeconnect;
mod face;
mod app;
mod ask;
mod gfx;
mod localsend;
mod lyrics;
mod media;
mod notify;
mod ocr;
mod quickshare;
mod runner;
mod settings;
mod share;
mod smb;
mod store;
mod sys;
mod sysmon;
mod theme;
mod ui;

use std::cell::RefCell;

use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    static APP: RefCell<Option<app::App>> = const { RefCell::new(None) };
    static DEFERRED: RefCell<Vec<Deferred>> = const { RefCell::new(Vec::new()) };
}

/// Work that must run while the app is *not* borrowed (modal loops, window creation).
pub enum Deferred {
    Drag(String),
    DragText(String),
    OpenSettings,
    OpenSettingsAt(u8),
    /// The Open dialog for files to send (modal).
    PickFiles,
}

/// Run `f` against the app unless it is already borrowed (re-entrant message
/// during a synchronous Win32 call) — then the message falls back to DefWindowProc.
fn with_app<R>(f: impl FnOnce(&mut app::App) -> R) -> Option<R> {
    APP.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

pub fn defer(d: Deferred) {
    DEFERRED.with(|q| q.borrow_mut().push(d));
}

pub fn defer_drag(path: String) {
    defer(Deferred::Drag(path));
}

fn run_deferred(hwnd: HWND) {
    let jobs = DEFERRED.with(|q| std::mem::take(&mut *q.borrow_mut()));
    for j in jobs {
        match j {
            Deferred::Drag(p) => sys::drag_out(hwnd, &p),
            Deferred::DragText(t) => sys::drag_text(hwnd, &t),
            Deferred::OpenSettings => settings::open(),
            Deferred::OpenSettingsAt(s) => settings::open_at(s),
            Deferred::PickFiles => sys::pick_files(hwnd),
        }
    }
}

/// Settings window access for its own wndproc (same thread, same app state).
pub fn with_app_pub<R>(f: impl FnOnce(&mut app::App) -> R) -> Option<R> {
    with_app(f)
}

/// Paths after `--send` (Explorer's Send to appends the selected files).
fn send_args() -> Vec<String> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--send") {
        return Vec::new();
    }
    args.filter(|p| std::path::Path::new(p).exists()).collect()
}

/// Right-click menu for a shelf file or clipboard item: send to a phone, copy, convert, …
fn show_item_menu(hwnd: HWND, t: &app::Target) -> u32 {
    use menu::Entry;
    let mut e = Vec::new();
    if t.clip.is_some() {
        e.push(Entry::item(5, "Copy"));
    }
    // One "Send to" per phone: LocalSend ids 100+, paired Android (Islet Companion) 200+, Quick Share picker 300.
    if !t.sharing {
        e.push(Entry::note("Send to phone: turn it on in Settings → Phone"));
    } else if t.phones.is_empty() && t.androids.is_empty() && !t.quick_share {
        e.push(Entry::note("Send to phone: open the phone app…"));
    }
    if t.quick_share {
        e.push(Entry::item(300, "Send with Quick Share…"));
    }
    for (i, p) in t.phones.iter().enumerate() {
        e.push(Entry::item(100 + i as u32, format!("Send to {p}")));
    }
    for (i, p) in t.androids.iter().enumerate() {
        e.push(Entry::item(200 + i as u32, format!("Send to {p}")));
    }
    if t.shelf.is_some() {
        e.push(Entry::Sep);
        if t.image {
            e.push(Entry::item(1, "Convert to PNG"));
            e.push(Entry::item(2, "Convert to JPEG"));
        }
        if t.iphone {
            e.push(Entry::item(6, "Put in iPhone folder"));
        }
        e.push(Entry::item(3, "Show in folder"));
        e.push(Entry::item(4, "Remove from shelf"));
    }
    menu::show(hwnd, e)
}

fn show_menu(hwnd: HWND, s: [bool; 8]) -> u32 {
    use menu::Entry;
    menu::show(
        hwnd,
        vec![
            Entry::check(1, "Synced lyrics", s[0]),
            Entry::check(2, "Clipboard history", s[1]),
            Entry::check(3, "Volume, battery & device peeks", s[2]),
            Entry::check(6, "Frosted glass", s[4]),
            Entry::check(7, "Animated waveform", s[5]),
            Entry::check(4, "Start with Windows", s[3]),
            Entry::check(12, "Resting companion", s[6]),
            Entry::check(13, "Minimal notch", s[7]),
            Entry::Sep,
            Entry::item(10, "Ask…\tCtrl+Alt+Space"),
            Entry::item(11, format!("About {APP_NAME}")),
            Entry::item(8, "Settings…"),
            Entry::item(5, "Open data folder"),
            Entry::Sep,
            Entry::item(9, format!("Quit {APP_NAME}")),
        ],
    )
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_RBUTTONUP => {
            // A tray icon in the notch: its app's own menu, like right-clicking it in the tray,
            // opened just below the notch (left click opens the app).
            if let Some(Some((name, exe, mut anchor))) = with_app(|a| a.tray_at(lp)) {
                if windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut anchor).as_bool() {
                    tray::activate(name, exe, anchor, true);
                }
                return LRESULT(0);
            }
            // Right-click a shelf file: its own menu (convert, show in folder, remove).
            if let Some(Some(t)) = with_app(|a| a.rclick_target(lp)) {
                let cmd = show_item_menu(hwnd, &t);
                with_app(|a| a.item_cmd(&t, cmd));
                return LRESULT(0);
            }
            if let Some(state) = with_app(|a| a.menu_state()) {
                let cmd = show_menu(hwnd, state);
                if cmd == 8 {
                    settings::open();
                } else if cmd == 11 {
                    settings::open_at(settings::SEC_ABOUT); // About
                } else if cmd == 10 {
                    with_app(|a| a.open_ask());
                } else {
                    with_app(|a| a.menu(cmd));
                }
            }
            return LRESULT(0);
        }
        sys::WM_APP_TRAYICON => {
            // Islet's notification-area icon: left click opens Settings, right click the menu.
            match (lp.0 & 0xffff) as u32 {
                WM_LBUTTONUP => settings::open(),
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    if let Some(state) = with_app(|a| a.menu_state()) {
                        match show_menu(hwnd, state) {
                            8 => settings::open(),
                            11 => settings::open_at(settings::SEC_ABOUT),
                            10 => {
                                with_app(|a| a.open_ask());
                            }
                            0 => {}
                            cmd => {
                                with_app(|a| a.menu(cmd));
                            }
                        }
                    }
                }
                _ => {}
            }
            return LRESULT(0);
        }
        m if m == sys::taskbar_created() => {
            let on = with_app(|a| a.store.settings.tray_icon).unwrap_or(true);
            sys::set_tray_icon(hwnd, on); // Explorer restarted
            return LRESULT(0);
        }
        // Sign-out / restart / shut down: save and leave at once, so Windows never waits on us.
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION if wp.0 != 0 => {
            with_app(|a| a.store.save());
            sys::set_native_osd_hidden(false);
            sys::set_tray_icon(hwnd, false);
            std::process::exit(0);
        }
        WM_DESTROY => {
            sys::set_tray_icon(hwnd, false);
            with_app(|a| a.store.save());
            sys::set_native_osd_hidden(false);
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    let t0 = std::time::Instant::now();
    let r = with_app(|a| a.handle(msg, wp, lp)).flatten();
    app::trace_slow(msg, wp.0, t0.elapsed().as_secs_f32());
    run_deferred(hwnd);
    match r {
        Some(r) => r,
        None => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

pub(crate) fn create_window() -> Result<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("IsletNotch");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: sys::app_icon().unwrap_or_default(),
            hIconSm: sys::app_icon().unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(ex, class, w!("Islet"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None)?;
        sys::HWND_RAW.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        Ok(hwnd)
    }
}

fn pump(msg: &mut MSG) -> bool {
    unsafe {
        while PeekMessageW(msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(msg);
            DispatchMessageW(msg);
        }
    }
    true
}

fn run() {
    let mut msg = MSG::default();
    loop {
        let animating = with_app(|a| a.needs_frame()).unwrap_or(false);
        if animating {
            with_app(|a| a.frame());
            // Pumping lets the visual layer commit this frame; then sleep to the next one.
            if !pump(&mut msg) {
                return;
            }
            gfx::wait_vblank();
            if !pump(&mut msg) {
                return;
            }
        } else {
            unsafe {
                if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn main() {
    unsafe {
        let _single = CreateMutexW(None, true, w!("Local\\IsletNotch.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Explorer's "Send to → Quick Share (Islet)": hand the files to the running Islet.
            let files = send_args();
            if !files.is_empty() {
                if let Ok(h) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("IsletNotch"), None) {
                    let data: Vec<u16> = files.join("\n").encode_utf16().collect();
                    let cds = windows::Win32::System::DataExchange::COPYDATASTRUCT { dwData: app::COPYDATA_SEND, cbData: (data.len() * 2) as u32, lpData: data.as_ptr() as *mut _ };
                    let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(h, windows::Win32::UI::WindowsAndMessaging::WM_COPYDATA, None, Some(LPARAM(&cds as *const _ as isize)));
                }
            }
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None); // STA: COM + OLE drag & drop
    }
    // A crash leaves one line in %APPDATA%\\Islet\\crash.log (never sent anywhere).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("Islet")) {
            use std::io::Write;
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("crash.log");
            if std::fs::metadata(&path).map_or(0, |m| m.len()) > 64 * 1024 {
                let _ = std::fs::remove_file(&path); // keep it small
            }
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
                let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
                let _ = writeln!(f, "{} v{} {at} {}", store::now_ms(), env!("CARGO_PKG_VERSION"), what.chars().take(200).collect::<String>());
            }
        }
        default_hook(info);
    }));
    // Windows Update restarts reopen Islet (and a crash or hang after a minute of running).
    unsafe {
        let _ = windows::Win32::System::Recovery::RegisterApplicationRestart(None, windows::Win32::System::Recovery::REGISTER_APPLICATION_RESTART_FLAGS(0));
    }
    let Ok(hwnd) = create_window() else { return };
    match app::App::new(hwnd) {
        Ok(a) => APP.with(|c| *c.borrow_mut() = Some(a)),
        Err(e) => {
            let text = windows::core::HSTRING::from(format!("{APP_NAME} could not start the graphics device.\n\n{e}"));
            unsafe { MessageBoxW(None, &text, &windows::core::HSTRING::from(APP_NAME), MB_ICONERROR) };
            return;
        }
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    with_app(|a| a.start());
    let files = send_args();
    if !files.is_empty() {
        with_app(|a| a.send_files(files)); // started by "Send to": open the picker once running
    }
    run();
    // State was saved in WM_DESTROY. Leave without tearing down COM, D3D and the worker threads
    // (as WM_ENDSESSION does): dropping them on the way out faulted (0x87A) and made Windows
    // restart Islet through RegisterApplicationRestart.
    APP.with(|c| std::mem::forget(c.borrow_mut().take()));
    std::process::exit(0);
}
