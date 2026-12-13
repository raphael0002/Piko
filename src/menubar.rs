//! Menu bar: a bar along the top of the screen, the height of the closed notch so the two read as
//! one piece. Left: Start and the name of the app in front (its menu: show in Explorer, minimize,
//! close, quit). Right, from the edge in: the clock, Control Center, battery, volume, network,
//! the keyboard language and search; whatever doesn't fit beside the notch is left out, least
//! important first.
//!
//! Event-driven: what it shows comes from what Piko already watches (volume, network, battery,
//! the keyboard layout) and a foreground hook; one timer ticks on the minute for the clock.
//!
//! Hiding: "Never" reserves its strip like the taskbar does; "Smart" reserves nothing and steps
//! aside while a maximized window is in front on its display; "Always" stays out of the way. Every
//! mode steps aside for full-screen games and video. A hidden bar keeps no window on screen at all
//! (a strip at the top would take the clicks meant for maximized windows' close buttons and
//! browser tabs): resting the pointer at the top edge brings it back, full screen too (`edge`).

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_A, VK_N, VK_S, VK_SPACE};
use windows::Win32::UI::Shell::{SHAppBarMessage, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABN_FULLSCREENAPP, ABN_POSCHANGED, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::Spring;
use crate::app::App;
use crate::edge::{app_windows, class_of, Tuck};
use crate::gfx::{hex, Align, Gfx, Rgba, MEDIUM, SEMIBOLD};
use crate::store::MenuBarCfg;
use crate::theme::ic;

/// The window in front changed, moved or was maximized (from the foreground hooks).
const WM_MB_FRONT: u32 = WM_APP + 121;
/// The shell's notifications for a bar that reserves its strip.
const WM_MB_APPBAR: u32 = WM_APP + 122;
/// Tray icons looked up (`Box<Vec<tray::TrayIcon>>`).
const WM_MB_TRAY: u32 = WM_APP + 123;
/// Tray icons are looked up again at most this often.
const TRAY_TTL: std::time::Duration = std::time::Duration::from_secs(3);
const T_CLOCK: usize = 1;
/// Looks at what is in front again once a minimize or a close has settled.
const T_FRONT: usize = 3;
const FRONT_SETTLE_MS: u32 = 450;
/// An app was ended from the tray: look at the tray again once its icon has gone.
const T_TRAY_AGAIN: usize = 2;
/// The closed notch's height: the bar and the notch line up.
const HEIGHT: f32 = crate::app::BAR_H;
const EDGE_PAD: f32 = 8.0;
/// How far below a bar that hides the pointer still counts as on it.
const KEEP: f32 = 6.0;
/// Space kept clear on each side of the notch.
const NOTCH_GAP: f32 = 14.0;

/// What can be on the bar, in the order the right side is filled from the screen edge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Start,
    App,
    Clock,
    Control,
    Battery,
    Volume,
    Network,
    Language,
    Search,
    /// The running apps' notification-area icons, behind one button (a dropdown).
    Tray,
    Bluetooth,
    /// The bell: the notifications panel.
    Notes,
    /// What's playing (while the notch is off): its panel.
    Music,
    /// Dots while an app uses the microphone or the camera.
    Privacy,
    /// CPU and memory: Task Manager.
    Monitor,
    /// Light and dark mode: a click switches.
    Theme,
    TaskView,
}

/// One notification-area icon on the bar: its tooltip, its program and its picture.
struct TrayIcon {
    name: String,
    exe: String,
    img: TrayImg,
}

/// A tray app's picture, shared (not copied) with the panel that draws it every frame.
pub type TrayImg = Option<std::rc::Rc<(u32, u32, Vec<u8>)>>;

/// What a menu is about: an item, or the bar itself.
type Job = (HWND, Option<Item>, POINT);

pub struct Bars {
    wins: Vec<Bar>,
    /// The app in front: its window and name (Piko's own windows and the shell's don't count).
    front: (isize, String),
    fg_hook: Option<HWINEVENTHOOK>,
    move_hook: Option<(Vec<HWINEVENTHOOK>, u32)>,
    /// What was last drawn (see `signature`).
    sig: u64,
    /// A menu to show once the App is no longer borrowed.
    job: Option<Job>,
    tray: Vec<TrayIcon>,
    /// When the tray icons were last looked up (a lookup runs off the UI thread).
    tray_at: Option<Instant>,
    /// The clock's text (it changes on the minute, see `T_CLOCK`).
    clock: String,
    /// More than one keyboard layout installed.
    layouts: bool,
}

struct Bar {
    hwnd: HWND,
    gfx: Gfx,
    mon: HMONITOR,
    scale: f32,
    /// Width in DIPs.
    w: f32,
    /// The notch is on this display.
    notch: bool,
    /// 1 shown, 0 tucked away above the screen.
    reveal: Spring,
    tuck: Tuck,
    /// A full-screen app is in front on this display.
    fullscreen: bool,
    /// Smart: a maximized window is in front on this display.
    covered: bool,
    /// Reserving its strip as an app bar.
    appbar: bool,
    shown: bool,
    tracking: bool,
    hot: Option<Item>,
    pressed: Option<Item>,
    /// Its menu is open: it stays lit.
    open: Option<Item>,
    hits: Vec<(Item, [f32; 4])>,
    dirty: bool,
    last: Instant,
}

/// Bars registered as app bars, for the panic hook (their strips must not outlive Piko).
static APPBARS: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// Where the foreground hooks post to (the first bar).
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// The notch's window: bars go right under it.
static NOTCH: AtomicIsize = AtomicIsize::new(0);
/// A front-window message is waiting: moves while dragging don't flood the queue.
static FRONT_POSTED: AtomicBool = AtomicBool::new(false);

// ---------------- life ----------------

/// Creates, places or removes the bars for the settings and displays.
pub fn sync(a: &mut App) {
    let cfg = a.store.menubar.clone();
    if !cfg.on {
        release(a);
        return;
    }
    let mons: Vec<HMONITOR> = if cfg.displays == 1 { crate::sys::monitors() } else { vec![a.mon] };
    let bars = a.menubar.get_or_insert_with(|| Bars { wins: Vec::new(), front: (0, String::new()), fg_hook: None, move_hook: None, sig: 0, job: None, tray: Vec::new(), tray_at: None, clock: String::new(), layouts: false });
    bars.clock = clock_text(cfg.clock);
    bars.layouts = crate::sys::layout_count() > 1;
    // Displays that went away lose their bar; new ones get one.
    let gone: Vec<usize> = (0..bars.wins.len()).filter(|i| !mons.contains(&bars.wins[*i].mon)).collect();
    for i in gone.into_iter().rev() {
        drop_bar(bars.wins.remove(i));
    }
    for m in &mons {
        if !bars.wins.iter().any(|b| b.mon == *m) {
            if let Some(b) = create(*m) {
                bars.wins.push(b);
            }
        }
    }
    if bars.wins.is_empty() {
        a.menubar = None;
        return;
    }
    TARGET.store(bars.wins[0].hwnd.0 as isize, Ordering::Relaxed);
    NOTCH.store(a.hwnd.0 as isize, Ordering::Relaxed);
    if bars.fg_hook.is_none() {
        bars.fg_hook = hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0, 0);
    }
    let notch_mon = a.mon;
    let notch_on = a.store.settings.notch;
    let anim = a.anim_ok;
    for b in &mut bars.wins {
        b.notch = b.mon == notch_mon && notch_on;
        look(b);
        place(b, &cfg, notch_mon);
        settle(b, &cfg, anim);
        b.dirty = true;
    }
    bars.sig = 0;
    bars.tray_at = None;
    unsafe { SetTimer(Some(a.hwnd), crate::app::T_COVER, crate::app::COVER_MS, None) };
    front_changed(a);
    arm_clock(a);
}

/// Looks the tray icons up again, off the UI thread, unless that was done a moment ago.
fn scan_tray(bars: &mut Bars, cfg: &MenuBarCfg) {
    if !cfg.tray {
        bars.tray.clear();
        return;
    }
    if bars.tray_at.is_some_and(|t| t.elapsed() < TRAY_TTL) {
        return;
    }
    bars.tray_at = Some(Instant::now());
    let Some(to) = bars.wins.first().map(|b| b.hwnd.0 as isize) else { return };
    std::thread::spawn(move || {
        crate::sys::com_mta();
        let list = Box::into_raw(Box::new(crate::tray::running_icons()));
        let sent = unsafe { PostMessageW(Some(HWND(to as *mut _)), WM_MB_TRAY, WPARAM(0), LPARAM(list as isize)) };
        if sent.is_err() {
            drop(unsafe { Box::from_raw(list) }); // the bar went away meanwhile
        }
    });
}

/// Every bar goes and gives back its strip (quitting, or the bar turned off).
pub fn release(a: &mut App) {
    if let Some(mut bars) = a.menubar.take() {
        for b in bars.wins.drain(..) {
            drop_bar(b);
        }
        for h in bars.fg_hook.take().into_iter().chain(bars.move_hook.take().map(|m| m.0).unwrap_or_default()) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        TARGET.store(0, Ordering::Relaxed);
    }
}

/// From the panic hook: the reserved strips go even if the App can't be reached.
pub fn emergency_release() {
    let list = APPBARS.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
    for h in list {
        let mut abd = appbar_data(HWND(h as *mut _));
        unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
    }
}

fn drop_bar(b: Bar) {
    unreserve(&b);
    crate::edge::watch(b.hwnd, None);
    unsafe {
        let _ = DestroyWindow(b.hwnd);
    }
}

fn create(mon: HMONITOR) -> Option<Bar> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("PikoMenuBar");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc); // harmless if already registered
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = CreateWindowExW(ex, class, &HSTRING::from(format!("{} Menu Bar", crate::APP_NAME)), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None).ok()?;
        let Ok(gfx) = Gfx::new(hwnd, 1, 1) else {
            let _ = DestroyWindow(hwnd);
            return None;
        };
        Some(Bar {
            hwnd,
            gfx,
            mon,
            scale: 1.0,
            w: 1.0,
            notch: false,
            reveal: Spring::new(0.0, 0.002),
            tuck: Tuck::default(),
            fullscreen: false,
            covered: false,
            appbar: false,
            shown: false,
            tracking: false,
            hot: None,
            pressed: None,
            open: None,
            hits: Vec::new(),
            dirty: true,
            last: Instant::now(),
        })
    }
}

fn monitor_rect(mon: HMONITOR) -> Option<RECT> {
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool().then_some(mi.rcMonitor)
}

/// Sizes the bar to its display and reserves (or frees) its strip.
fn place(b: &mut Bar, cfg: &MenuBarCfg, _notch_mon: HMONITOR) {
    let Some(m) = monitor_rect(b.mon) else { return };
    b.scale = crate::app::monitor_scale(b.mon);
    let h = (HEIGHT * b.scale).round() as i32;
    let mut r = RECT { left: m.left, top: m.top, right: m.right, bottom: m.top + h };
    if cfg.hide == 0 && !b.fullscreen {
        r = reserve(b, r);
    } else {
        unreserve(b);
        b.appbar = false;
    }
    unsafe {
        let _ = SetWindowPos(b.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOZORDER);
    }
    let _ = b.gfx.resize((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32);
    b.w = (r.right - r.left) as f32 / b.scale;
    b.dirty = true;
}

fn appbar_data(h: HWND) -> APPBARDATA {
    APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: h, uCallbackMessage: WM_MB_APPBAR, uEdge: ABE_TOP, ..Default::default() }
}

