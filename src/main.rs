#![windows_subsystem = "windows"]
//! Piko — a native, event-driven Dynamic Island for Windows.
//!
//! One process, one window, one UI thread. Idle = blocked in `GetMessageW`
//! (0 % CPU). While a spring is moving, frames are paced by the compositor
//! clock (one frame per display refresh).

/// The product name, used everywhere: window titles, data folder, autostart value, SMB share.
pub const APP_NAME: &str = "Piko";

/// The app's former names, newest first. Only the one-time migrations read them (data folder,
/// autostart entry, Send to shortcut, iPhone share, a still-running old build), so existing
/// setups carry over.
pub const LEGACY_NAMES: [&str; 2] = ["Perch", "Islet"];

mod anim;
mod calc;
mod calendar;
mod downloads;
mod launcher;
mod menu;
mod quick;
mod conn;
mod dock;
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
mod setupwin;
mod setup;
mod share;
mod smb;
mod store;
mod sys;
mod sysmon;
mod corners;
mod edge;
mod cornerhint;
mod menubar;
mod mbpanel;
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
    APP.try_with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f))).ok().flatten()
}

pub fn defer(d: Deferred) {
    DEFERRED.with(|q| q.borrow_mut().push(d));
}

pub fn defer_drag(path: String) {
    defer(Deferred::Drag(path));
}

