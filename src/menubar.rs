//! Menu bar: a bar along the top of the screen, the height of the closed notch so the two read as
//! one piece. Left: Start and the name of the app in front (its menu: show in Explorer, minimize,
//! close, quit). Right, from the edge in: the clock, Control Center, battery, volume, network,
//! the keyboard language and search; whatever doesn't fit beside the notch is left out, least
//! important first.
//!
//! Event-driven: what it shows comes from what Perch already watches (volume, network, battery,
//! the keyboard layout) and a foreground hook; one timer ticks on the minute for the clock.
//! Nothing polls.
//!
//! Hiding: "Never" reserves its strip like the taskbar does; "Smart" reserves nothing and steps
//! aside while a maximized window is in front on its display; "Always" stays out of the way. A
//! hidden bar keeps no window on screen at all (a strip at the top would take the clicks meant
//! for maximized windows' close buttons and browser tabs): resting the pointer at the top edge
//! brings it back (see `corners`). Every mode steps aside for full-screen games and video.

use std::cell::Cell;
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
use crate::gfx::{hex, Align, Gfx, Rgba, MEDIUM, SEMIBOLD};
use crate::store::MenuBarCfg;
use crate::theme::ic;

/// Resting the pointer at the top edge of a display whose bar is hidden (from `corners`).
pub const WM_MB_EDGE: u32 = WM_APP + 120;
/// The window in front changed, moved or was maximized (from the foreground hooks).
const WM_MB_FRONT: u32 = WM_APP + 121;
/// The shell's notifications for a bar that reserves its strip.
const WM_MB_APPBAR: u32 = WM_APP + 122;
const T_CLOCK: usize = 1;
const T_HIDE: usize = 2;
/// The pointer left a bar that hides: it goes after this long.
const HIDE_MS: u32 = 450;
/// The closed notch's height: the bar and the notch line up.
const HEIGHT: f32 = crate::app::BAR_H;
const EDGE_PAD: f32 = 8.0;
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
}

pub struct Bars {
    wins: Vec<Bar>,
    /// The app in front: its window and name (Perch's own windows and the shell's don't count).
    front: (isize, String),
    fg_hook: Option<HWINEVENTHOOK>,
    move_hook: Option<(HWINEVENTHOOK, u32)>,
    /// What was last drawn (see `signature`).
    sig: u64,
    /// The app menu, shown once the App is no longer borrowed: (bar, anchor, the window it is about).
    job: Option<(HWND, POINT, isize)>,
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
    /// Brought out by the pointer at the edge (hiding modes).
    peek: bool,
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
    hits: Vec<(Item, [f32; 4])>,
    dirty: bool,
    last: Instant,
}

/// Bars registered as app bars, for the panic hook (their strips must not outlive Perch).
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
        crate::corners::set_edges(Vec::new());
        return;
    }
    let mons: Vec<HMONITOR> = if cfg.displays == 1 { crate::sys::monitors() } else { vec![a.mon] };
    let bars = a.menubar.get_or_insert_with(|| Bars { wins: Vec::new(), front: (0, String::new()), fg_hook: None, move_hook: None, sig: 0, job: None });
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
        bars.fg_hook = hook(EVENT_SYSTEM_FOREGROUND, 0, 0);
    }
    let notch_mon = a.mon;
    let anim = a.anim_ok;
    for b in &mut bars.wins {
        b.notch = b.mon == notch_mon;
        b.fullscreen = crate::sys::fullscreen_on(b.mon, HWND::default());
        place(b, &cfg, notch_mon);
        let want = wants_shown(&cfg, b);
        reveal(b, want, anim);
        b.dirty = true;
    }
    // Hiding bars come back from the top edge.
    let edges = if cfg.hide == 0 { Vec::new() } else { bars.wins.iter().filter_map(|b| edge_strip(b.mon).map(|strip| crate::corners::Edge { hwnd: b.hwnd.0 as isize, strip, msg: WM_MB_EDGE })).collect() };
    crate::corners::set_edges(edges);
    bars.sig = 0;
    front_changed(a);
    arm_clock(a);
}