/// Registers the bar as an app bar along the top and returns the strip the shell gives it:
/// maximized windows then start under it, as they do above the taskbar.
fn reserve(b: &mut Bar, want: RECT) -> RECT {
    let mut abd = appbar_data(b.hwnd);
    unsafe {
        if !b.appbar {
            if SHAppBarMessage(ABM_NEW, &mut abd) == 0 {
                return want;
            }
            b.appbar = true;
            if let Ok(mut v) = APPBARS.lock() {
                v.push(b.hwnd.0 as isize);
            }
        }
        let h = want.bottom - want.top;
        abd.rc = want;
        SHAppBarMessage(ABM_QUERYPOS, &mut abd);
        abd.rc.bottom = abd.rc.top + h;
        SHAppBarMessage(ABM_SETPOS, &mut abd);
    }
    abd.rc
}

fn unreserve(b: &Bar) {
    if !b.appbar {
        return;
    }
    let mut abd = appbar_data(b.hwnd);
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut abd) };
    if let Ok(mut v) = APPBARS.lock() {
        v.retain(|h| *h != b.hwnd.0 as isize);
    }
}

/// What covers the bar's display now; `true` if an app went into or out of full screen.
fn look(b: &mut Bar) -> bool {
    let c = crate::edge::cover(b.mon);
    b.covered = covers(c.front);
    std::mem::replace(&mut b.fullscreen, c.full) != c.full
}

/// Shows or hides the bar to match its display, the settings and the pointer. Safe to call any
/// time: it only acts on a difference.
fn settle(b: &mut Bar, cfg: &MenuBarCfg, anim: bool) {
    // Full screen (a video, a presentation) keeps the whole display, in every mode.
    let hides = b.fullscreen || cfg.hide == 2 || (cfg.hide == 1 && b.covered);
    let in_use = b.reveal.target > 0.5 && (crate::menu::is_open() || crate::mbpanel::is_open() || crate::tray::menu_active());
    let out = b.tuck.out(hides, in_use, b.tracking);
    reveal(b, out, anim);
    let zone = monitor_rect(b.mon).filter(|_| hides).map(|m| {
        let keep = RECT { bottom: m.top + ((HEIGHT + KEEP) * b.scale).round() as i32, ..m };
        crate::edge::Zone { side: crate::edge::Side::Top, screen: m, keep, wait_ms: crate::edge::WAIT_MS, out, full: b.fullscreen }
    });
    crate::edge::watch(b.hwnd, zone);
}

fn reveal(b: &mut Bar, show: bool, anim: bool) {
    let t = if show { 1.0 } else { 0.0 };
    if (b.reveal.target - t).abs() < 0.01 && (b.shown || !show) {
        return;
    }
    if show && !b.shown {
        b.shown = true;
        // Right under the notch (both always on top): over every app, never over the notch. A
        // hidden notch may have sunk under a topmost app: then over everything.
        let notch = HWND(NOTCH.load(Ordering::Relaxed) as *mut _);
        unsafe {
            let after = if !notch.is_invalid() && IsWindowVisible(notch).as_bool() { notch } else { HWND_TOPMOST };
            let _ = SetWindowPos(b.hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }
    if anim {
        b.reveal.to(t, crate::anim::REVEAL);
    } else {
        b.reveal.snap(t);
    }
    b.dirty = true;
}

/// Ticks on the next minute.
fn arm_clock(a: &App) {
    let Some(b) = a.menubar.as_ref().and_then(|m| m.wins.first()) else { return };
    let now = crate::store::local_at(crate::store::now_ms());
    let ms = (60 - now.second as u32) * 1000 + 30;
    unsafe {
        SetTimer(Some(b.hwnd), T_CLOCK, ms, None);
    }
}

// ---------------- the window in front ----------------

fn hook(first: u32, last: u32, pid: u32, tid: u32) -> Option<HWINEVENTHOOK> {
    let h = unsafe { SetWinEventHook(first, last, None, Some(on_event), pid, tid, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
    (!h.is_invalid()).then_some(h)
}

/// The app window the bar watches (moves, minimizes, hides, closes): the one in front.
static WATCH: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    // From the front app's thread: only its window itself counts (not the caret, the pointer, a
    // control, a tooltip).
    if event != EVENT_SYSTEM_FOREGROUND && (obj != OBJID_WINDOW.0 || h.0 as isize != WATCH.load(Ordering::Relaxed)) {
        return;
    }
    let t = TARGET.load(Ordering::Relaxed);
    if t == 0 {
        return;
    }
    // A minimize starts before the window is minimized, and what comes forward after it may be
    // Piko's own (the close fade's copy) or nothing, which say nothing: looked at again after.
    if matches!(event, EVENT_SYSTEM_MINIMIZESTART | EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY) {
        unsafe { SetTimer(Some(HWND(t as *mut _)), T_FRONT, FRONT_SETTLE_MS, None) };
    }
    if !FRONT_POSTED.swap(true, Ordering::Relaxed) {
        unsafe {
            let _ = PostMessageW(Some(HWND(t as *mut _)), WM_MB_FRONT, WPARAM(0), LPARAM(0));
        }
    }
}

/// The app in front, the displays it fills, and the hook on its moves (only its thread's events:
/// a global location hook would wake Piko on every pointer move).
fn front_changed(a: &mut App) {
    FRONT_POSTED.store(false, Ordering::Relaxed);
    let fg = unsafe { GetForegroundWindow() };
    let names = &a.apps;
    let cfg = a.store.menubar.clone();
    let Some(bars) = a.menubar.as_mut() else { return };
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    // Piko's own window in front (the close fade's copy) or none: the last app's hook stays.
    if tid != 0 && pid != std::process::id() && bars.move_hook.as_ref().is_none_or(|m| m.1 != tid) {
        for h in bars.move_hook.take().map(|m| m.0).unwrap_or_default() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        // Minimized, closed, shown, hidden, moved: everything that changes what it covers. Three
        // narrow ranges: the span between them (focus, selection, reorder…) fires for nearly
        // every click and keystroke in the app.
        let ranges = [(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND), (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE), (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE)];
        bars.move_hook = Some((ranges.iter().filter_map(|&(a, b)| hook(a, b, pid, tid)).collect(), tid));
    }
    if tid != 0 && pid != std::process::id() {
        WATCH.store(fg.0 as isize, Ordering::Relaxed);
    } else if let Some(t) = bars.wins.first().filter(|_| fg.is_invalid() || class_of(fg) == "PikoGenie") {
        // Nothing in front, or the close fade's copy (about to go): once more after.
        unsafe { SetTimer(Some(t.hwnd), T_FRONT, FRONT_SETTLE_MS, None) };
    }
    if let Some(name) = app_name(fg, names) {
        bars.front = (fg.0 as isize, name);
    } else {
        // Nothing nameable in front (a helper window, a flyout): the previous app keeps the bar
        // while its window is up, else the topmost app window does, else the desktop.
        let prev = HWND(bars.front.0 as *mut _);
        let gone = bars.front.0 == 0 || unsafe { !IsWindow(Some(prev)).as_bool() || IsIconic(prev).as_bool() };
        if gone {
            let top = app_windows().into_iter().find(|w| unsafe { !IsIconic(*w).as_bool() });
            bars.front = top.and_then(|w| app_name(w, names).map(|n| (w.0 as isize, n))).unwrap_or((0, "Desktop".into()));
        }
    }
    bars.layouts = crate::sys::layout_count() > 1;
    scan_tray(bars, &cfg);
    recheck(a);
}

/// What covers each display looked at again, and each bar shown or hidden to match. Also run every
/// second, so a missed event never leaves a bar hidden (or up) for good.
pub fn recheck(a: &mut App) {
    let cfg = a.store.menubar.clone();
    let anim = a.anim_ok;
    let Some(bars) = a.menubar.as_mut() else { return };
    for b in &mut bars.wins {
        if look(b) {
            place(b, &cfg, HMONITOR::default());
        }
        settle(b, &cfg, anim);
    }
}

/// Window `w` is maximized, or sized over its whole display (some apps' full screen keeps its
/// frame): it covers the bar's strip.
fn covers(w: HWND) -> bool {
    if unsafe { IsZoomed(w) }.as_bool() {
        return true;
    }
    let mut r = RECT::default();
    unsafe { GetWindowRect(w, &mut r) }.is_ok() && monitor_rect(unsafe { MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST) }).is_some_and(|m| r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom)
}

/// What the menu bar calls the app that owns `h`: its Start menu name, else its program's.
/// `None` for windows that aren't an app's (the desktop, the taskbar, Piko's own).
fn app_name(h: HWND, names: &[crate::launcher::AppEntry]) -> Option<String> {
    if h.is_invalid() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid == std::process::id() {
        return None;
    }
    let class = {
        let mut buf = [0u16; 64];
        let n = unsafe { GetClassNameW(h, &mut buf) } as usize;
        String::from_utf16_lossy(&buf[..n])
    };
    if matches!(class.as_str(), "Progman" | "WorkerW") {
        return Some("Desktop".into());
    }
    if matches!(class.as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Windows.UI.Core.CoreWindow" | "XamlExplorerHostIslandWindow" | "TopLevelWindowForOverflowXamlIsland") {
        return None; // Start, the taskbar, flyouts: the app behind keeps the bar
    }
    // Only windows that would be on the taskbar: never an app's hidden helper window.
    if !crate::dock::apps::is_app_window(h) {
        return None;
    }
    let app = crate::dock::apps::window_app(h)?;
    if let Some(e) = names.iter().find(|e| crate::dock::apps::matches(&e.id, &app)) {
        return Some(e.name.clone());
    }
    if app.exe.ends_with("\\explorer.exe") {
        return Some("File Explorer".into());
    }
    if let Some(d) = crate::sys::file_description(&app.exe) {
        return Some(d);
    }
    let stem = crate::launcher::exe_name(&app.exe);
    let mut c = stem.chars();
    Some(c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or(stem))
}

// ---------------- what's shown ----------------

/// Everything a bar shows, gathered once a frame.
#[derive(Hash)]
struct View {
    app: String,
    clock: String,
    battery: Option<(u8, bool)>,
    volume: (u8, bool),
    net: (bool, bool),
    lang: Option<String>,
    /// How many tray icons there are (the button shows while there are any).
    tray: usize,
    /// Notifications waiting (the bell gets a dot).
    notes: usize,
    bluetooth: Option<bool>,
    /// Apps and Windows are dark (the theme item's glyph).
    dark: bool,
    /// Title and artist, playing.
    music: Option<(String, String, bool, bool)>,
    /// Microphone, camera in use.
    privacy: (bool, bool),
    /// CPU and memory use, percent.
    monitor: Option<(u8, u8)>,
    /// The theme as the bar draws it (its `Surface`, as bits): a change redraws.
    look: [u32; 9],
    /// Half the closed notch's width, in steps of 4 DIPs.
    notch: u32,
}

fn view(a: &App, bars: &Bars) -> View {
    let cfg = &a.store.menubar;
    let battery = (a.battery.0).then_some((a.battery.1, a.battery.2));
    let lang = (cfg.language && bars.layouts).then(|| crate::sys::layout_name(a.hkl).1);
    View {
        app: bars.front.1.clone(),
        clock: bars.clock.clone(),
        tray: bars.tray.len(),
        notes: if cfg.notes { a.visible_notes().count() } else { 0 },
        bluetooth: a.radios.bluetooth,
        dark: a.dark,
        music: a.media.as_ref().filter(|m| cfg.music && !a.store.settings.notch && !m.title.is_empty()).map(|m| {
            // "Artist - Song ft. X (Official Video)" from a browser → "Song", "Artist".
            let (artist, title) = crate::lyrics::clean(&m.artist, &m.title, crate::lyrics::from_browser(&m.app));
            (short_title(&title), artist, m.playing, a.art.is_some())
        }),
        privacy: if cfg.privacy { (a.privacy.mic.is_some(), a.privacy.cam.is_some()) } else { (false, false) },
        monitor: cfg.monitor.then(|| a.sys_hist.back().map(|s| (s.cpu.round().clamp(0.0, 100.0) as u8, (s.mem_used as f64 * 100.0 / s.mem_total.max(1) as f64).round() as u8))).flatten(),
        battery: battery.filter(|_| cfg.battery),
        volume: ((a.volume * 100.0).round() as u8, a.muted),
        net: a.net.as_ref().map_or((false, false), |n| (n.online, n.wifi)),
        lang,
        look: {
            let s = crate::dock::theme::surface_of(a, false);
            [s.glass, s.fill[0], s.fill[1], s.fill[2], s.fill[3], s.ink[0], s.ink[1], s.ink[2], s.clear as u8 as f32].map(f32::to_bits)
        },
        notch: (a.rest_width() / 2.0 / 4.0).ceil() as u32 * 4,
    }
}

fn signature(v: &View, cfg: &MenuBarCfg) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    (cfg.search, cfg.control, cfg.clock, cfg.battery, cfg.battery_pct, cfg.language, cfg.tray, cfg.bluetooth, cfg.notes, cfg.taskview).hash(&mut h);
    h.finish()
}

/// The clock as Windows writes it for this user (12 or 24 hours, their date order), with as much
/// of the date as chosen: 0 the time, 1 the day and the time, 2 the date and the time.
fn clock_text(style: u8) -> String {
    let time = {
        let mut buf = [0u16; 64];
        let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut buf)) };
        String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize])
    };
    let pattern = match style {
        0 => return time,
        1 => w!("ddd"),
        _ => w!("ddd d MMM"),
    };
    let mut buf = [0u16; 64];
    let n = unsafe { GetDateFormatEx(PCWSTR::null(), Default::default(), None, pattern, Some(&mut buf), PCWSTR::null()) };
    let date = String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
    if date.is_empty() { time } else { format!("{date}  {time}") }
}