fn run_deferred(hwnd: HWND) {
    // A nested message (a modal loop or COM call inside `handle`) must not run them: the app is
    // still borrowed, so Settings would open as a window without its state (blank). Try again
    // once the outer message is done.
    if APP.with(|c| c.try_borrow_mut().is_err()) {
        if DEFERRED.with(|q| !q.borrow().is_empty()) {
            sys::post_raw(WM_NULL, 0, 0);
        }
        return;
    }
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
    // One "Send to" per phone: LocalSend ids 100+, paired Android (Piko Companion) 200+, Quick Share picker 300.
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

fn show_menu(hwnd: HWND, s: [bool; 10]) -> u32 {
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
            Entry::check(15, "Menu bar", s[9]),
            Entry::check(14, "Show the notch", s[8]),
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
    // The thread is ending (COM pumps a last message while it tears down): the app is gone.
    if APP.try_with(|_| ()).is_err() {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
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
            // Piko's notification-area icon: left click opens Settings, right click the menu.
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
            with_app(dock::sync); // the dock's shell hook and the taskbar choice go with it
            return LRESULT(0);
        }
        // Sign-out / restart / shut down: save and leave at once, so Windows never waits on us.
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION if wp.0 != 0 => {
            with_app(|a| a.store.save());
            sys::set_native_osd_hidden(false);
            sys::set_tray_icon(hwnd, false);
            with_app(|a| dock::taskbar::release(&a.store.dock));
            dock::flight::release_all(); // the genie's windows get their own animations back
            with_app(menubar::release); // its strip goes back to the windows
            std::process::exit(0);
        }
        WM_DESTROY => {
            sys::set_tray_icon(hwnd, false);
            with_app(|a| a.store.save());
            sys::set_native_osd_hidden(false);
            with_app(|a| dock::taskbar::release(&a.store.dock));
            dock::flight::release_all(); // the genie's windows get their own animations back
            corners::stop();
            with_app(menubar::release);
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
        let class = w!("PikoNotch");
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
        let hwnd = CreateWindowExW(ex, class, w!("Piko"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None)?;
        sys::HWND_RAW.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        Ok(hwnd)
    }
}

thread_local! {
    /// When the user last pointed at or typed into a window of Piko's.
    static USED: std::cell::Cell<std::time::Instant> = std::cell::Cell::new(std::time::Instant::now());
}

/// Input for one of Piko's windows: Piko is in use.
fn note_use(msg: &MSG) {
    if (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&msg.message) || (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) || msg.message == WM_NCMOUSEMOVE {
        USED.set(std::time::Instant::now());
    }
}

fn pump(msg: &mut MSG) -> bool {
    unsafe {
        while PeekMessageW(msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            note_use(msg);
            let _ = TranslateMessage(msg);
            DispatchMessageW(msg);
        }
    }
    true
}

/// Unused this long (no pointer or key on its windows), Piko gives back the memory it isn't
/// using. Not "nothing drawn": the clock and the face's blinks draw now and then.
const TRIM_AFTER: std::time::Duration = std::time::Duration::from_secs(45);

/// Hands memory Piko isn't using back to Windows: the heap's free blocks, and the pages not
/// touched since (Windows keeps them on its standby list, so the next use takes them back
/// cheaply instead of reading them in again).
fn trim() {
    use windows::Win32::System::Memory::{GetProcessHeap, HeapCompact, HEAP_FLAGS};
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

fn run() {
    let mut msg = MSG::default();
    // When memory was last given back (once per stretch of not being used).
    let mut trimmed: Option<std::time::Instant> = None;
    loop {
        let animating = with_app(|a| a.needs_frame()).unwrap_or(false);
        let used = USED.get();
        if !animating && used.elapsed() >= TRIM_AFTER && trimmed.is_none_or(|t| t < used) {
            trim(); // timers wake this loop every few seconds, so it runs soon after the mark
            trimmed = Some(std::time::Instant::now());
        }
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
                note_use(&msg);
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn main() {
    // The watchdog started by a running Piko (see `dock::guard`).
    if let Some(pid) = dock::guard_arg() {
        dock::guard(pid);
        return;
    }
    // Install / uninstall / update steps, and the first run from a download.
    if setup::early() {
        return;
    }
    unsafe {
        let _single = CreateMutexW(None, true, w!("Local\\PikoNotch.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Explorer's "Send to → Quick Share (Piko)": hand the files to the running Piko.
            let files = send_args();
            if !files.is_empty() {
                if let Ok(h) = windows::Win32::UI::WindowsAndMessaging::FindWindowW(w!("PikoNotch"), None) {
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
    sys::migrate_legacy_name();
    // A build with a new icon in a place an older one ran from: drop the shell's cached icon.
    if let Ok(exe) = std::env::current_exe() {
        sys::refresh_shell_icon(&exe);
    }
    dock::spawn_guard();
    // A crash leaves one line in %APPDATA%\\Piko\\crash.log (never sent anywhere).
    // Safe Mode: three crashes within a minute, or Shift held while Piko starts.
    let crashes = store::data_dir().and_then(|d| std::fs::read_to_string(d.join("crash.log")).ok()).unwrap_or_default();
    let shift = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x10) } < 0;
    dock::set_safe(shift || dock::crash_loop(&crashes, store::now_ms() as u64));
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = store::data_dir() {
            use std::io::Write;
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join("crash.log");
            if std::fs::metadata(&path).map_or(0, |m| m.len()) > 64 * 1024 {
                let _ = std::fs::remove_file(&path); // keep it small
            }
            dock::taskbar::emergency_restore(); // a crash never leaves the taskbar hidden
            dock::flight::release_all();
            menubar::emergency_release();
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
                let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
                let _ = writeln!(f, "{} v{} {at} {}", store::now_ms(), env!("CARGO_PKG_VERSION"), what.chars().take(200).collect::<String>());
            }
        }
        default_hook(info);
    }));
    // Windows Update restarts reopen Piko (and a crash or hang after a minute of running).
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
    // restart Piko through RegisterApplicationRestart.
    APP.with(|c| std::mem::forget(c.borrow_mut().take()));
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A nested message (SetWindowPos inside `handle` sends one) used to run the queue while the
    /// app was borrowed: Settings opened as a blank window from the notch's Settings buttons.
    #[test]
    fn deferred_jobs_wait_until_the_app_is_free() {
        APP.with(|c| {
            let _outer = c.borrow_mut();
            defer(Deferred::OpenSettingsAt(settings::SEC_PHONE));
            run_deferred(HWND::default());
            assert_eq!(DEFERRED.with(|q| q.borrow().len()), 1, "kept for later");
        });
        DEFERRED.with(|q| q.borrow_mut().clear());
    }

    /// Notch → Share → LocalSend → Settings: the button's deferred job opens Settings on Phone &
    /// sharing, and its first frame draws that page's controls (not a blank window).
    #[test]
    #[ignore = "needs an interactive desktop and a GPU device (not on CI)"]
    fn native_the_notch_opens_settings_on_the_page_it_names() {
        unsafe {
            let _ = OleInitialize(None);
        }
        let hwnd = create_window().expect("window");
        APP.with(|c| *c.borrow_mut() = Some(app::App::new(hwnd).expect("app")));
        defer(Deferred::OpenSettingsAt(settings::SEC_PHONE));
        run_deferred(hwnd);
        let (page, hits) = with_app_pub(|a| {
            settings::frame(a, 0.016);
            a.settings_win.as_ref().map(|s| (s.page, s.hits.clone()))
        })
        .flatten()
        .expect("Settings is open and stored");
        assert_eq!(page, settings::SEC_PHONE);
        assert!(hits.iter().any(|(_, act)| *act == settings::SAct::Toggle(settings::Key::LsEnabled)), "LocalSend's switch is drawn");
        // Again while it's open (on another page): it switches, still one window.
        with_app_pub(|a| a.settings_win.as_mut().unwrap().page = settings::SEC_HOME);
        defer(Deferred::OpenSettingsAt(settings::SEC_PHONE));
        run_deferred(hwnd);
        assert_eq!(with_app_pub(|a| a.settings_win.as_ref().map(|s| s.page)).flatten(), Some(settings::SEC_PHONE));
        // Every page draws something, and Settings stays open throughout.
        for page in 0..20u8 {
            defer(Deferred::OpenSettingsAt(page));
            run_deferred(hwnd);
            let drawn = with_app_pub(|a| {
                settings::frame(a, 0.016);
                a.settings_win.as_ref().map(|s| (s.page, s.hits.len()))
            })
            .flatten();
            assert!(drawn.is_some_and(|(p, n)| p == page && n > 20), "page {page}: {drawn:?}");
        }
        defer(Deferred::OpenSettingsAt(settings::SEC_ABOUT));
        run_deferred(hwnd);
        let about = with_app_pub(|a| {
            settings::frame(a, 0.016);
            a.settings_win.as_ref().map(|s| s.hits.iter().any(|(_, h)| *h == settings::SAct::Button(settings::Key::UpdateCheck)))
        })
        .flatten();
        assert_eq!(about, Some(true), "About has the update button");
        let win = with_app_pub(|a| a.settings_win.take().map(|s| s.hwnd)).flatten();
        unsafe {
            if let Some(w) = win {
                let _ = DestroyWindow(w);
            }
            let _ = DestroyWindow(hwnd);
        }
        APP.with(|c| *c.borrow_mut() = None);
    }
}