/// Every bar goes and gives back its strip (quitting, or the bar turned off).
pub fn release(a: &mut App) {
    if let Some(mut bars) = a.menubar.take() {
        for b in bars.wins.drain(..) {
            drop_bar(b);
        }
        for h in [bars.fg_hook.take(), bars.move_hook.take().map(|m| m.0)].into_iter().flatten() {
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
    unsafe {
        let _ = DestroyWindow(b.hwnd);
    }
}

fn create(mon: HMONITOR) -> Option<Bar> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("PerchMenuBar");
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
            peek: false,
            fullscreen: false,
            covered: false,
            appbar: false,
            shown: false,
            tracking: false,
            hot: None,
            pressed: None,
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

/// The display's top row of pixels, where resting the pointer brings a hidden bar back.
fn edge_strip(mon: HMONITOR) -> Option<RECT> {
    monitor_rect(mon).map(|m| RECT { left: m.left, top: m.top, right: m.right, bottom: m.top + 1 })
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

fn wants_shown(cfg: &MenuBarCfg, b: &Bar) -> bool {
    if b.fullscreen {
        return b.peek;
    }
    match cfg.hide {
        1 => !b.covered || b.peek,
        2 => b.peek,
        _ => true,
    }
}

fn reveal(b: &mut Bar, show: bool, anim: bool) {
    let t = if show { 1.0 } else { 0.0 };
    if (b.reveal.target - t).abs() < 0.01 && (b.shown || !show) {
        return;
    }
    if show && !b.shown {
        b.shown = true;
        // Right under the notch (both always on top): over every app, never over the notch.
        let notch = NOTCH.load(Ordering::Relaxed);
        let after = if notch != 0 { HWND(notch as *mut _) } else { HWND_TOPMOST };
        unsafe {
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

fn hook(event: u32, pid: u32, tid: u32) -> Option<HWINEVENTHOOK> {
    let h = unsafe { SetWinEventHook(event, event, None, Some(on_event), pid, tid, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
    (!h.is_invalid()).then_some(h)
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, obj: i32, _: i32, _: u32, _: u32) {
    if event == EVENT_OBJECT_LOCATIONCHANGE && (obj != OBJID_WINDOW.0 || h != unsafe { GetForegroundWindow() }) {
        return; // the caret, the pointer, a control: not the window
    }
    let t = TARGET.load(Ordering::Relaxed);
    if t != 0 && !FRONT_POSTED.swap(true, Ordering::Relaxed) {
        unsafe {
            let _ = PostMessageW(Some(HWND(t as *mut _)), WM_MB_FRONT, WPARAM(0), LPARAM(0));
        }
    }
}

/// The app in front, the displays it fills, and the hook on its moves (only its thread's events:
/// a global location hook would wake Perch on every pointer move).
fn front_changed(a: &mut App) {
    FRONT_POSTED.store(false, Ordering::Relaxed);
    let fg = unsafe { GetForegroundWindow() };
    let names = &a.apps;
    let cfg = a.store.menubar.clone();
    let anim = a.anim_ok;
    let Some(bars) = a.menubar.as_mut() else { return };
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(fg, Some(&mut pid)) };
    if bars.move_hook.is_none_or(|m| m.1 != tid) {
        if let Some((h, _)) = bars.move_hook.take() {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
        if tid != 0 && pid != std::process::id() {
            bars.move_hook = hook(EVENT_OBJECT_LOCATIONCHANGE, pid, tid).map(|h| (h, tid));
        }
    }
    if let Some(name) = app_name(fg, names) {
        bars.front = (fg.0 as isize, name);
    }
    let fg_mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    let zoomed = unsafe { IsZoomed(fg) }.as_bool();
    for b in &mut bars.wins {
        let fs = crate::sys::fullscreen_on(b.mon, HWND::default());
        let covered = fg_mon == b.mon && zoomed;
        if fs != b.fullscreen {
            b.fullscreen = fs;
            place(b, &cfg, HMONITOR::default());
        }
        b.covered = covered;
        let want = wants_shown(&cfg, b);
        reveal(b, want, anim);
    }
}

/// What the menu bar calls the app that owns `h`: its Start menu name, else its program's.
/// `None` for windows that aren't an app's (the desktop, the taskbar, Perch's own).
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
    let app = crate::dock::apps::window_app(h)?;
    if let Some(e) = names.iter().find(|e| crate::dock::apps::matches(&e.id, &app)) {
        return Some(e.name.clone());
    }
    if app.exe.ends_with("\\explorer.exe") {
        return Some("File Explorer".into());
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
    dark: bool,
    /// Half the closed notch's width, in steps of 4 DIPs.
    notch: u32,
}

fn view(a: &App, bars: &Bars) -> View {
    let cfg = &a.store.menubar;
    let battery = (a.battery.0).then_some((a.battery.1, a.battery.2));
    let lang = (cfg.language && crate::sys::layout_count() > 1).then(|| crate::sys::layout_name(a.hkl).1);
    View {
        app: bars.front.1.clone(),
        clock: clock_text(cfg.clock),
        battery: battery.filter(|_| cfg.battery),
        volume: ((a.volume * 100.0).round() as u8, a.muted),
        net: a.net.as_ref().map_or((false, false), |n| (n.online, n.wifi)),
        lang,
        dark: a.dark,
        notch: (a.rest_width() / 2.0 / 4.0).ceil() as u32 * 4,
    }
}

fn signature(v: &View, cfg: &MenuBarCfg) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    (cfg.look, cfg.search, cfg.control, cfg.clock, cfg.battery, cfg.language).hash(&mut h);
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
    if !v.app.is_empty() {
        left.push((Item::App, text(&v.app, SEMIBOLD)));
    }
    let mut right = vec![(Item::Clock, text(&v.clock, MEDIUM))];
    if cfg.control {
        right.push((Item::Control, 32.0));
    }
    if let Some((pct, _)) = v.battery {
        right.push((Item::Battery, if cfg.battery_pct { 40.0 + text(&format!("{pct}%"), MEDIUM) - 20.0 } else { 36.0 }));
    }
    right.push((Item::Volume, 32.0));
    right.push((Item::Network, 32.0));
    if let Some(l) = &v.lang {
        right.push((Item::Language, text(l, MEDIUM)));
    }
    if cfg.search {
        right.push((Item::Search, 32.0));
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

/// The bar's look: (glass, fill, ink, line), by `MenuBarCfg.look`: 0 glass in the system's light or
/// dark, 1 black like the notch, 2 clear over the wallpaper.
fn look(cfg: &MenuBarCfg, dark: bool, transparency: bool, high_contrast: bool) -> (f32, Rgba, Rgba, Rgba) {
    if high_contrast {
        return (0.0, hex(0x000000, 1.0), hex(0xFFFFFF, 1.0), hex(0xFFFFFF, 1.0));
    }
    match (cfg.look, dark) {
        (1, _) => (0.0, hex(0x000000, 1.0), hex(0xFFFFFF, 0.92), hex(0xFFFFFF, 0.08)),
        (2, _) => (0.0, hex(0x000000, 0.0), hex(0xFFFFFF, 0.96), hex(0x000000, 0.0)),
        (_, true) if transparency => (1.0, hex(0x1C1C1E, 0.48), hex(0xFFFFFF, 0.92), hex(0xFFFFFF, 0.07)),
        (_, true) => (0.0, hex(0x1C1C1E, 1.0), hex(0xFFFFFF, 0.92), hex(0xFFFFFF, 0.07)),
        (_, false) if transparency => (1.0, hex(0xF6F6F6, 0.62), hex(0x000000, 0.86), hex(0x000000, 0.08)),
        (_, false) => (0.0, hex(0xF2F2F2, 1.0), hex(0x000000, 0.86), hex(0x000000, 0.08)),
    }
}

fn draw(b: &mut Bar, v: &View, cfg: &MenuBarCfg, style: (bool, bool)) {
    let g = &b.gfx;
    if !g.begin(b.scale) {
        return;
    }
    let (glass, fill, ink, line) = look(cfg, v.dark, style.0, style.1);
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
    let gap = (b.notch).then(|| (b.w / 2.0 - v.notch as f32, b.w / 2.0 + v.notch as f32));
    let (left, right) = items(g, v, cfg);
    let placed = arrange(b.w, gap, &left, &right);
    let clear = cfg.look == 2;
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
        let lit = if b.pressed == Some(it) { 0.2 } else if b.hot == Some(it) { 0.12 } else { 0.0 };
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
            Item::Volume => glyph(if v.volume.1 || v.volume.0 == 0 { ic::MUTE } else { ic::VOLUME }, 15.0),
            Item::Network if !v.net.0 => shadow(&|k| g.icon(ic::WIFI, x + iw / 2.0, cy, 14.0, [k[0], k[1], k[2], k[3] * 0.35])),
            Item::Network => glyph(if v.net.1 { ic::WIFI } else { ic::ETHERNET }, 14.0),
            Item::Search => glyph(ic::SEARCH, 13.0),
            Item::Language => label(v.lang.as_deref().unwrap_or(""), MEDIUM, Align::Center),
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
    let style = (a.transparency, a.high_contrast);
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
        if b.shown && b.reveal.target < 0.5 && b.reveal.value < 0.002 {
            // Tucked away: no window left on screen at all.
            b.shown = false;
            b.hot = None;
            unsafe {
                let _ = ShowWindow(b.hwnd, SW_HIDE);
            }
            continue;
        }
        if b.shown {
            draw(b, &v, &cfg, style);
        }
    }
}

// ---------------- input ----------------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    let r = crate::with_app_pub(|a| on_msg(a, hwnd, msg, wp, lp)).flatten();
    run_job();
    r.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn on_msg(a: &mut App, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_MB_FRONT => {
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
        WM_TIMER if wp.0 == T_CLOCK => {
            if let Some(bars) = a.menubar.as_mut() {
                bars.sig = 0; // the minute changed: draw again
            }
            arm_clock(a);
            return Some(LRESULT(0));
        }
        _ => {}
    }
    let cfg = a.store.menubar.clone();
    let anim = a.anim_ok;
    let bars = a.menubar.as_mut()?;
    let front = bars.front.0;
    let bi = bars.wins.iter().position(|b| b.hwnd == hwnd)?;
    let b = &mut bars.wins[bi];
    let at = |lp: LPARAM| ((lp.0 & 0xffff) as i16 as f32 / b.scale, ((lp.0 >> 16) & 0xffff) as i16 as f32 / b.scale);
    let hit = |b: &Bar, (x, y): (f32, f32)| b.hits.iter().find(|(_, r)| x >= r[0] && x < r[0] + r[2] && y >= r[1] - 4.0 && y < r[1] + r[3] + 4.0).map(|(i, _)| *i);
    match msg {
        WM_MB_EDGE => {
            if !b.peek {
                b.peek = true;
                reveal(b, true, anim);
            }
        }
        WM_MOUSEMOVE => {
            if !b.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                    let _ = KillTimer(Some(hwnd), T_HIDE);
                }
                b.tracking = true;
            }
            let now = hit(b, at(lp));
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
            if b.peek {
                unsafe { SetTimer(Some(hwnd), T_HIDE, HIDE_MS, None) };
            }
        }
        WM_TIMER if wp.0 == T_HIDE => {
            unsafe {
                let _ = KillTimer(Some(hwnd), T_HIDE);
            }
            let mut p = POINT::default();
            let over = unsafe { GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == hwnd };
            if !over && !crate::menu::is_open() {
                b.peek = false;
                let want = wants_shown(&cfg, b);
                reveal(b, want, anim);
            }
        }
        WM_LBUTTONDOWN => {
            b.pressed = hit(b, at(lp));
            b.dirty = true;
        }
        WM_LBUTTONUP => {
            let up = hit(b, at(lp));
            let down = b.pressed.take();
            b.dirty = true;
            if up.is_some() && up == down {
                let it = up.unwrap_or(Item::Start);
                let r = b.hits.iter().find(|(i, _)| *i == it).map(|(_, r)| *r).unwrap_or_default();
                let mut pt = POINT { x: (r[0] * b.scale) as i32, y: ((r[1] + r[3] + 4.0) * b.scale) as i32 };
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
                }
                act(bars, bi, it, pt, front);
            }
        }
        WM_RBUTTONUP => {
            bars.job = Some((hwnd, POINT { x: -1, y: -1 }, 0));
        }
        WM_MOUSEWHEEL => {
            // Scrolling over the bar's volume changes it, like the notch's.
            let mut p = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut p);
            }
            let pt = (p.x as f32 / b.scale, p.y as f32 / b.scale);
            if hit(b, pt) == Some(Item::Volume) {
                let notches = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
                let to = (a.volume + notches * 0.02).clamp(0.0, 1.0);
                if let Some(au) = &a.audio {
                    au.set(to);
                }
            }
        }
        WM_SETCURSOR => {
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
            return Some(LRESULT(1));
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

fn act(bars: &mut Bars, bi: usize, it: Item, pt: POINT, front: isize) {
    use crate::sys::win_chord;
    match it {
        Item::Start => win_chord(None),
        Item::App => bars.job = Some((bars.wins[bi].hwnd, pt, front)),
        Item::Clock => win_chord(Some(VK_N)),
        Item::Control | Item::Volume | Item::Network | Item::Battery => win_chord(Some(VK_A)),
        Item::Language => win_chord(Some(VK_SPACE)),
        Item::Search => win_chord(Some(VK_S)),
    }
}

const M_EXPLORER: u32 = 1;
const M_MINIMIZE: u32 = 2;
const M_CLOSE: u32 = 3;
const M_QUIT: u32 = 4;
const M_SETTINGS: u32 = 5;

/// Menus run their own message loop: shown here, after the App borrow.
fn run_job() {
    let Some(Some((hwnd, pt, front))) = crate::with_app_pub(|a| a.menubar.as_mut().and_then(|m| m.job.take())) else { return };
    let h = HWND(front as *mut _);
    let name = crate::with_app_pub(|a| a.menubar.as_ref().map(|m| m.front.1.clone())).flatten().unwrap_or_default();
    let entries = if front == 0 || pt.x == -1 {
        vec![crate::menu::Entry::item(M_SETTINGS, "Menu bar settings…").icon(ic::SETTINGS)]
    } else {
        let alive = unsafe { IsWindow(Some(h)).as_bool() };
        vec![
            crate::menu::Entry::item(M_EXPLORER, "Show in File Explorer").icon(ic::FOLDER).enabled(alive),
            crate::menu::Entry::item(M_MINIMIZE, "Minimize").icon(ic::REMOVE).enabled(alive),
            crate::menu::Entry::item(M_CLOSE, "Close window").icon(ic::CLOSE).enabled(alive),
            crate::menu::Entry::Sep,
            crate::menu::Entry::item(M_QUIT, format!("Quit {name}")).danger().enabled(alive),
            crate::menu::Entry::Sep,
            crate::menu::Entry::item(M_SETTINGS, "Menu bar settings…").icon(ic::SETTINGS),
        ]
    };
    let chosen = if pt.x == -1 { crate::menu::show(hwnd, entries) } else { crate::menu::show_at(hwnd, entries, pt) };
    unsafe {
        match chosen {
            M_EXPLORER => {
                if let Some(exe) = crate::sys::window_exe(h) {
                    crate::sys::reveal(&exe);
                }
            }
            M_MINIMIZE => {
                let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
            }
            M_CLOSE => {
                let _ = PostMessageW(Some(h), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
            }
            M_QUIT => quit(h),
            M_SETTINGS => crate::settings::open_at(crate::settings::SEC_MENUBAR),
            _ => {}
        }
    }
    // The menu may have been the last thing over a hiding bar.
    crate::with_app_pub(|a| {
        if let Some(b) = a.menubar.as_mut().and_then(|m| m.wins.iter_mut().find(|b| b.hwnd == hwnd)) {
            if b.peek && !b.tracking {
                unsafe { SetTimer(Some(hwnd), T_HIDE, HIDE_MS, None) };
            }
        }
    });
}

/// Asks every window of `h`'s app to close, as its own Quit would (it may ask to save).
fn quit(h: HWND) {
    let Some(app) = crate::dock::apps::window_app(h) else { return };
    let id = crate::dock::apps::identity(&app);
    thread_local! {
        static FOUND: Cell<Vec<isize>> = const { Cell::new(Vec::new()) };
    }
    unsafe extern "system" fn each(w: HWND, _: LPARAM) -> windows::core::BOOL {
        if crate::dock::apps::is_app_window(w) {
            FOUND.with(|f| {
                let mut v = f.take();
                v.push(w.0 as isize);
                f.set(v);
            });
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(0));
    }
    for w in FOUND.with(|f| f.take()) {
        let w = HWND(w as *mut _);
        if crate::dock::apps::window_app(w).is_some_and(|x| crate::dock::apps::identity(&x) == id) {
            unsafe {
                let _ = PostMessageW(Some(w), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
            }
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
    /// nothing is left behind. Needs a desktop. `PERCH_MB_HOLD` (ms) keeps it up for a look,
    /// `PERCH_MB_LOOK` picks the appearance.
    #[test]
    #[ignore]
    fn native_a_bar_draws_its_items_around_the_notch() {
        let mon = crate::sys::monitors()[0];
        let mut b = create(mon).expect("a bar");
        let look = std::env::var("PERCH_MB_LOOK").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let cfg = MenuBarCfg { on: true, hide: 2, look, ..Default::default() };
        place(&mut b, &cfg, mon);
        assert!(!b.appbar, "hiding bars reserve nothing");
        b.notch = true;
        b.reveal.snap(0.0);
        reveal(&mut b, true, false);
        let v = View { app: "Character Map".into(), clock: clock_text(2), battery: Some((76, false)), volume: (40, false), net: (true, true), lang: Some("EN".into()), dark: true, notch: 102 };
        draw(&mut b, &v, &cfg, (true, false));
        let kinds: Vec<Item> = b.hits.iter().map(|h| h.0).collect();
        assert_eq!(kinds, [Item::Start, Item::App, Item::Clock, Item::Control, Item::Battery, Item::Volume, Item::Network, Item::Language, Item::Search]);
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
        let hold = std::env::var("PERCH_MB_HOLD").ok().and_then(|v| v.parse().ok()).unwrap_or(150u64);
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