/// The left side's items and their widths (DIPs), then the right side's from the screen edge in.
fn items(g: &Gfx, v: &View, cfg: &MenuBarCfg) -> (Vec<(Item, f32)>, Vec<(Item, f32)>) {
    let text = |s: &str, weight| (g.measure(s, 13.0, weight) + 20.0).ceil();
    let mut left = vec![(Item::Start, 34.0)];
    if cfg.taskview {
        left.push((Item::TaskView, 32.0));
    }
    if !v.app.is_empty() {
        left.push((Item::App, text(&v.app, SEMIBOLD)));
    }
    // Like the Mac's: the clock at the edge, the system's own items next, then the apps' icons;
    // the apps' icons are the first to go when the notch leaves too little room.
    let mut right = vec![(Item::Clock, text(&v.clock, MEDIUM))];
    if cfg.notes {
        right.push((Item::Notes, 32.0));
    }
    if v.privacy.0 || v.privacy.1 {
        right.push((Item::Privacy, 14.0 + 10.0 * (v.privacy.0 as u8 + v.privacy.1 as u8) as f32));
    }
    if cfg.control {
        right.push((Item::Control, 32.0));
    }
    if cfg.theme {
        right.push((Item::Theme, 30.0));
    }
    if cfg.search {
        right.push((Item::Search, 32.0));
    }
    if let Some((cpu, mem)) = v.monitor {
        right.push((Item::Monitor, (g.measure(&format!("CPU {cpu}%  MEM {mem}%"), 11.5, MEDIUM) + 20.0).ceil()));
    }
    if let Some((pct, _)) = v.battery {
        right.push((Item::Battery, if cfg.battery_pct { 40.0 + text(&format!("{pct}%"), MEDIUM) - 20.0 } else { 36.0 }));
    }
    right.push((Item::Network, 32.0));
    if cfg.bluetooth && v.bluetooth.is_some() {
        right.push((Item::Bluetooth, 30.0));
    }
    right.push((Item::Volume, 32.0));
    if let Some(l) = &v.lang {
        right.push((Item::Language, text(l, MEDIUM)));
    }
    if v.tray > 0 {
        right.push((Item::Tray, 30.0));
    }
    // Innermost: the first to go when room runs out.
    if let Some((title, artist, ..)) = &v.music {
        let by = if artist.is_empty() { 0.0 } else { g.measure(&format!("  {artist}"), 12.5, MEDIUM) };
        right.push((Item::Music, (MUSIC_TEXT_X + g.measure(title, 12.5, SEMIBOLD) + by + 12.0).ceil().min(280.0)));
    }
    (left, right)
}

/// Where each item goes on a bar `w` DIPs wide, with the notch over `gap` (x from, x to) if it is
/// on this display. The app's name shrinks to stay clear of the notch (to a minimum, else it
/// goes); right-side items that don't fit are dropped from the inner end (search first).
fn arrange(w: f32, gap: Option<(f32, f32)>, left: &[(Item, f32)], right: &[(Item, f32)]) -> Vec<(Item, [f32; 2])> {
    let mut out = Vec::new();
    let left_limit = gap.map_or(w * 0.6, |g| g.0 - NOTCH_GAP);
    let mut x = EDGE_PAD;
    for &(it, iw) in left {
        let room = left_limit - x;
        let iw = if it == Item::App { iw.min(room) } else { iw };
        if iw < if it == Item::App { 48.0 } else { 1.0 } || iw > room + 0.5 {
            break;
        }
        out.push((it, [x, iw]));
        x += iw;
    }
    let right_limit = gap.map_or(x + 16.0, |g| g.1 + NOTCH_GAP).max(x + 16.0);
    let mut r = w - EDGE_PAD;
    for &(it, iw) in right {
        if r - iw < right_limit {
            break;
        }
        r -= iw;
        out.push((it, [r, iw]));
    }
    out
}

/// Draws a bar in surface `s` (the app's theme: `dock::theme::surface`).
/// A song title short enough for the bar: no "ft. …" / "feat. …" guests and no "| …" tail (the
/// dropdown shows the whole title).
fn short_title(t: &str) -> String {
    // ASCII-only lowering keeps byte offsets identical, so `cut` is a valid index into `t`.
    let lower = t.to_ascii_lowercase();
    let cut = [" ft.", " ft ", " feat.", " feat ", " (feat", " (ft", " [feat", " | "].iter().filter_map(|m| lower.find(m)).min().unwrap_or(t.len());
    let s = t[..cut].trim_end_matches([' ', '-', '–', '|', ',']).trim();
    if s.is_empty() { t.trim().to_string() } else { s.to_string() }
}

/// `s` cut to fit `w` DIPs, ending in a clean "…" (never "ft...." or a dangling space).
fn fit(g: &Gfx, s: &str, size: f32, weight: i32, w: f32) -> String {
    if g.measure(s, size, weight) <= w {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    // Longest prefix that fits with the ellipsis (binary search on characters).
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if g.measure(&t, size, weight) <= w { lo = mid } else { hi = mid - 1 }
    }
    let t: String = chars[..lo].iter().collect();
    let t = t.trim_end_matches([' ', '.', ',', '-', '–', '|', '(', '[']);
    if t.trim().is_empty() { String::new() } else { format!("{t}…") }
}

/// Where the music item's text starts: after its 18 DIP artwork tile.
const MUSIC_TEXT_X: f32 = 36.0;

/// `art`: the playing track's artwork, for the music item.
fn draw(b: &mut Bar, v: &View, cfg: &MenuBarCfg, s: crate::dock::theme::Surface, art: Option<&crate::gfx::Image>) {
    let g = &b.gfx;
    if !g.begin(b.scale) {
        return;
    }
    let (glass, fill) = (s.glass, s.fill);
    let ink = [s.ink[0], s.ink[1], s.ink[2], if s.ink[0] > 0.5 { 0.94 } else { 0.86 }];
    let line = if s.clear { [0.0; 4] } else { [s.ink[0], s.ink[1], s.ink[2], 0.08] };
    let h = HEIGHT;
    // Sliding in from above the screen.
    let dy = -(1.0 - b.reveal.value.clamp(0.0, 1.0)) * h;
    let key = [0.0, dy, b.w, h, 0.0, b.scale, glass];
    if let Some(k) = g.shape_changed(key, fill) {
        if let Some(p) = crate::ui::rrect_path(g, b.scale, 0.0, dy, b.w, h, 0.0).and_then(|p| windows::core::Interface::cast(&p).ok()) {
            if g.set_shapes([&p, &p, &p], [0.0; 4], glass).is_ok() {
                g.shape_applied(k);
            }
        }
    }
    g.fill_rect(0.0, dy, b.w, h, fill);
    g.fill_rect(0.0, dy + h - 1.0 / b.scale, b.w, 1.0 / b.scale, line);
    if glass > 0.0 {
        // A faint light catching the top edge, as on real frosted glass.
        g.fill_rect(0.0, dy, b.w, 1.0 / b.scale, hex(0xFFFFFF, 0.12));
    }
    let gap = (b.notch).then(|| (b.w / 2.0 - v.notch as f32, b.w / 2.0 + v.notch as f32));
    let (left, right) = items(g, v, cfg);
    let placed = arrange(b.w, gap, &left, &right);
    let clear = s.clear;
    let shadow = |f: &dyn Fn(Rgba)| {
        if clear {
            g.blurred(2.0, || f(hex(0x000000, 0.55)));
        }
        f(ink);
    };
    b.hits.clear();
    let cy = dy + h / 2.0;
    for (it, [x, iw]) in placed {
        let r = [x, dy + 4.0, iw, h - 8.0];
        let lit = if b.pressed == Some(it) || b.open == Some(it) { 0.2 } else if b.hot == Some(it) { 0.12 } else { 0.0 };
        if lit > 0.0 {
            g.fill_rrect(r[0], r[1], r[2], r[3], 6.0, [ink[0], ink[1], ink[2], lit]);
        }
        let glyph = |c: char, size: f32| shadow(&|k| g.icon(c, x + iw / 2.0, cy, size, k));
        let label = |s: &str, weight: i32, al: Align| shadow(&|k| g.text(s, x + 10.0, dy, iw - 20.0, h, 13.0, weight, al, k));
        match it {
            Item::Start => glyph(ic::APPS, 14.0),
            Item::App => label(&v.app, SEMIBOLD, Align::Left),
            Item::Clock => label(&v.clock, MEDIUM, Align::Right),
            Item::Control => glyph(ic::SLIDERS, 14.0),
            Item::Theme => glyph(if v.dark { ic::DARK } else { ic::SUN }, 14.0),
            Item::Volume => glyph(if v.volume.1 || v.volume.0 == 0 { ic::MUTE } else { ic::VOLUME }, 15.0),
            Item::Network if !v.net.0 => shadow(&|k| g.icon(ic::WIFI, x + iw / 2.0, cy, 14.0, [k[0], k[1], k[2], k[3] * 0.35])),
            Item::Network => glyph(if v.net.1 { ic::WIFI } else { ic::ETHERNET }, 14.0),
            Item::Search => glyph(ic::SEARCH, 13.0),
            Item::Bluetooth => shadow(&|k| g.icon(ic::BLUETOOTH, x + iw / 2.0, cy, 13.0, [k[0], k[1], k[2], k[3] * if v.bluetooth == Some(true) { 1.0 } else { 0.4 }])),
            Item::TaskView => glyph(ic::WORKSPACE, 14.0),
            Item::Music => {
                // The artwork as a small rounded tile, then the title with the artist quieter after
                // it (the title keeps its room first); dimmed while paused.
                let (title, artist, playing, _) = v.music.clone().unwrap_or_default();
                let fade = if playing { 1.0 } else { 0.55 };
                let tone = |k: Rgba, a: f32| [k[0], k[1], k[2], k[3] * a * fade];
                let (ax, side) = (x + 10.0, 18.0);
                match art {
                    Some(img) => {
                        g.image(img, ax, cy - side / 2.0, side, side, 4.0, fade);
                        // A hairline rim keeps dark artwork from melting into the bar.
                        g.stroke_rrect(ax + 0.25, cy - side / 2.0 + 0.25, side - 0.5, side - 0.5, 4.0, 0.5, tone(ink, 0.18));
                    }
                    None => {
                        g.fill_rrect(ax, cy - side / 2.0, side, side, 4.0, tone(ink, 0.14));
                        g.icon(ic::MUSIC, ax + side / 2.0, cy, 10.0, tone(ink, 0.9));
                    }
                }
                let (tx, room) = (x + MUSIC_TEXT_X, iw - MUSIC_TEXT_X - 10.0);
                let title = fit(g, &title, 12.5, SEMIBOLD, room);
                let tw = g.measure(&title, 12.5, SEMIBOLD);
                // The artist only when a readable part of it fits.
                let artist = if artist.is_empty() || room - tw < 48.0 { String::new() } else { fit(g, &format!("  {artist}"), 12.5, MEDIUM, room - tw) };
                shadow(&|k| {
                    g.text(&title, tx, dy, tw + 2.0, h, 12.5, SEMIBOLD, Align::Left, tone(k, 0.95));
                    g.text(&artist, tx + tw, dy, room - tw + 2.0, h, 12.5, MEDIUM, Align::Left, tone(k, 0.55));
                });
            }
            Item::Privacy => {
                // Like the Mac's: orange for the microphone, green for the camera.
                let mut dx = x + 12.0;
                for (on, c) in [(v.privacy.0, 0xFF9F0A), (v.privacy.1, 0x30D158)] {
                    if on {
                        g.circle(dx, cy, 4.0, hex(c, 1.0));
                        dx += 10.0;
                    }
                }
            }
            Item::Monitor => {
                let (cpu, mem) = v.monitor.unwrap_or_default();
                let hot = |p: u8, k: Rgba| if p >= 90 { hex(0xFF453A, 1.0) } else { k };
                shadow(&|k| {
                    let cw = g.measure(&format!("CPU {cpu}%"), 11.5, MEDIUM);
                    g.text(&format!("CPU {cpu}%"), x + 10.0, dy, cw + 2.0, h, 11.5, MEDIUM, Align::Left, hot(cpu, k));
                    g.text(&format!("MEM {mem}%"), x + 10.0 + cw + 8.0, dy, iw - cw - 28.0, h, 11.5, MEDIUM, Align::Left, hot(mem, k));
                });
            }
            Item::Notes => {
                glyph(ic::BELL, 14.0);
                if v.notes > 0 {
                    // A dot while something waits, like an app's badge.
                    g.circle(x + iw / 2.0 + 6.0, cy - 6.0, 3.5, hex(0xFF453A, 1.0));
                }
            }
            Item::Language => label(v.lang.as_deref().unwrap_or(""), MEDIUM, Align::Center),
            // Up while its dropdown is open, like the taskbar's "Show hidden icons".
            Item::Tray => glyph(if b.open == Some(Item::Tray) { ic::CHEVRON_UP } else { ic::CHEVRON_DOWN }, 11.0),
            Item::Battery => {
                let (pct, charging) = v.battery.unwrap_or((0, false));
                let bx = x + iw - 34.0;
                battery(g, bx, cy, pct, charging, ink, &shadow);
                if cfg.battery_pct {
                    shadow(&|k| g.text(&format!("{pct}%"), x + 4.0, dy, bx - x - 6.0, h, 12.5, MEDIUM, Align::Right, k));
                }
            }
        }
        b.hits.push((it, r));
    }
    let _ = g.end();
}

/// A Mac-style battery: an outline with its charge filling it, a nub, a bolt while charging.
fn battery(g: &Gfx, x: f32, cy: f32, pct: u8, charging: bool, ink: Rgba, shadow: &dyn Fn(&dyn Fn(Rgba))) {
    let (w, h) = (23.0, 11.5);
    let y = cy - h / 2.0;
    let level = (pct.min(100) as f32 / 100.0 * (w - 4.0)).max(1.5);
    let low = pct <= 20 && !charging;
    shadow(&|k| {
        g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 3.5, 1.0, [k[0], k[1], k[2], k[3] * 0.45]);
        g.fill_rrect(x + w + 0.5, cy - 2.0, 1.5, 4.0, 0.75, [k[0], k[1], k[2], k[3] * 0.45]);
        let c = if low { hex(0xFF453A, 1.0) } else if charging { hex(0x30D158, 1.0) } else { k };
        g.fill_rrect(x + 2.0, y + 2.0, level, h - 4.0, 1.75, c);
    });
    if charging {
        g.icon(ic::BOLT, x + w / 2.0, cy, 8.0, if ink[0] > 0.5 { hex(0x000000, 0.8) } else { hex(0xFFFFFF, 0.9) });
    }
}

// ---------------- frames ----------------

pub fn needs_frame(a: &mut App) -> bool {
    let Some(bars) = a.menubar.as_ref() else { return false };
    let v = view(a, bars);
    let sig = signature(&v, &a.store.menubar);
    let bars = a.menubar.as_mut().unwrap_or_else(|| unreachable!());
    if sig != bars.sig {
        bars.sig = sig;
        bars.wins.iter_mut().for_each(|b| b.dirty = true);
    }
    bars.wins.iter().any(|b| b.dirty || !b.reveal.settled())
}

pub fn frame(a: &mut App) {
    if !needs_frame(a) {
        return;
    }
    let style = crate::dock::theme::surface_of(a, false);
    let art = a.art.as_ref();
    let cfg = a.store.menubar.clone();
    let Some(bars) = a.menubar.as_ref() else { return };
    let v = view(a, bars);
    let Some(bars) = a.menubar.as_mut() else { return };
    for b in &mut bars.wins {
        let now = Instant::now();
        let dt = (now - b.last).as_secs_f32().min(1.0 / 30.0);
        b.last = now;
        let moving = b.reveal.step(dt);
        if !b.dirty && !moving {
            continue;
        }
        b.dirty = false;
        if b.shown && b.reveal.target < 0.5 && b.reveal.value < 0.01 {
            // Tucked away: no window left on screen at all.
            b.shown = false;
            b.hot = None;
            b.tracking = false; // a window that hides isn't told the pointer left it
            unsafe {
                let _ = ShowWindow(b.hwnd, SW_HIDE);
            }
            continue;
        }
        if b.shown {
            draw(b, &v, &cfg, style, art);
        }
    }
}

// ---------------- input ----------------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MB_TRAY => {
            // Taken before anything else, so the list is freed even if the App is busy.
            let list = unsafe { Box::from_raw(lp.0 as *mut Vec<crate::tray::TrayIcon>) };
            crate::with_app_pub(|a| set_tray(a, *list));
            return LRESULT(0);
        }
        _ => {}
    }
    let r = crate::with_app_pub(|a| on_msg(a, hwnd, msg, wp, lp)).flatten();
    run_job();
    r.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn set_tray(a: &mut App, list: Vec<crate::tray::TrayIcon>) {
    let Some(bars) = a.menubar.as_mut() else { return };
    bars.tray = list.into_iter().map(|t| TrayIcon { name: t.name, exe: t.exe, img: t.img.map(std::rc::Rc::new) }).collect();
    bars.sig = 0;
}

fn bar_mut(a: &mut App, hwnd: HWND) -> Option<&mut Bar> {
    a.menubar.as_mut()?.wins.iter_mut().find(|b| b.hwnd == hwnd)
}

/// One of the bar's windows (the panels leave clicks on it to the bar).
pub fn is_bar(h: HWND) -> bool {
    crate::with_app_pub(|a| a.menubar.as_ref().is_some_and(|m| m.wins.iter().any(|b| b.hwnd == h))).unwrap_or(false)
}

/// The panel item `it` opens; it stays lit while the panel is open. `true` if it opened.
fn open_panel(a: &mut App, hwnd: HWND, it: Item) -> bool {
    use crate::mbpanel::Kind;
    let kind = match it {
        Item::Clock => Kind::Calendar,
        Item::Network => Kind::Wifi,
        Item::Bluetooth => Kind::Bluetooth,
        Item::Notes => Kind::Notes,
        Item::Music => Kind::Music,
        Item::Tray => Kind::Tray,
        _ => Kind::Control,
    };
    let Some(b) = bar_mut(a, hwnd) else { return false };
    // Under the item, or the bar's right end when it isn't shown (squeezed out by the notch).
    let mut wr = RECT::default();
    let _ = unsafe { GetWindowRect(b.hwnd, &mut wr) };
    let r = b.hits.iter().find(|h| h.0 == it).map(|h| h.1).unwrap_or([b.w - EDGE_PAD - 40.0, 0.0, 40.0, HEIGHT]);
    let px = |v: f32| (v * b.scale).round() as i32;
    let anchor = RECT { left: wr.left + px(r[0]), top: wr.top, right: wr.left + px(r[0] + r[2]), bottom: wr.bottom };
    let was = crate::mbpanel::open_kind();
    crate::mbpanel::toggle(a, kind, anchor);
    let open = crate::mbpanel::open_kind();
    if let Some(m) = a.menubar.as_mut() {
        for b in &mut m.wins {
            let mine = b.hwnd == hwnd && open.is_some();
            b.open = if mine { Some(it) } else { None };
            b.dirty = true;
        }
    }
    open.is_some() || was.is_some()
}

/// The panel closed: its item goes dark.
pub fn panel_closed(a: &mut App) {
    if let Some(m) = a.menubar.as_mut() {
        for b in m.wins.iter_mut().filter(|b| b.open.is_some() && !crate::menu::is_open()) {
            b.open = None;
            b.dirty = true;
        }
    }
}

/// Just under item rect `r` (DIPs) of bar `b`, in screen pixels: where its menu opens.
fn below(b: &Bar, r: [f32; 4]) -> POINT {
    let mut wr = RECT::default();
    unsafe {
        let _ = GetWindowRect(b.hwnd, &mut wr);
    }
    POINT { x: wr.left + (r[0] * b.scale).round() as i32, y: wr.bottom + (3.0 * b.scale).round() as i32 }
}

fn on_msg(a: &mut App, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_MB_FRONT => {
            front_changed(a);
            return Some(LRESULT(0));
        }
        WM_TIMER if wp.0 == T_FRONT => {
            unsafe {
                let _ = KillTimer(Some(hwnd), T_FRONT);
            }
            front_changed(a);
            return Some(LRESULT(0));
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            sync(a);
            return Some(LRESULT(0));
        }
        WM_MB_APPBAR => {
            match wp.0 as u32 {
                ABN_POSCHANGED => sync(a),
                ABN_FULLSCREENAPP => front_changed(a),
                _ => {}
            }
            return Some(LRESULT(0));
        }
        WM_TIMER if wp.0 == T_TRAY_AGAIN => {
            unsafe {
                let _ = KillTimer(Some(hwnd), T_TRAY_AGAIN);
            }
            let cfg = a.store.menubar.clone();
            if let Some(bars) = a.menubar.as_mut() {
                bars.tray_at = None;
                scan_tray(bars, &cfg);
            }
            return Some(LRESULT(0));
        }
        WM_TIMER if wp.0 == T_CLOCK => {
            let cfg = a.store.menubar.clone();
            if let Some(bars) = a.menubar.as_mut() {
                bars.clock = clock_text(cfg.clock);
                scan_tray(bars, &cfg); // apps started in the background get their icon too
            }
            arm_clock(a);
            return Some(LRESULT(0));
        }
        _ => {}
    }
    let cfg = a.store.menubar.clone();
    let anim = a.anim_ok;
    let volume = a.volume;
    let b = bar_mut(a, hwnd)?;
    let scale = b.scale;
    let at = |lp: LPARAM| ((lp.0 & 0xffff) as i16 as f32 / scale, ((lp.0 >> 16) & 0xffff) as i16 as f32 / scale);
    let hit = |b: &Bar, (x, y): (f32, f32)| b.hits.iter().find(|(_, r)| x >= r[0] && x < r[0] + r[2] && y >= r[1] - 4.0 && y < r[1] + r[3] + 4.0).copied();
    let mut clicked = None;
    let mut wheel = None;
    match msg {
        crate::edge::WM_EDGE => {
            b.tuck.peek = wp.0 != 0;
            settle(b, &cfg, anim);
        }
        WM_MOUSEMOVE => {
            if !b.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                }
                b.tracking = true;
            }
            let now = hit(b, at(lp)).map(|h| h.0);
            if now != b.hot {
                b.hot = now;
                b.dirty = true;
            }
        }
        WM_MOUSELEAVE => {
            b.tracking = false;
            b.hot = None;
            b.pressed = None;
            b.dirty = true;
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
            b.pressed = hit(b, at(lp)).map(|h| h.0);
            b.dirty = true;
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let up = hit(b, at(lp));
            let down = b.pressed.take();
            b.dirty = true;
            let right = msg == WM_RBUTTONUP;
            match up {
                Some((it, r)) if Some(it) == down => clicked = Some((Some(it), below(b, r), right)),
                // Right on the bar itself: the bar's own menu, at the pointer.
                None if right => {
                    let mut p = POINT::default();
                    let _ = unsafe { GetCursorPos(&mut p) };
                    clicked = Some((None, p, true));
                }
                _ => {}
            }
        }
        WM_MOUSEWHEEL => {
            // Scrolling over the volume icon changes it, like the notch's.
            let mut p = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p);
            }
            let pt = (p.x as f32 / scale, p.y as f32 / scale);
            if hit(b, pt).map(|h| h.0) == Some(Item::Volume) {
                let notches = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
                wheel = Some((volume + notches * 0.02).clamp(0.0, 1.0));
            }
        }
        WM_SETCURSOR => {
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
            return Some(LRESULT(1));
        }
        _ => return None,
    }
    if let (Some(to), Some(au)) = (wheel, &a.audio) {
        au.set(to);
    }
    if let Some((it, pt, right)) = clicked {
        click(a, hwnd, it, pt, right);
    }
    Some(LRESULT(0))
}

/// A click on `it` (`None`: the bar itself). Most items do their thing at once, like the Mac's;
/// Start's right click, the app's name, the battery and every right click open a menu.
fn click(a: &mut App, hwnd: HWND, it: Option<Item>, at: POINT, right: bool) {
    // Anything else the bar opens replaces its panel.
    let panel_item = it == Some(Item::Tray) || (!right && matches!(it, Some(Item::Clock | Item::Control | Item::Volume | Item::Network | Item::Bluetooth | Item::Notes | Item::Music)));
    if !panel_item {
        crate::mbpanel::close();
    }
    use crate::sys::win_chord;
    let mon = bar_mut(a, hwnd).map(|b| b.mon).unwrap_or_default();
    match (it, right) {
        // Windows' Start, where it always opens: just above the dock.
        (Some(Item::Start), false) => crate::dock::open_start(mon),
        // The bar's own panels, dropped from under their item.
        (Some(Item::Tray), _) => {
            open_panel(a, hwnd, Item::Tray);
        }
        (Some(it @ (Item::Clock | Item::Control | Item::Volume | Item::Network | Item::Bluetooth | Item::Notes | Item::Music)), false) => {
            open_panel(a, hwnd, it);
        }
        (Some(Item::Search), false) => {
            if !a.open_from_bar(2) {
                win_chord(Some(VK_S));
            }
        }
        (Some(Item::Language), false) => match crate::sys::next_layout() {
            Some(h) => {
                a.hkl = h; // the label changes now, not when Windows reports back
                frame(a);
                // Read back shortly: an app that ignored the request shows its real layout again.
                unsafe { SetTimer(Some(a.hwnd), crate::app::T_LANG, 300, None) };
            }
            None => win_chord(Some(VK_SPACE)),
        },
        (Some(Item::TaskView), false) => win_chord(Some(windows::Win32::UI::Input::KeyboardAndMouse::VK_TAB)),
        (Some(Item::Monitor), false) => crate::sys::open_path("taskmgr.exe"),
        (Some(Item::Theme), false) => {
            a.dark = crate::quick::dark_mode(); // changed in Settings meanwhile
            a.quick_toggle(4);
            frame(a);
        }
        _ => {
            // A menu: its item stays lit while it is open, drawn now (the menu's loop runs next).
            if let Some(b) = bar_mut(a, hwnd) {
                b.open = it;
                b.dirty = true;
            }
            frame(a);
            if let Some(m) = a.menubar.as_mut() {
                m.job = Some((hwnd, it, at));
            }
        }
    }
}

// ---------------- menus ----------------

/// What a menu needs to know, gathered while the App is borrowed.
struct Ctx {
    hwnd: HWND,
    item: Option<Item>,
    at: POINT,
    front: HWND,
    name: String,
    hung: bool,
    zoomed: bool,
    battery: (bool, u8, bool),
    volume: (u8, bool),
    net: Option<(bool, bool, String)>,
    lang: String,
    notch: bool,
    cfg: MenuBarCfg,
    displays: usize,
    /// The apps using the microphone and the camera.
    privacy: (Option<String>, Option<String>),

}

const M_EXPLORER: u32 = 10;
const M_NEW: u32 = 11;
const M_MINIMIZE: u32 = 12;
const M_ZOOM: u32 = 13;
const M_HIDE_OTHERS: u32 = 14;
const M_CLOSE: u32 = 15;
const M_QUIT: u32 = 16;
const M_FORCE_QUIT: u32 = 17;
const M_ABOUT_PC: u32 = 20;
const M_SYSTEM_SETTINGS: u32 = 21;
const M_TASK_MANAGER: u32 = 22;
const M_SLEEP: u32 = 23;
const M_RESTART: u32 = 24;
const M_SHUT_DOWN: u32 = 25;
const M_LOCK: u32 = 26;
const M_SIGN_OUT: u32 = 27;
/// + 0..=2: the clock's three styles.
const M_CLOCK_STYLE: u32 = 30;
const M_CALENDAR: u32 = 33;
const M_NOTIFICATIONS: u32 = 34;
const M_DATE_SETTINGS: u32 = 35;
const M_BATTERY_PCT: u32 = 40;
const M_POWER_SETTINGS: u32 = 41;
const M_MUTE: u32 = 50;
const M_SOUND_SETTINGS: u32 = 51;
const M_MIXER: u32 = 52;
const M_CONTROL: u32 = 53;
const M_WIFI: u32 = 60;
const M_NETWORK_SETTINGS: u32 = 61;
const M_SWITCH_INPUT: u32 = 70;
const M_LANGUAGE_SETTINGS: u32 = 71;
const M_QUICK_SETTINGS: u32 = 81;
const M_PIKO_SEARCH: u32 = 85;
const M_WINDOWS_SEARCH: u32 = 86;
const M_NOTCH: u32 = 90;
/// + 0..=2: the three hiding modes.
const M_HIDE: u32 = 91;
const M_EVERY_DISPLAY: u32 = 94;
const M_BAR_SETTINGS: u32 = 95;
const M_PIKO_SETTINGS: u32 = 96;
const M_BAR_OFF: u32 = 97;
const M_PIKO_NOTIFICATIONS: u32 = 36;
const M_TRAY_SETTINGS: u32 = 98;
const M_MIC_SETTINGS: u32 = 100;
const M_CAM_SETTINGS: u32 = 101;
const M_PRIVACY_SETTINGS: u32 = 102;
/// + the app's index: a tray app in the dropdown.
/// A tray app's own actions (its second menu).
const A_OPEN: u32 = 1;
const A_APP_MENU: u32 = 2;
const A_EXPLORER: u32 = 3;
const A_CLOSE: u32 = 4;
const A_END: u32 = 5;

fn menu_for(c: &Ctx) -> Vec<crate::menu::Entry> {
    use crate::menu::Entry;
    let alive = unsafe { IsWindow(Some(c.front)).as_bool() };
    match c.item {
        Some(Item::Start) => vec![
            Entry::item(M_ABOUT_PC, "About this PC").icon(ic::INFO),
            Entry::item(M_SYSTEM_SETTINGS, "System Settings…").icon(ic::SETTINGS),
            Entry::item(M_TASK_MANAGER, "Task Manager").icon(ic::GAUGE),
            Entry::Sep,
            Entry::item(M_SLEEP, "Sleep").icon(ic::DARK),
            Entry::item(M_RESTART, "Restart…").icon(ic::REFRESH),
            Entry::item(M_SHUT_DOWN, "Shut Down…").icon(ic::POWER),
            Entry::Sep,
            Entry::item(M_LOCK, "Lock Screen").icon(ic::LOCK),
            Entry::item(M_SIGN_OUT, "Sign Out…"),
        ],
        Some(Item::App) => {
            let mut v = vec![
                Entry::header(c.name.clone(), if c.hung { "Not responding" } else { "" }, None),
                Entry::item(M_EXPLORER, "Show in File Explorer").icon(ic::FOLDER).enabled(alive),
                Entry::item(M_NEW, "New Window").icon(ic::ADD).enabled(alive),
                Entry::Sep,
                Entry::item(M_MINIMIZE, "Minimize").icon(ic::REMOVE).enabled(alive),
                Entry::item(M_ZOOM, if c.zoomed { "Restore" } else { "Zoom" }).icon(ic::MONITOR).enabled(alive),
                Entry::item(M_HIDE_OTHERS, "Hide Others").enabled(alive),
                Entry::Sep,
                Entry::item(M_CLOSE, "Close Window").icon(ic::CLOSE).enabled(alive),
                Entry::item(M_QUIT, format!("Quit {}", c.name)).enabled(alive),
            ];
            if c.hung {
                v.push(Entry::item(M_FORCE_QUIT, format!("Force Quit {}", c.name)).danger());
            }
            v
        }
        Some(Item::Clock) => vec![
            Entry::header(clock_text(2), "", None),
            Entry::item(M_CALENDAR, "Calendar").icon(ic::CALENDAR),
            Entry::item(M_PIKO_NOTIFICATIONS, "Notifications").icon(ic::BELL),
            Entry::item(M_NOTIFICATIONS, "Windows notification center	Win+N"),
            Entry::Sep,
            Entry::check(M_CLOCK_STYLE, "Show the time", c.cfg.clock == 0),
            Entry::check(M_CLOCK_STYLE + 1, "Show the day and time", c.cfg.clock == 1),
            Entry::check(M_CLOCK_STYLE + 2, "Show the date and time", c.cfg.clock == 2),
            Entry::Sep,
            Entry::item(M_DATE_SETTINGS, "Date & time settings…"),
        ],
        Some(Item::Battery) => {
            let (_, pct, charging) = c.battery;
            vec![
                Entry::header(format!("Battery {pct}%"), if charging { "Charging" } else { "On battery power" }, None),
                Entry::check(M_BATTERY_PCT, "Show percentage", c.cfg.battery_pct),
                Entry::Sep,
                Entry::item(M_POWER_SETTINGS, "Power & battery settings…").icon(ic::BOLT),
            ]
        }
        Some(Item::Volume) => vec![
            Entry::header("Sound", if c.volume.1 { "Muted".to_string() } else { format!("{}%", c.volume.0) }, None),
            Entry::check(M_MUTE, "Mute", c.volume.1),
            Entry::item(M_CONTROL, "Volume & output…").icon(ic::SLIDERS),
            Entry::Sep,
            Entry::item(M_MIXER, "Volume mixer…"),
            Entry::item(M_SOUND_SETTINGS, "Sound settings…").icon(ic::SPEAKER),
        ],
        Some(Item::Network) => {
            let (title, sub) = match &c.net {
                Some((true, true, n)) => (if n.is_empty() { "Wi-Fi".to_string() } else { n.clone() }, "Wi-Fi · Connected"),
                Some((true, false, _)) => ("Ethernet".to_string(), "Connected"),
                _ => ("Not connected".to_string(), ""),
            };
            vec![
                Entry::header(title, sub, None),
                Entry::item(M_WIFI, "Wi-Fi networks…").icon(ic::WIFI),
                Entry::item(M_NETWORK_SETTINGS, "Network & internet settings…"),
            ]
        }
        Some(Item::Language) => vec![
            Entry::header(c.lang.clone(), "Keyboard", None),
            Entry::item(M_SWITCH_INPUT, "Switch input\tWin+Space").icon(ic::KEYBOARD),
            Entry::item(M_LANGUAGE_SETTINGS, "Language & region settings…"),
        ],
        Some(Item::Control) => vec![
            Entry::item(M_CONTROL, "Control Center").icon(ic::SLIDERS),
            Entry::item(M_QUICK_SETTINGS, "Windows Quick Settings\tWin+A"),
            Entry::Sep,
            Entry::item(M_SYSTEM_SETTINGS, "Settings…").icon(ic::SETTINGS),
        ],
        Some(Item::Privacy) => {
            let mut v = vec![Entry::note("In use")];
            if let Some(app) = &c.privacy.0 {
                v.push(Entry::item(M_MIC_SETTINGS, format!("Microphone: {app}")).icon(ic::MIC));
            }
            if let Some(app) = &c.privacy.1 {
                v.push(Entry::item(M_CAM_SETTINGS, format!("Camera: {app}")).icon(ic::CAMERA));
            }
            v.extend([Entry::Sep, Entry::item(M_PRIVACY_SETTINGS, "Privacy & security settings…").icon(ic::SHIELD)]);
            v
        }
        Some(Item::Search) => vec![
            Entry::item(M_PIKO_SEARCH, "Search apps").icon(ic::SEARCH).enabled(c.notch),
            Entry::item(M_WINDOWS_SEARCH, "Windows Search\tWin+S"),
        ],
        _ => {
            let mut v = vec![
                Entry::check(M_HIDE, "Never hide the menu bar", c.cfg.hide == 0),
                Entry::check(M_HIDE + 1, "Hide over maximized windows", c.cfg.hide == 1),
                Entry::check(M_HIDE + 2, "Always hide the menu bar", c.cfg.hide == 2),
            ];
            if c.displays > 1 {
                v.push(Entry::check(M_EVERY_DISPLAY, "Show on every display", c.cfg.displays == 1));
            }
            v.extend([
                Entry::Sep,
                Entry::check(M_NOTCH, "Show the notch", c.notch),
                Entry::Sep,
                Entry::item(M_BAR_SETTINGS, "Menu bar settings…").icon(ic::SETTINGS),
                Entry::item(M_PIKO_SETTINGS, format!("{} Settings…", crate::APP_NAME)),
                Entry::Sep,
                Entry::item(M_BAR_OFF, "Turn off the menu bar"),
            ]);
            v
        }
    }
}

/// Menus run their own message loop: shown here, after the App borrow, then acted on.
fn run_job() {
    let ctx = crate::with_app_pub(|a| {
        let notch = a.store.settings.notch;
        let cfg = a.store.menubar.clone();
        let (battery, volume, hkl) = (a.battery, ((a.volume * 100.0).round() as u8, a.muted), a.hkl);
        let net = a.net.as_ref().map(|n| (n.online, n.wifi, n.name.clone()));
        let privacy = (a.privacy.mic.clone(), a.privacy.cam.clone());

        let bars = a.menubar.as_mut()?;
        let (hwnd, item, at) = bars.job.take()?;
        let front = HWND(bars.front.0 as *mut _);
        Some(Ctx {

            hwnd,
            item,
            at,
            front,
            name: bars.front.1.clone(),
            hung: unsafe { IsHungAppWindow(front) }.as_bool(),
            zoomed: unsafe { IsZoomed(front) }.as_bool(),
            battery,
            volume,
            net,
            lang: crate::sys::layout_name(hkl).0,
            notch,
            cfg,
            displays: crate::sys::monitors().len(),
            privacy,
        })
    });
    let Some(Some(c)) = ctx else { return };
    let chosen = crate::menu::show_at(c.hwnd, menu_for(&c), c.at);
    crate::with_app_pub(|a| {
        if let Some(b) = bar_mut(a, c.hwnd) {
            b.open = None;
            b.dirty = true;
        }
    });
    if chosen != 0 {
        perform(&c, chosen);
    }
}

/// The tray's apps: name, program, icon.
pub fn tray_apps(a: &App) -> Vec<(String, String, TrayImg)> {
    a.menubar.as_ref().map(|m| m.tray.iter().map(|t| (t.name.clone(), t.exe.clone(), t.img.clone())).collect()).unwrap_or_default()
}

/// The tray's apps' names (what the panel redraws for).
pub fn tray_names(a: &App) -> Vec<String> {
    a.menubar.as_ref().map(|m| m.tray.iter().map(|t| t.name.clone()).collect()).unwrap_or_default()
}

/// Looks at the tray again (the panel shows it).
pub fn rescan_tray(a: &mut App) {
    let cfg = a.store.menubar.clone();
    if let Some(bars) = a.menubar.as_mut() {
        bars.tray_at = None;
        scan_tray(bars, &cfg);
    }
}

/// A tray app's actions, like the taskbar's plus End task, in a menu beside `panel` (screen
/// pixels) level with its row at `row`. Runs the menu: call with the App free. `None` if nothing
/// was chosen, else whether the panel should close too (it hands over to the app or Explorer;
/// after Close and End task the list stays, as it is).
pub fn tray_actions(owner: HWND, app: (String, String, TrayImg), panel: RECT, row: i32) -> Option<bool> {
    use crate::menu::Entry;
    let (name, exe, img) = app;
    let path = crate::tray::resolve(&exe);
    let pids = crate::tray::pids(&exe);
    let windows: Vec<HWND> = app_windows().into_iter().filter(|w| {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(*w, Some(&mut pid)) };
        pids.contains(&pid)
    }).collect();
    let stem = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
    let entries = vec![
        Entry::header(name.clone(), if pids.is_empty() { "Not running".to_string() } else { stem }, img.map(|i| crate::gfx::Image::new(i.0, i.1, i.2.clone()))),
        Entry::item(A_OPEN, "Open").icon(ic::OPEN),
        Entry::item(A_APP_MENU, format!("{name}'s menu…")).icon(ic::MORE),
        Entry::item(A_EXPLORER, "Show in File Explorer").icon(ic::FOLDER).enabled(std::path::Path::new(&path).is_absolute()),
        Entry::Sep,
        Entry::item(A_CLOSE, match windows.len() { 0 | 1 => "Close window".to_string(), n => format!("Close all {n} windows") }).icon(ic::CLOSE).enabled(!windows.is_empty()),
        Entry::item(A_END, "End task").icon(ic::STOP).danger().enabled(!pids.is_empty()),
    ];
    let at = POINT { x: panel.left, y: row };
    let n = crate::menu::show_beside(owner, entries, panel, row);
    match n {
        0 => return None,
        A_OPEN => crate::tray::activate(name, exe, POINT { x: panel.left, y: panel.top }, false),
        A_APP_MENU => crate::tray::activate(name, exe, at, true),
        A_EXPLORER => crate::sys::reveal(&path),
        A_CLOSE => {
            for w in windows {
                unsafe {
                    let _ = PostMessageW(Some(w), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
                }
            }
        }
        A_END => {
            crate::sys::end_processes(&pids);
            // Its icon goes from the tray in a moment: look again then.
            crate::with_app_pub(|a| {
                if let Some(m) = a.menubar.as_mut() {
                    m.tray_at = None;
                    m.tray.retain(|t| t.exe != exe);
                    m.sig = 0;
                    if let Some(b) = m.wins.first() {
                        unsafe { SetTimer(Some(b.hwnd), T_TRAY_AGAIN, 1500, None) };
                    }
                }
            });
        }
        _ => {}
    }
    Some(matches!(n, A_OPEN | A_APP_MENU | A_EXPLORER))
}

/// Changes the menu bar's settings and applies them.
fn set_cfg(f: impl FnOnce(&mut MenuBarCfg)) {
    crate::with_app_pub(|a| {
        f(&mut a.store.menubar);
        a.store.save();
        a.apply_settings();
    });
}

fn perform(c: &Ctx, id: u32) {
    use crate::sys::{open_path, win_chord};
    let h = c.front;
    let post = |cmd: u32| unsafe {
        let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
    };
    match id {
        M_EXPLORER => {
            if let Some(exe) = crate::sys::window_exe(h) {
                crate::sys::reveal(&exe);
            }
        }
        M_NEW => {
            if let Some(app) = crate::dock::apps::window_app(h) {
                crate::dock::apps::launch(&crate::dock::apps::identity(&app));
            }
        }
        M_MINIMIZE => post(SC_MINIMIZE),
        M_ZOOM => post(if c.zoomed { SC_RESTORE } else { SC_MAXIMIZE }),
        M_HIDE_OTHERS => hide_others(h),
        M_CLOSE => post(SC_CLOSE),
        M_QUIT => quit(h),
        M_FORCE_QUIT => crate::dock::end_task(&[h]),
        M_ABOUT_PC => open_path("ms-settings:about"),
        M_SYSTEM_SETTINGS => open_path("ms-settings:"),
        M_TASK_MANAGER => open_path("taskmgr.exe"),
        M_SLEEP => unsafe {
            let _ = windows::Win32::System::Power::SetSuspendState(false, false, false);
        },
        M_RESTART if confirm(c, "Restart now?", "Restart") => shutdown(&["/r", "/t", "0"]),
        M_SHUT_DOWN if confirm(c, "Shut down now?", "Shut Down") => shutdown(&["/s", "/hybrid", "/t", "0"]),
        M_SIGN_OUT if confirm(c, "Sign out now?", "Sign Out") => shutdown(&["/l"]),
        M_LOCK => unsafe {
            let _ = windows::Win32::System::Shutdown::LockWorkStation();
        },
        n @ M_CLOCK_STYLE..=32 => set_cfg(|m| m.clock = (n - M_CLOCK_STYLE) as u8),
        M_CALENDAR => {
            if crate::with_app_pub(|a| open_panel(a, c.hwnd, Item::Clock)) != Some(true) {
                win_chord(Some(VK_N));
            }
        }
        M_NOTIFICATIONS => win_chord(Some(VK_N)),
        M_PIKO_NOTIFICATIONS => {
            if crate::with_app_pub(|a| open_panel(a, c.hwnd, Item::Notes)) != Some(true) {
                win_chord(Some(VK_N));
            }
        }
        M_TRAY_SETTINGS => open_path("ms-settings:taskbar"),
        M_MIC_SETTINGS => open_path("ms-settings:privacy-microphone"),
        M_CAM_SETTINGS => open_path("ms-settings:privacy-webcam"),
        M_PRIVACY_SETTINGS => open_path("ms-settings:privacy"),
        M_DATE_SETTINGS => open_path("ms-settings:dateandtime"),
        M_BATTERY_PCT => set_cfg(|m| m.battery_pct = !m.battery_pct),
        M_POWER_SETTINGS => open_path("ms-settings:powersleep"),
        M_MUTE => {
            crate::with_app_pub(|a| a.toggle_mute());
        }
        M_SOUND_SETTINGS => open_path("ms-settings:sound"),
        M_MIXER => open_path("ms-settings:apps-volume"),
        M_CONTROL => {
            if crate::with_app_pub(|a| open_panel(a, c.hwnd, Item::Control)) != Some(true) {
                win_chord(Some(VK_A));
            }
        }
        M_WIFI => {
            if crate::with_app_pub(|a| open_panel(a, c.hwnd, Item::Network)) != Some(true) {
                open_path("ms-settings:network-wifi");
            }
        }
        M_NETWORK_SETTINGS => open_path("ms-settings:network"),
        M_SWITCH_INPUT => win_chord(Some(VK_SPACE)),
        M_LANGUAGE_SETTINGS => open_path("ms-settings:regionlanguage"),
        M_QUICK_SETTINGS => win_chord(Some(VK_A)),
        M_PIKO_SEARCH => {
            crate::with_app_pub(|a| a.open_from_bar(2));
        }
        M_WINDOWS_SEARCH => win_chord(Some(VK_S)),
        M_NOTCH => {
            crate::with_app_pub(|a| a.set_notch(!c.notch));
        }
        n @ M_HIDE..=93 => set_cfg(|m| m.hide = (n - M_HIDE) as u8),
        M_EVERY_DISPLAY => set_cfg(|m| m.displays = if m.displays == 1 { 0 } else { 1 }),
        M_BAR_SETTINGS => crate::settings::open_at(crate::settings::SEC_MENUBAR),
        M_PIKO_SETTINGS => crate::settings::open(),
        M_BAR_OFF => set_cfg(|m| m.on = false),
        _ => {}
    }
}

/// A second, small menu in the same place: "Restart now?" with the action and Cancel.
fn confirm(c: &Ctx, question: &str, verb: &str) -> bool {
    use crate::menu::Entry;
    let entries = vec![Entry::header(question, "Apps with unsaved work may ask first", None), Entry::item(1, verb).danger(), Entry::item(2, "Cancel")];
    crate::menu::show_at(c.hwnd, entries, c.at) == 1
}

fn shutdown(args: &[&str]) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("shutdown.exe").args(args).creation_flags(CREATE_NO_WINDOW).spawn();
}

/// A test for "the same app as `h`" (by its AUMID, else its program).
fn same_app(h: HWND) -> impl Fn(HWND) -> bool {
    let id = crate::dock::apps::window_app(h).map(|a| crate::dock::apps::identity(&a));
    move |w| id.is_some() && crate::dock::apps::window_app(w).map(|a| crate::dock::apps::identity(&a)) == id
}

/// Asks every window of `h`'s app to close, as its own Quit would (it may ask to save).
fn quit(h: HWND) {
    let same = same_app(h);
    for w in app_windows().into_iter().filter(|w| same(*w)) {
        unsafe {
            let _ = PostMessageW(Some(w), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
        }
    }
}

/// Minimizes every other app's windows, like the Mac's Hide Others.
fn hide_others(h: HWND) {
    let same = same_app(h);
    for w in app_windows().into_iter().filter(|w| !same(*w) && !unsafe { IsIconic(*w) }.as_bool()) {
        unsafe {
            let _ = PostMessageW(Some(w), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(v: &[(Item, [f32; 2])]) -> Vec<Item> {
        v.iter().map(|x| x.0).collect()
    }

    const LEFT: [(Item, f32); 2] = [(Item::Start, 34.0), (Item::App, 120.0)];
    const RIGHT: [(Item, f32); 6] = [(Item::Clock, 130.0), (Item::Control, 32.0), (Item::Battery, 70.0), (Item::Volume, 32.0), (Item::Network, 32.0), (Item::Search, 32.0)];

    #[test]
    fn a_wide_bar_holds_everything_right_side_from_the_edge_in() {
        let v = arrange(1920.0, Some((900.0, 1020.0)), &LEFT, &RIGHT);
        assert_eq!(kinds(&v), [Item::Start, Item::App, Item::Clock, Item::Control, Item::Battery, Item::Volume, Item::Network, Item::Search]);
        let clock = v.iter().find(|x| x.0 == Item::Clock).unwrap().1;
        assert_eq!(clock[0] + clock[1], 1920.0 - EDGE_PAD, "the clock ends at the edge");
        let control = v.iter().find(|x| x.0 == Item::Control).unwrap().1;
        assert_eq!(control[0] + control[1], clock[0], "and the rest follow it inward");
    }

    #[test]
    fn nothing_goes_under_the_notch() {
        // A narrow display with a wide notch: the name shrinks, search and network give way.
        let gap = (300.0, 560.0);
        let v = arrange(860.0, Some(gap), &[(Item::Start, 34.0), (Item::App, 400.0)], &RIGHT);
        for (it, [x, w]) in &v {
            assert!(x + w <= gap.0 - NOTCH_GAP + 0.01 || *x >= gap.1 + NOTCH_GAP - 0.01, "{it:?} at {x}..{}", x + w);
        }
        let app = v.iter().find(|x| x.0 == Item::App).unwrap().1;
        assert_eq!(app[0] + app[1], gap.0 - NOTCH_GAP, "the name shrinks up to the notch");
        assert!(kinds(&v).contains(&Item::Clock));
        assert!(!kinds(&v).contains(&Item::Search), "least important first");
    }

    #[test]
    fn a_name_with_no_room_goes_rather_than_showing_a_sliver() {
        let v = arrange(400.0, Some((60.0, 340.0)), &LEFT, &RIGHT);
        assert_eq!(kinds(&v), [Item::Start], "no room for the name, nor any status item");
    }

    #[test]
    fn without_the_notch_the_sides_only_keep_apart() {
        let v = arrange(1280.0, None, &LEFT, &RIGHT);
        assert_eq!(v.len(), 8);
    }

    /// A bar on the main display, drawn with everything on it and the notch's gap, without
    /// reserving any space (the "Always" hiding mode): the items land where `arrange` says and
    /// nothing is left behind. Needs a desktop. `PIKO_MB_HOLD` (ms) keeps it up for a look,
    /// `PIKO_MB_THEME` picks the theme (dark).
    #[test]
    fn a_program_is_named_by_its_own_description() {
        assert_eq!(crate::sys::file_description(r"C:\Windows\explorer.exe").as_deref(), Some("Windows Explorer"));
        assert_eq!(crate::sys::file_description(r"C:\nowhere\none.exe"), None);
    }

    #[test]
    fn song_titles_are_tidied_for_the_bar() {
        assert_eq!(short_title("Laijau Hai Timro Ghar ft. Oshin Karki"), "Laijau Hai Timro Ghar");
        assert_eq!(short_title("Tadha (feat. Someone)"), "Tadha");
        assert_eq!(short_title("Song | Movie Name | Singer"), "Song");
        assert_eq!(short_title("Left Foot"), "Left Foot", "\"ft\" inside a word stays");
        assert_eq!(short_title("ft. Nobody"), "ft. Nobody", "never empty");
        assert_eq!(short_title("İstanbul ft. X"), "İstanbul", "non-ASCII titles cut safely");
        let (artist, title) = crate::lyrics::clean("Some Channel", "Yabesh Thapa - Laijau Hai Timro Ghar ft. Oshin Karki (Official Video)", true);
        assert_eq!((artist.as_str(), short_title(&title).as_str()), ("Yabesh Thapa", "Laijau Hai Timro Ghar"));
    }

    /// The music item as the bar draws it, saved as `bar-music.png` in `PIKO_SHOTS`.
    #[test]
    #[ignore = "shows a bar for a moment"]
    fn native_bar_music_item_shot() {
        let Some(dir) = std::env::var_os("PIKO_SHOTS") else { return };
        let mon = crate::sys::monitors()[0];
        let mut b = create(mon).expect("a bar");
        let look = crate::dock::theme::surface(&crate::dock::theme::GLASS, true, true, false, false);
        let cfg = MenuBarCfg { on: true, hide: 2, ..Default::default() };
        place(&mut b, &cfg, mon);
        b.reveal.snap(0.0);
        reveal(&mut b, true, false);
        let art = crate::gfx::Image::new(2, 2, [40u8, 60, 200, 255].repeat(4));
        for (song, playing, file) in [(("Laijau Hai Timro Ghar ft. Oshin Karki", "Yabesh Thapa"), true, "bar-music.png"), (("A Much Longer Song Title That Will Not Fit In The Bar At All", "Some Artist"), false, "bar-music-long.png")] {
            let v = View { app: "Brave".into(), notes: 0, bluetooth: None, dark: false, music: Some((short_title(song.0), song.1.into(), playing, true)), privacy: (false, false), monitor: None, clock: clock_text(2), battery: None, volume: (40, false), net: (true, false), lang: None, tray: 0, look: [0; 9], notch: 0 };
            for _ in 0..20 {
                b.reveal.step(1.0 / 60.0);
                draw(&mut b, &v, &cfg, look, Some(&art));
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                    let _ = windows::Win32::Graphics::Dwm::DwmFlush();
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            let r = b.hits.iter().find(|h| h.0 == Item::Music).expect("music item").1;
            let s = b.scale;
            let (x, w, h) = ((r[0] * s) as i32 - 8, (r[2] * s) as i32 + 16, (HEIGHT * s) as i32);
            let mut wr = RECT::default();
            let _ = unsafe { GetWindowRect(b.hwnd, &mut wr) };
            if let Some(mut px) = crate::ocr::grab(wr.left + x, wr.top, w, h) {
                px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
                let _ = std::fs::write(std::path::PathBuf::from(&dir).join(file), crate::sys::png_bytes(w as u32, h as u32, &px).unwrap());
            }
        }
        unsafe {
            let _ = DestroyWindow(b.hwnd);
        }
    }

    /// An app with only bars, and what its loop does for them.
    fn app_with_bars() -> App {
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
        }
        let mut a = App::new(crate::create_window().expect("window")).expect("app");
        a.anim_ok = true;
        a.store.menubar = MenuBarCfg { on: true, hide: 1, displays: 1, tray: false, ..Default::default() };
        sync(&mut a);
        a
    }

    /// Runs bar `i` for up to `ms`, or until it is out / away: how long that took. `real`: what
    /// covers the display is looked up, as in the app.
    fn run(a: &mut App, i: usize, ms: u64, until: Option<bool>, real: bool) -> Option<u128> {
        let (t, mut m) = (Instant::now(), MSG::default());
        while t.elapsed().as_millis() < ms as u128 {
            for h in a.menubar.as_ref()?.wins.iter().map(|b| b.hwnd).collect::<Vec<_>>() {
                while unsafe { PeekMessageW(&mut m, Some(h), crate::edge::WM_EDGE, crate::edge::WM_EDGE, PM_REMOVE) }.as_bool() {
                    on_msg(a, h, m.message, m.wParam, m.lParam);
                }
            }
            if real {
                recheck(a);
            }
            frame(a);
            let b = &a.menubar.as_ref()?.wins[i];
            if until.is_some_and(|out| out == b.shown && (b.reveal.value - out as u8 as f32).abs() < 0.02) {
                return Some(t.elapsed().as_millis());
            }
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        None
    }

    /// The whole way round, at real speed: the made-up pointer, the thread that watches it, its
    /// message, the bar, and back.
    #[test]
    fn a_hidden_bar_answers_the_pointer_at_the_top() {
        let mut a = app_with_bars();
        let m = monitor_rect(a.menubar.as_ref().unwrap().wins[0].mon).unwrap();
        let middle = ((m.left + m.right) / 2, (m.top + m.bottom) / 2);
        let hand = crate::edge::test_pointer(middle);
        for (covered, full) in [(true, false), (false, true), (true, true)] {
            let cover = |a: &mut App, c: bool, f: bool| {
                let cfg = a.store.menubar.clone();
                let b = &mut a.menubar.as_mut().unwrap().wins[0];
                (b.covered, b.fullscreen) = (c, f);
                settle(b, &cfg, true);
            };
            cover(&mut a, false, false);
            assert!(run(&mut a, 0, 2000, Some(true), false).is_some(), "shows with nothing in its way");
            cover(&mut a, covered, full);
            assert!(run(&mut a, 0, 2000, Some(false), false).is_some(), "steps aside ({covered} {full})");
            for x in [m.left, middle.0, m.right - 1] {
                hand.to((x, m.top));
                let t = run(&mut a, 0, 3000, Some(true), false).unwrap_or_else(|| panic!("nothing at {x} ({covered} {full})"));
                assert!(t < 900, "out in {t} ms");
                assert_eq!(run(&mut a, 0, 400, Some(false), false), None, "stays while the pointer does");
                hand.to(middle);
                let t = run(&mut a, 0, 3000, Some(false), false).expect("goes");
                assert!(t < 1000, "gone in {t} ms");
            }
        }
        release(&mut a);
    }

    /// Over another program's real windows, on every display: maximized with a title bar, maximized
    /// drawing its own tabs and buttons to the top (a browser), full screen, and full screen always
    /// on top. Only the pointer is made up. Takes the screen for about a minute:
    /// `cargo test native_bar_over_real_windows -- --ignored --nocapture`
    #[test]
    #[ignore = "covers every display with test windows for a while"]
    fn native_bar_over_real_windows() {
        use std::io::{BufRead, Write};
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe { let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
        const FORM: &str = r#"
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @'
using System; using System.Drawing; using System.Windows.Forms; using System.Runtime.InteropServices;
public class F : Form {
  public bool Tabs;
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr c);
  [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool AttachThreadInput(uint a, uint b, bool on);
  [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
  public void Front() { uint t=GetWindowThreadProcessId(GetForegroundWindow(),IntPtr.Zero), me=GetCurrentThreadId(); if(t!=me)AttachThreadInput(me,t,true); BringWindowToTop(Handle); SetForegroundWindow(Handle); if(t!=me)AttachThreadInput(me,t,false); }
  protected override void WndProc(ref Message m) {
    if (Tabs && m.Msg==0x83 && m.WParam!=IntPtr.Zero) { m.Result=IntPtr.Zero; return; }
    if (Tabs && m.Msg==0x84) { int x=(short)(m.LParam.ToInt64()&0xffff); m.Result=(IntPtr)(x>Right-200?20:1); return; }
    base.WndProc(ref m);
  }
}
'@
[void][F]::SetProcessDpiAwarenessContext([IntPtr](-4))
$f=New-Object F; $f.Text='Piko bar test'; $f.StartPosition='Manual'; $f.BackColor='SteelBlue'
while($l=[Console]::In.ReadLine()){
  $k,$x,$y,$w,$h=$l -split ' '
  $f.TopMost=$false; $f.WindowState='Normal'; $f.Tabs=$false; $f.FormBorderStyle='Sizable'; $f.SetBounds([int]$x+200,[int]$y+300,800,500); $f.Show()
  if($k -eq 'max'){ $f.WindowState='Maximized' }
  if($k -eq 'tabs'){ $f.Tabs=$true; $f.WindowState='Maximized' }
  if($k -like 'full*'){ $f.FormBorderStyle='None'; $f.SetBounds([int]$x,[int]$y,[int]$w,[int]$h); $f.TopMost=$k -eq 'fulltop' }
  $f.Front(); $t=[Diagnostics.Stopwatch]::StartNew(); while($t.ElapsedMilliseconds -lt 300){ [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 5 }
  [Console]::Out.WriteLine('ready'); [Console]::Out.Flush()
  $f.Tag=[Console]::In.ReadLineAsync(); while(!$f.Tag.IsCompleted){ [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 5 }
}
"#;
        let file = std::env::temp_dir().join(format!("piko-bar-test-{}.ps1", std::process::id()));
        std::fs::write(&file, FORM).unwrap();
        let mut ps = std::process::Command::new("powershell.exe").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&file).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let (mut say, mut hear) = (ps.stdin.take().unwrap(), std::io::BufReader::new(ps.stdout.take().unwrap()));
        let before = unsafe { GetForegroundWindow() };
        let mut a = app_with_bars();
        let mut bad = Vec::new();
        let hand = crate::edge::test_pointer((0, 0));
        for i in 0..a.menubar.as_ref().unwrap().wins.len() {
            let m = monitor_rect(a.menubar.as_ref().unwrap().wins[i].mon).unwrap();
            let middle = ((m.left + m.right) / 2, (m.top + m.bottom) / 2);
            hand.to(middle);
            for kind in ["max", "tabs", "full", "fulltop"] {
                writeln!(say, "{kind} {} {} {} {}", m.left, m.top, m.right - m.left, m.bottom - m.top).unwrap();
                hear.read_line(&mut String::new()).unwrap();
                let hid = run(&mut a, i, 2500, Some(false), true);
                println!("display {i} {kind}: hidden after {hid:?} ms");
                if hid.is_none() {
                    bad.push(format!("{kind} {i}: never hid"));
                }
                for round in 0..3 {
                    for x in [m.left, middle.0 + 300, m.right - 1, m.right - 60] {
                        hand.to((x, m.top));
                        let out = run(&mut a, i, 2500, Some(true), true);
                        // On top of the app, where the pointer is.
                        let h = a.menubar.as_ref().unwrap().wins[i].hwnd;
                        let top = unsafe { WindowFromPoint(POINT { x, y: m.top + 8 }) } == h;
                        let left = run(&mut a, i, 300, Some(false), true);
                        hand.to(middle);
                        let gone = run(&mut a, i, 2500, Some(false), true);
                        println!("  round {round} x {x}: out {out:?} on top {top} gone {gone:?}");
                        if out.is_none_or(|t| t > 800) || !top || left.is_some() || gone.is_none_or(|t| t > 900) {
                            bad.push(format!("{kind} {i} x {x} round {round}: out {out:?} top {top} left early {left:?} gone {gone:?}"));
                        }
                    }
                }
                writeln!(say, "next").unwrap();
            }
        }
        drop(say);
        let _ = ps.wait();
        let _ = std::fs::remove_file(&file);
        release(&mut a);
        unsafe {
            let _ = SetForegroundWindow(before);
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    #[test]
    #[ignore]
    fn native_a_bar_draws_its_items_around_the_notch() {
        let mon = crate::sys::monitors()[0];
        let mut b = create(mon).expect("a bar");
        let theme = std::env::var("PIKO_MB_THEME").unwrap_or_else(|_| "Glass".into());
        let look = crate::dock::theme::surface(&crate::dock::theme::resolve(&theme), true, true, false, false);
        let cfg = MenuBarCfg { on: true, hide: 2, ..Default::default() };
        place(&mut b, &cfg, mon);
        assert!(!b.appbar, "hiding bars reserve nothing");
        b.notch = true;
        b.reveal.snap(0.0);
        reveal(&mut b, true, false);
        let v = View { app: "Character Map".into(), notes: 2, bluetooth: Some(true), dark: true, music: None, privacy: (true, false), monitor: None, clock: clock_text(2), battery: Some((76, false)), volume: (40, false), net: (true, true), lang: Some("EN".into()), tray: 3, look: [0; 9], notch: 102 };
        draw(&mut b, &v, &cfg, look, None);
        let kinds: Vec<Item> = b.hits.iter().map(|h| h.0).collect();
        assert_eq!(kinds, [Item::Start, Item::App, Item::Clock, Item::Notes, Item::Privacy, Item::Control, Item::Search, Item::Battery, Item::Network, Item::Volume, Item::Language, Item::Tray]);
        let mid = b.w / 2.0;
        assert!(b.hits.iter().all(|(_, r)| r[0] + r[2] <= mid - 102.0 || r[0] >= mid + 102.0), "clear of the notch");
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(b.hwnd, &mut r);
            assert!(IsWindowVisible(b.hwnd).as_bool());
        }
        let m = monitor_rect(mon).unwrap();
        assert_eq!((r.left, r.top, r.right), (m.left, m.top, m.right), "along the top of the display");
        assert_eq!(r.bottom - r.top, (HEIGHT * b.scale).round() as i32, "as tall as the closed notch");
        hold_and_drop(b);
    }

    fn hold_and_drop(b: Bar) {
        let hold = std::env::var("PIKO_MB_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(150u64);
        let end = Instant::now() + std::time::Duration::from_millis(hold);
        let mut msg = MSG::default();
        while Instant::now() < end {
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&msg);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let h = b.hwnd;
        drop_bar(b);
        assert!(!unsafe { IsWindow(Some(h)) }.as_bool(), "nothing left");
    }
}
