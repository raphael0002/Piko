//! Custom title bars over other apps' windows: Mac traffic lights and six more presets (`look`).
//!
//! Nothing goes into anyone else's process. For each window whose caption Windows draws, Perch
//! keeps two small windows of its own, both *owned* by it, so Windows keeps them right above it,
//! hides them when it minimizes and destroys them with it:
//!
//! - the **bar**, layered and click-through, laid exactly on the caption. It shows the new bar,
//!   buttons and title; drags, double-clicks, the system menu and Snap reach the real caption.
//! - the **buttons**, an almost invisible window over the button group only: hover, press, and
//!   the system command the window's own button would send (`WM_SYSCOMMAND`). Minimize therefore
//!   runs the dock's genie as usual.
//!
//! On Windows 11 the real caption is tinted to the bar's colour, so a bar trailing a fast drag by
//! a frame shows nothing different underneath. Everything is undone when turned off or on exit.
//!
//! Perch's own design choices:
//! - The engine runs on **its own thread** with its own message loop. A window owned by another
//!   thread's window links the two threads' input; on the UI thread a hung app could then stall the
//!   notch and the dock. Here only the title bars would wait.
//! - Bars are drawn by Direct2D's **software** renderer into a layered window: no second GPU
//!   device for this thread, nothing redrawn while a window only moves.
//! - Window events are queued and coalesced, so a drag that fires hundreds of location changes
//!   moves each bar once per message-loop turn.

pub mod look;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::Duration;

use windows::core::{w, BOOL};
use windows::Win32::Foundation::{CloseHandle, COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_PIXEL_FORMAT, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CAPTION_BUTTON_BOUNDS, DWMWA_CAPTION_COLOR, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

use crate::gfx::{hex, Rgba};
use crate::store::TitlebarCfg;
use look::{Action, Custom, Glyphs, Layout, Op, Shape, Side, State, Style, TitleAlign};

/// Button sizes Settings offers (DIPs; 0 = as the style).
pub const SIZES: [(&str, f32); 5] = [("As the style", 0.0), ("Small", 10.0), ("Medium", 13.0), ("Large", 16.0), ("Extra large", 20.0)];

/// Bar colours Settings offers: (name, light, dark). The first keeps the style's.
pub const BARS: [(&str, u32, u32); 6] = [("As the style", 0, 0), ("Paper", 0xFFFFFF, 0x1F1F1F), ("Graphite", 0xE5E5EA, 0x2C2C2E), ("Midnight", 0x2A2D3E, 0x181926), ("Ocean", 0xDCEBFA, 0x10263F), ("Rose", 0xF7E1E6, 0x3A1F27)];

/// Title text size (DIPs): the Mac's window title.
const TITLE_SIZE: f32 = 13.0;
/// Resting on the zoom button this long opens Snap layouts (Windows 11).
const SNAP_MS: u32 = 650;
const SNAP_TIMER: usize = 1;
const WM_CONF: u32 = WM_APP + 1;
const WM_WAKE: u32 = WM_APP + 2;
/// `DWMWA_COLOR_DEFAULT`: the caption's own colour back.
const COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
const DWMWA_WINDOW_CORNER_PREFERENCE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(33);

/// The settings, as the engine uses them.
#[derive(Clone, Debug, PartialEq)]
pub struct Conf {
    pub style: Style,
    pub excluded: Vec<String>,
    pub tint: bool,
    pub snap: bool,
}

/// The style a configuration asks for (also drawn by the Settings preview).
pub fn style(c: &TitlebarCfg) -> Style {
    fn pick<T: Copy>(i: u8, v: &[Option<T>]) -> Option<T> {
        v.get(i as usize).copied().flatten()
    }
    let bar = BARS.get(c.bar as usize).filter(|_| c.bar > 0).map(|b| (hex(b.1, 1.0), hex(b.2, 1.0)));
    let custom = Custom {
        side: pick(c.side, &[None, Some(Side::Left), Some(Side::Right)]),
        shape: pick(c.shape, &[None, Some(Shape::Circle), Some(Shape::Squircle), Some(Shape::Pill), Some(Shape::Square)]),
        size: SIZES.get(c.size as usize).map(|s| s.1).filter(|s| *s > 0.0),
        glyphs: pick(c.glyphs, &[None, Some(Glyphs::Hover), Some(Glyphs::Always), Some(Glyphs::Never)]),
        title: pick(c.title, &[None, Some(TitleAlign::Left), Some(TitleAlign::Center), Some(TitleAlign::Hidden)]),
        bar,
    };
    Style::preset(c.preset).customized(&custom)
}

impl Conf {
    /// `None` when custom title bars are off.
    pub fn from_cfg(c: &TitlebarCfg) -> Option<Self> {
        c.on.then(|| Self { style: style(c), excluded: c.excluded.clone(), tint: c.tint, snap: c.snap })
    }
}

// ---------------- control from the UI thread ----------------

struct Running {
    thread: u32,
    done: Receiver<()>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
static PENDING: Mutex<Option<Conf>> = Mutex::new(None);
/// Captions tinted right now, so a crash or exit can give their colours back from any thread.
static TINTED: Mutex<Vec<isize>> = Mutex::new(Vec::new());
/// Tests decorate only this process's windows, never the desktop's real ones.
#[cfg(test)]
static TEST_PID: Mutex<Option<u32>> = Mutex::new(None);

/// Applies the settings: starts, restyles or stops the engine.
pub fn configure(cfg: &TitlebarCfg) {
    let Some(conf) = Conf::from_cfg(cfg) else {
        stop();
        return;
    };
    let Ok(mut run) = RUNNING.lock() else { return };
    if let Ok(mut p) = PENDING.lock() {
        *p = Some(conf);
    }
    if run.is_none() {
        let (ready_tx, ready_rx) = channel();
        let (done_tx, done) = channel();
        let spawned = std::thread::Builder::new().name("perch-titlebars".into()).spawn(move || {
            run_engine(|id| {
                let _ = ready_tx.send(id);
            });
            let _ = done_tx.send(());
        });
        let Ok(id) = spawned.map_err(|_| ()).and_then(|_| ready_rx.recv_timeout(Duration::from_secs(2)).map_err(|_| ())) else { return };
        *run = Some(Running { thread: id, done });
    }
    if let Some(r) = run.as_ref() {
        unsafe {
            let _ = PostThreadMessageW(r.thread, WM_CONF, WPARAM(0), LPARAM(0));
        }
    }
}

/// Removes every bar and gives the captions their colours back.
pub fn stop() {
    let Some(r) = RUNNING.lock().ok().and_then(|mut g| g.take()) else { return };
    unsafe {
        let _ = PostThreadMessageW(r.thread, WM_QUIT, WPARAM(0), LPARAM(0));
    }
    // The engine untints and closes its windows on the way out. A window it owns a bar for may
    // hang its thread; never wait on that for long.
    let _ = r.done.recv_timeout(Duration::from_millis(500));
    untint_all();
}

/// Gives every tinted caption its colour back (exit, crash). Safe from any thread.
pub fn untint_all() {
    let Ok(mut t) = TINTED.try_lock() else { return };
    for h in t.drain(..) {
        set_u32(HWND(h as *mut _), DWMWA_CAPTION_COLOR, COLOR_DEFAULT);
        set_u32(HWND(h as *mut _), DWMWA_TEXT_COLOR, COLOR_DEFAULT);
    }
}

// ---------------- the engine thread ----------------

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    /// Window events waiting for the loop (the hook only queues them).
    static QUEUE: RefCell<Vec<(u32, isize)>> = const { RefCell::new(Vec::new()) };
    /// Decorated windows: the hook drops other windows' location changes at once.
    static TRACKED: RefCell<HashSet<isize>> = RefCell::new(HashSet::new());
    static THREAD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn run_engine(ready: impl FnOnce(u32)) {
    let mut msg = MSG::default();
    unsafe {
        // Make the message queue before anyone posts to it.
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        THREAD.set(GetCurrentThreadId());
    }
    ready(THREAD.get());
    let Some(painter) = Painter::new() else { return };
    ENGINE.with(|e| *e.borrow_mut() = Some(Engine::new(painter)));
    loop {
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
            break;
        }
        if msg.hwnd.is_invalid() && msg.message == WM_CONF {
            let conf = PENDING.lock().ok().and_then(|mut p| p.take());
            with_engine(|e| e.configure(conf));
        } else {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        drain();
    }
    // Dropping the engine unhooks, closes every bar and untints.
    ENGINE.with(|e| drop(e.borrow_mut().take()));
}

fn with_engine<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    ENGINE.with(|e| e.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

/// Handles the queued window events, each window's location once per batch.
fn drain() {
    loop {
        let batch = QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()));
        if batch.is_empty() {
            return;
        }
        let mut moved = HashSet::new();
        for (event, h) in batch.into_iter().rev().collect::<Vec<_>>().into_iter().rev() {
            if event == EVENT_OBJECT_LOCATIONCHANGE && !moved.insert(h) {
                continue;
            }
            with_engine(|e| e.on_event(event, h));
        }
    }
}

unsafe extern "system" fn on_win_event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
    if object != OBJID_WINDOW.0 || child != 0 || h.is_invalid() {
        return;
    }
    let raw = h.0 as isize;
    let discovering = matches!(event, EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED);
    if !discovering && !TRACKED.with(|t| t.borrow().contains(&raw)) {
        return;
    }
    let first = QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        q.push((event, raw));
        q.len() == 1
    });
    if first {
        // Out-of-context events arrive inside GetMessage, which then keeps waiting: wake it.
        unsafe {
            let _ = PostThreadMessageW(THREAD.get(), WM_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

/// What the pointer did on a button group.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pointer {
    Move(f32, f32),
    Down(f32, f32),
    Up(f32, f32),
    Leave,
    /// It rested on one button for a while.
    Rest,
}

unsafe extern "system" fn input_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = || ((lp.0 & 0xffff) as i16 as f32, ((lp.0 >> 16) & 0xffff) as i16 as f32);
    let p = match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => Pointer::Move(at().0, at().1),
        WM_LBUTTONDOWN => Pointer::Down(at().0, at().1),
        WM_LBUTTONUP => Pointer::Up(at().0, at().1),
        WM_MOUSELEAVE => Pointer::Leave,
        WM_TIMER if wp.0 == SNAP_TIMER => Pointer::Rest,
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    };
    with_engine(|e| e.on_pointer(h.0 as isize, p));
    LRESULT(0)
}

unsafe extern "system" fn bar_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

// ---------------- reading other windows ----------------

/// Where a window's caption is, read from the system (device pixels).
#[derive(Clone, Copy, Debug)]
struct Facts {
    /// What shows of the window (no invisible resize borders).
    visible: RECT,
    /// `GetWindowRect`, which the caption button bounds are relative to.
    window: RECT,
    /// Windows' caption buttons, relative to `window`.
    buttons: RECT,
    /// Top of the client area on screen: the caption ends there.
    client_top: i32,
    scale: f32,
    maximized: bool,
}

impl Facts {
    fn caption(&self) -> i32 {
        self.client_top - self.visible.top
    }
}

fn get<T: Default>(h: HWND, a: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut v = T::default();
    unsafe { DwmGetWindowAttribute(h, a, &mut v as *mut T as *mut _, std::mem::size_of::<T>() as u32) }.ok()?;
    Some(v)
}

fn set_u32(h: HWND, a: DWMWINDOWATTRIBUTE, v: u32) -> bool {
    // Works across processes, like the genie's transitions switch; a closed window just fails.
    unsafe { DwmSetWindowAttribute(h, a, &v as *const u32 as *const _, 4) }.is_ok()
}

fn facts(h: HWND) -> Option<Facts> {
    unsafe {
        if !IsWindow(Some(h)).as_bool() || IsIconic(h).as_bool() {
            return None;
        }
        let mut window = RECT::default();
        GetWindowRect(h, &mut window).ok()?;
        let mut origin = POINT::default();
        if !ClientToScreen(h, &mut origin).as_bool() {
            return None;
        }
        Some(Facts {
            visible: get(h, DWMWA_EXTENDED_FRAME_BOUNDS).unwrap_or(window),
            window,
            buttons: get(h, DWMWA_CAPTION_BUTTON_BOUNDS).unwrap_or_default(),
            client_top: origin.y,
            scale: GetDpiForWindow(h).max(96) as f32 / 96.0,
            maximized: IsZoomed(h).as_bool(),
        })
    }
}

fn cloaked(h: HWND) -> bool {
    get::<u32>(h, DWMWA_CLOAKED).is_some_and(|c| c != 0)
}

fn shown(h: HWND) -> bool {
    (unsafe { IsWindowVisible(h).as_bool() }) && !cloaked(h)
}

fn class_of(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

fn title_of(h: HWND) -> String {
    // For another process's window this reads the stored text; it never waits on the app.
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// Runs elevated (or can't be asked): a normal process may not command its windows.
fn elevated(pid: u32) -> bool {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true };
        let mut tok = HANDLE::default();
        let opened = OpenProcessToken(p, TOKEN_QUERY, &mut tok).is_ok();
        let _ = CloseHandle(p);
        if !opened {
            return true;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut n = 0u32;
        let read = GetTokenInformation(tok, TokenElevation, Some(&mut e as *mut _ as *mut _), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut n).is_ok();
        let _ = CloseHandle(tok);
        !read || e.TokenIsElevated != 0
    }
}

/// Windows 11 (build 22000 or later): caption tint, rounded corners, Snap layouts.
pub fn win11() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
        let mut buf = [0u16; 16];
        let mut n = (buf.len() * 2) as u32;
        let ok = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), w!("CurrentBuildNumber"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n)) }.is_ok();
        ok && String::from_utf16_lossy(&buf[..(n as usize / 2).saturating_sub(1)]).trim().parse::<u32>().is_ok_and(|b| b >= 22000)
    })
}

fn dark_caption(h: HWND, system_dark: bool) -> bool {
    get::<BOOL>(h, DWMWA_USE_IMMERSIVE_DARK_MODE).map_or(system_dark, |d| d.as_bool())
}

/// Radius of a window's top corners: Windows 11 rounds them unless the app asked otherwise.
fn corner(h: HWND, scale: f32, maximized: bool) -> f32 {
    if maximized || !win11() {
        return 0.0;
    }
    match get::<u32>(h, DWMWA_WINDOW_CORNER_PREFERENCE) {
        Some(1) => 0.0,           // DWMWCP_DONOTROUND
        Some(3) => 4.0 * scale,   // DWMWCP_ROUNDSMALL
        _ => 8.0 * scale,
    }
}

/// The overlay's place on screen: the whole caption when the style paints the bar (inside the
/// window's 1 px border), or only Windows' buttons, covered by the new ones.
fn bar_rect(f: &Facts, st: &Style) -> RECT {
    let inset = i32::from(!f.maximized);
    let full = RECT { left: f.visible.left + inset, top: f.visible.top + inset, right: f.visible.right - inset, bottom: f.client_top };
    if st.paints_bar() {
        return full;
    }
    RECT { left: (f.window.left + f.buttons.left).max(full.left), right: (f.window.left + f.buttons.right).min(full.right), ..full }
}

/// The button group's window, relative to the bar.
fn cluster_rect(l: &Layout) -> RECT {
    let c = l.cluster;
    RECT { left: c.x.floor() as i32, top: c.y.floor() as i32, right: (c.x + c.w).ceil() as i32, bottom: (c.y + c.h).ceil() as i32 }
}

fn colorref(c: Rgba) -> u32 {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    b(c[0]) | (b(c[1]) << 8) | (b(c[2]) << 16)
}

/// Sends a window the system command its own caption button would.
fn command(target: HWND, a: Action) {
    let code = match a {
        Action::Close => SC_CLOSE,
        Action::Minimize => SC_MINIMIZE,
        Action::Zoom if unsafe { IsZoomed(target) }.as_bool() => SC_RESTORE,
        Action::Zoom => SC_MAXIMIZE,
    };
    unsafe {
        let _ = PostMessageW(Some(target), WM_SYSCOMMAND, WPARAM(code as usize), LPARAM(0));
    }
}

/// Windows 11's Snap layouts for the window in front (Win + Z). Only the user's own hover on the
/// zoom button triggers it, and only for the window in front.
fn snap_layouts() {
    let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
    };
    let keys = [key(VK_LWIN, false), key(VK_Z, false), key(VK_Z, true), key(VK_LWIN, true)];
    unsafe {
        SendInput(&keys, std::mem::size_of::<INPUT>() as i32);
    }
}

// ---------------- drawing ----------------

/// Direct2D's software renderer and DirectWrite: one per engine.
struct Painter {
    factory: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    cap: ID2D1StrokeStyle,
    dwrite: IDWriteFactory,
    /// Title formats by pixel size.
    formats: HashMap<u32, IDWriteTextFormat>,
}

impl Painter {
    fn new() -> Option<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = factory.CreateDCRenderTarget(&props).ok()?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 }, None).ok()?;
            let cap_props = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, ..Default::default() };
            let cap = factory.CreateStrokeStyle(&cap_props, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            Some(Self { factory, rt, brush, cap, dwrite, formats: HashMap::new() })
        }
    }

    fn ink(&self, c: Rgba) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a: c[3] }) };
        &self.brush
    }

    fn format(&mut self, px: f32) -> Option<IDWriteTextFormat> {
        let key = (px * 4.0) as u32;
        if let Some(f) = self.formats.get(&key) {
            return Some(f.clone());
        }
        unsafe {
            let make = |family| self.dwrite.CreateTextFormat(family, None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, px, w!("en-us"));
            let f = make(w!("Segoe UI Variable Text")).or_else(|_| make(w!("Segoe UI"))).ok()?;
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&f) {
                let _ = f.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &sign);
            }
            self.formats.insert(key, f.clone());
            Some(f)
        }
    }

    fn ops(&self, ops: &[Op]) {
        let rt = &self.rt;
        let rr = |r: &look::Rect, radius: f32| D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }, radiusX: radius, radiusY: radius };
        let v = |p: (f32, f32)| Vector2 { X: p.0, Y: p.1 };
        unsafe {
            for op in ops {
                match *op {
                    Op::Bar { r, radius, c } => {
                        // Only the top corners round: draw taller and clip the bottom ones away.
                        rt.PushAxisAlignedClip(&D2D_RECT_F { left: r.x, top: r.y, right: r.x + r.w, bottom: r.y + r.h }, D2D1_ANTIALIAS_MODE_ALIASED);
                        rt.FillRoundedRectangle(&rr(&look::Rect { h: r.h + radius, ..r }, radius), self.ink(c));
                        rt.PopAxisAlignedClip();
                    }
                    Op::Button { r, radius, fill, ring, ring_w } => {
                        if fill[3] > 0.0 {
                            rt.FillRoundedRectangle(&rr(&r, radius), self.ink(fill));
                        }
                        if ring[3] > 0.0 {
                            let i = ring_w / 2.0;
                            let inner = look::Rect { x: r.x + i, y: r.y + i, w: r.w - ring_w, h: r.h - ring_w };
                            rt.DrawRoundedRectangle(&rr(&inner, (radius - i).max(0.0)), self.ink(ring), ring_w, None);
                        }
                    }
                    Op::Line { from, to, w, c } => rt.DrawLine(v(from), v(to), self.ink(c), w, &self.cap),
                    Op::Tri { pts, c } => {
                        let Ok(g) = self.factory.CreatePathGeometry() else { continue };
                        let Ok(sink) = g.Open() else { continue };
                        sink.BeginFigure(v(pts[0]), D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddLine(v(pts[1]));
                        sink.AddLine(v(pts[2]));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        if sink.Close().is_ok() {
                            rt.FillGeometry(&g, self.ink(c), None);
                        }
                    }
                    Op::Box { at, half, w, c } => {
                        let r = D2D_RECT_F { left: at.0 - half, top: at.1 - half, right: at.0 + half, bottom: at.1 + half };
                        rt.DrawRectangle(&r, self.ink(c), w, None);
                    }
                }
            }
        }
    }
}

/// A 32-bit premultiplied bitmap the bar is drawn into, kept while its size holds.
struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            Some(Self { dc, bmp, old, w, h })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

// ---------------- one decorated window ----------------

struct Decor {
    target: HWND,
    bar: HWND,
    input: HWND,
    /// The bar's place on screen while shown.
    placed: Option<RECT>,
    /// Put right above the window it decorates (once per showing; Windows keeps it there).
    stacked: bool,
    layout: Option<Layout>,
    state: State,
    text: String,
    /// What the bar shows: skip painting the same frame twice.
    drawn: Option<(i32, i32, State, String)>,
    surface: Option<Surface>,
    /// The colour the real caption was tinted, if it was.
    tinted: Option<u32>,
    tracking: bool,
}

fn register(class: windows::core::PCWSTR, proc_: WNDPROC) {
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW { lpfnWndProc: proc_, hInstance: inst.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() };
        RegisterClassW(&wc); // a second registration fails harmlessly
    }
}

fn create(class: windows::core::PCWSTR, owner: HWND, click_through: bool) -> Option<HWND> {
    let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    if click_through {
        ex |= WS_EX_TRANSPARENT;
    }
    // The owner may belong to another process: ownership only ties stacking, hiding and lifetime.
    unsafe { CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, 0, 0, Some(owner), None, GetModuleHandleW(None).ok().map(|m| m.into()), None).ok() }
}

impl Decor {
    fn new(target: HWND) -> Option<Self> {
        let bar = create(w!("PerchTitlebar"), target, true)?;
        let Some(input) = create(w!("PerchTitlebarButtons"), bar, false) else {
            unsafe {
                let _ = DestroyWindow(bar);
            }
            return None;
        };
        // Almost invisible, yet it takes the pointer (fully transparent layered windows don't).
        unsafe {
            let _ = SetLayeredWindowAttributes(input, COLORREF(0), 1, LWA_ALPHA);
        }
        Some(Self { target, bar, input, placed: None, stacked: false, layout: None, state: State::default(), text: title_of(target), drawn: None, surface: None, tinted: None, tracking: false })
    }

    fn hide(&mut self) {
        if self.placed.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.input, SW_HIDE);
                let _ = ShowWindow(self.bar, SW_HIDE);
            }
        }
        self.stacked = false;
    }

    /// Follows the window: moves, resizes and repaints as needed.
    fn place(&mut self, p: &mut Painter, conf: &Conf, active: bool, system_dark: bool) {
        let Some(f) = facts(self.target).filter(|_| shown(self.target)) else {
            self.hide();
            return;
        };
        // Full screen, or a dropped caption: keep the record, show nothing until it's back.
        if f.caption() < (16.0 * f.scale) as i32 {
            self.hide();
            return;
        }
        let st = &conf.style;
        let r = bar_rect(&f, st);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        if w <= 0 || h <= 0 {
            self.hide();
            return;
        }
        let style = unsafe { GetWindowLongW(self.target, GWL_STYLE) } as u32;
        self.state = State {
            active,
            dark: dark_caption(self.target, system_dark),
            maximized: f.maximized,
            corner: corner(self.target, f.scale, f.maximized),
            no_minimize: style & WS_MINIMIZEBOX.0 == 0,
            no_zoom: style & WS_MAXIMIZEBOX.0 == 0,
            ..self.state
        };
        self.tint(conf);
        let resized = self.placed.is_none_or(|old| old.right - old.left != w || old.bottom - old.top != h);
        if !self.paint(p, st, r, f.scale) && resized {
            self.hide();
            return;
        }
        let Some(lay) = self.layout else { return };
        let c = cluster_rect(&lay);
        unsafe {
            let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
            if self.stacked {
                if self.placed != Some(r) {
                    let _ = SetWindowPos(self.bar, None, r.left, r.top, w, h, flags | SWP_NOZORDER | SWP_NOREDRAW);
                }
                let _ = SetWindowPos(self.input, None, r.left + c.left, r.top + c.top, c.right - c.left, c.bottom - c.top, flags | SWP_NOZORDER);
            } else {
                // Right above the window: below whatever was above it. Afterwards Windows keeps
                // owned windows above their owner.
                let above = GetWindow(self.target, GW_HWNDPREV).ok().filter(|a| *a != self.bar && *a != self.input);
                let _ = SetWindowPos(self.bar, Some(above.unwrap_or(HWND_TOP)), r.left, r.top, w, h, flags);
                let _ = SetWindowPos(self.input, Some(GetWindow(self.bar, GW_HWNDPREV).ok().filter(|a| *a != self.input).unwrap_or(HWND_TOP)), r.left + c.left, r.top + c.top, c.right - c.left, c.bottom - c.top, flags);
                self.stacked = true;
            }
        }
        self.placed = Some(r);
    }

    /// Gives the real caption the bar's colour (Windows 11).
    fn tint(&mut self, conf: &Conf) {
        if !conf.tint || !win11() {
            self.untint();
            return;
        }
        let c = colorref(self.state.bar(&conf.style));
        if self.tinted == Some(c) {
            return;
        }
        if set_u32(self.target, DWMWA_CAPTION_COLOR, c) {
            // Over a painted bar, the real title would only show while the bar trails a drag.
            if conf.style.paints_bar() {
                set_u32(self.target, DWMWA_TEXT_COLOR, c);
            }
            if self.tinted.is_none() {
                if let Ok(mut t) = TINTED.lock() {
                    t.push(self.target.0 as isize);
                }
            }
            self.tinted = Some(c);
        }
    }

    fn untint(&mut self) {
        if self.tinted.take().is_some() {
            set_u32(self.target, DWMWA_CAPTION_COLOR, COLOR_DEFAULT);
            set_u32(self.target, DWMWA_TEXT_COLOR, COLOR_DEFAULT);
            if let Ok(mut t) = TINTED.lock() {
                t.retain(|h| *h != self.target.0 as isize);
            }
        }
    }

    /// Draws the bar at `r` (screen) if anything changed, and shows it there. False if it can't.
    fn paint(&mut self, p: &mut Painter, st: &Style, r: RECT, scale: f32) -> bool {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let key = (w, h, self.state, self.text.clone());
        if self.drawn.as_ref() == Some(&key) {
            return true;
        }
        if self.surface.as_ref().is_none_or(|s| s.w != w || s.h != h) {
            self.surface = Surface::new(w, h);
        }
        let Some(s) = &self.surface else { return false };
        let lay = look::layout(st, w as f32, h as f32, scale);
        let ops = look::paint(st, &lay, &self.state, w as f32, h as f32);
        let bounds = RECT { left: 0, top: 0, right: w, bottom: h };
        let title_ink = self.state.title(st);
        let fmt = (st.paints_bar() && st.title != TitleAlign::Hidden && !self.text.trim().is_empty()).then(|| p.format(TITLE_SIZE * scale)).flatten();
        unsafe {
            if p.rt.BindDC(s.dc, &bounds).is_err() {
                return false;
            }
            p.rt.BeginDraw();
            p.rt.Clear(Some(&D2D1_COLOR_F::default()));
            p.ops(&ops);
            if let Some(f) = fmt {
                let wide: Vec<u16> = self.text.encode_utf16().collect();
                if let Ok(tl) = p.dwrite.CreateTextLayout(&wide, &f, lay.title.w.max(1.0), h as f32) {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    let _ = tl.GetMetrics(&mut m);
                    if let Some(x) = lay.title_x(st.title, w as f32, m.widthIncludingTrailingWhitespace) {
                        let ink = [title_ink[0], title_ink[1], title_ink[2], if self.state.active { 1.0 } else { 0.85 }];
                        p.rt.DrawTextLayout(Vector2 { X: x, Y: ((h as f32 - m.height) / 2.0).round() }, &tl, p.ink(ink), D2D1_DRAW_TEXT_OPTIONS_CLIP);
                    }
                }
            }
            if p.rt.EndDraw(None, None).is_err() {
                return false;
            }
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            let at = POINT { x: r.left, y: r.top };
            let size = SIZE { cx: w, cy: h };
            if UpdateLayeredWindow(self.bar, None, Some(&at), Some(&size), Some(s.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA).is_err() {
                return false;
            }
        }
        self.layout = Some(lay);
        self.drawn = Some(key);
        true
    }
}

impl Drop for Decor {
    fn drop(&mut self) {
        self.untint();
        TRACKED.with(|t| t.borrow_mut().remove(&(self.target.0 as isize)));
        unsafe {
            let _ = KillTimer(Some(self.input), SNAP_TIMER);
            // Already gone if the window it decorates closed (owned windows go with their owner).
            let _ = DestroyWindow(self.input);
            let _ = DestroyWindow(self.bar);
        }
    }
}

// ---------------- the engine ----------------

struct Engine {
    conf: Option<Conf>,
    decors: HashMap<isize, Decor>,
    /// Windows looked at and left alone, until they show again or the settings change.
    rejected: HashSet<isize>,
    hooks: Vec<HWINEVENTHOOK>,
    foreground: isize,
    painter: Painter,
    /// Perch runs elevated: then it may decorate elevated windows too.
    me_elevated: bool,
    system_dark: bool,
}

impl Engine {
    fn new(painter: Painter) -> Self {
        register(w!("PerchTitlebar"), Some(bar_proc));
        register(w!("PerchTitlebarButtons"), Some(input_proc));
        let me_elevated = elevated(unsafe { GetCurrentProcessId() });
        Self { conf: None, decors: HashMap::new(), rejected: HashSet::new(), hooks: Vec::new(), foreground: 0, painter, me_elevated, system_dark: crate::quick::dark_mode() }
    }

    fn configure(&mut self, conf: Option<Conf>) {
        if conf == self.conf {
            return;
        }
        self.conf = conf;
        // A new look for every bar; the exclusions may have changed too.
        self.decors.clear();
        self.rejected.clear();
        if self.conf.is_none() {
            self.unhook();
            return;
        }
        if self.hooks.is_empty() {
            self.hook();
        }
        self.foreground = unsafe { GetForegroundWindow() }.0 as isize;
        self.system_dark = crate::quick::dark_mode();
        for h in top_level_windows() {
            self.consider(h);
        }
    }

    fn hook(&mut self) {
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ];
        for (a, b) in ranges {
            let h = unsafe { SetWinEventHook(a, b, None, Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
            if !h.is_invalid() {
                self.hooks.push(h);
            }
        }
    }

    fn unhook(&mut self) {
        for h in self.hooks.drain(..) {
            unsafe {
                let _ = UnhookWinEvent(h);
            }
        }
    }

    /// Decorates the window if it qualifies, and places its bar.
    fn consider(&mut self, raw: isize) {
        let Some(conf) = &self.conf else { return };
        if self.decors.contains_key(&raw) || self.rejected.contains(&raw) {
            return;
        }
        let h = HWND(raw as *mut _);
        if !shown(h) {
            return; // looked at again when it shows
        }
        let Some(f) = facts(h) else { return };
        let pid = pid_of(h);
        #[cfg(test)]
        if TEST_PID.lock().ok().and_then(|g| *g).is_some_and(|only| only != pid) {
            return;
        }
        if pid == unsafe { GetCurrentProcessId() } || (!self.me_elevated && elevated(pid)) {
            self.rejected.insert(raw);
            return;
        }
        let class = class_of(h);
        let exe = crate::sys::pid_exe(pid).map(|p| p.rsplit('\\').next().unwrap_or_default().to_string()).unwrap_or_default();
        let c = look::Candidate {
            style: unsafe { GetWindowLongW(h, GWL_STYLE) } as u32,
            ex_style: unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32,
            class: &class,
            exe: &exe,
            caption: f.caption(),
            buttons_w: f.buttons.right - f.buttons.left,
            scale: f.scale,
        };
        if look::judge(&c, &conf.excluded).is_err() {
            self.rejected.insert(raw);
            return;
        }
        let Some(mut d) = Decor::new(h) else {
            self.rejected.insert(raw);
            return;
        };
        TRACKED.with(|t| t.borrow_mut().insert(raw));
        d.place(&mut self.painter, conf, raw == self.foreground, self.system_dark);
        self.decors.insert(raw, d);
    }

    fn replace(&mut self, raw: isize) {
        let active = raw == self.foreground;
        if let (Some(conf), Some(d)) = (&self.conf, self.decors.get_mut(&raw)) {
            d.place(&mut self.painter, conf, active, self.system_dark);
        }
    }

    fn on_event(&mut self, event: u32, raw: isize) {
        if self.conf.is_none() {
            return;
        }
        match event {
            EVENT_SYSTEM_FOREGROUND => {
                let before = std::mem::replace(&mut self.foreground, raw);
                // The cheapest moment to notice a light/dark switch.
                self.system_dark = crate::quick::dark_mode();
                if before != raw {
                    self.replace(before);
                }
                if self.decors.contains_key(&raw) {
                    self.replace(raw);
                } else {
                    self.consider(raw);
                }
            }
            EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => {
                if self.decors.contains_key(&raw) {
                    self.replace(raw);
                } else {
                    self.rejected.remove(&raw);
                    self.consider(raw);
                }
            }
            EVENT_OBJECT_DESTROY => {
                self.decors.remove(&raw);
                self.rejected.remove(&raw);
            }
            EVENT_OBJECT_HIDE | EVENT_OBJECT_CLOAKED => {
                if let Some(d) = self.decors.get_mut(&raw) {
                    d.hide();
                }
            }
            EVENT_OBJECT_NAMECHANGE => {
                if let Some(d) = self.decors.get_mut(&raw) {
                    let t = title_of(d.target);
                    if t != d.text {
                        d.text = t;
                        self.replace(raw);
                    }
                }
            }
            // Moves, resizes, minimize and restore.
            _ => self.replace(raw),
        }
    }

    fn on_pointer(&mut self, input: isize, p: Pointer) {
        let Some(conf) = &self.conf else { return };
        let Some(d) = self.decors.values_mut().find(|d| d.input.0 as isize == input) else { return };
        let (Some(lay), Some(bar)) = (d.layout, d.placed) else { return };
        let c = cluster_rect(&lay);
        let before = d.state;
        let hit = |x: f32, y: f32| lay.hit(x + c.left as f32, y + c.top as f32).filter(|a| before.enabled(*a));
        let snap_ok = conf.snap && win11();
        match p {
            Pointer::Move(x, y) => {
                if !d.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: d.input, dwHoverTime: 0 };
                    d.tracking = unsafe { TrackMouseEvent(&mut t) }.is_ok();
                }
                // A press whose release went elsewhere is over.
                if d.state.pressed.is_some() && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } >= 0 {
                    d.state.pressed = None;
                }
                d.state.in_cluster = true;
                let now = hit(x, y);
                if d.state.hover != now {
                    d.state.hover = now;
                    unsafe {
                        if now == Some(Action::Zoom) && snap_ok {
                            SetTimer(Some(d.input), SNAP_TIMER, SNAP_MS, None);
                        } else {
                            let _ = KillTimer(Some(d.input), SNAP_TIMER);
                        }
                    }
                }
            }
            Pointer::Down(x, y) => {
                d.state.pressed = hit(x, y);
                if d.state.pressed.is_some() {
                    unsafe {
                        SetCapture(d.input);
                    }
                }
            }
            Pointer::Up(x, y) => {
                let pressed = d.state.pressed.take();
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = KillTimer(Some(d.input), SNAP_TIMER);
                }
                let now = hit(x, y);
                if let Some(a) = pressed.filter(|a| Some(*a) == now) {
                    command(d.target, a);
                }
            }
            Pointer::Leave => {
                d.tracking = false;
                (d.state.in_cluster, d.state.hover) = (false, None);
                unsafe {
                    let _ = KillTimer(Some(d.input), SNAP_TIMER);
                }
            }
            Pointer::Rest => {
                unsafe {
                    let _ = KillTimer(Some(d.input), SNAP_TIMER);
                }
                if d.state.hover == Some(Action::Zoom) && d.state.pressed.is_none() && unsafe { GetForegroundWindow() } == d.target {
                    snap_layouts();
                }
            }
        }
        if d.state != before {
            d.paint(&mut self.painter, &conf.style, bar, lay.scale);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.unhook();
        self.decors.clear();
    }
}

fn top_level_windows() -> Vec<isize> {
    unsafe extern "system" fn each(h: HWND, lp: LPARAM) -> BOOL {
        unsafe { (*(lp.0 as *mut Vec<isize>)).push(h.0 as isize) };
        BOOL(1)
    }
    let mut v: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_means_no_engine_settings() {
        assert_eq!(Conf::from_cfg(&TitlebarCfg::default()), None);
    }

    #[test]
    fn choices_reach_the_style() {
        let cfg = TitlebarCfg { on: true, preset: 2, side: 1, size: 3, bar: 1, glyphs: 3, title: 3, ..Default::default() };
        let st = Conf::from_cfg(&cfg).unwrap().style;
        assert_eq!(st.side, Side::Left);
        assert_eq!(st.size, 16.0);
        assert_eq!(st.light.bar, Some(hex(0xFFFFFF, 1.0)));
        assert_eq!(st.glyphs, Glyphs::Never);
        assert_eq!(st.title, TitleAlign::Hidden);
        assert!(st.paints_bar());
        // Out-of-range choices fall back to the style's own.
        let odd = style(&TitlebarCfg { side: 9, shape: 9, size: 9, bar: 9, ..Default::default() });
        assert_eq!(odd, Style::preset(0));
    }

    fn facts(maximized: bool) -> Facts {
        Facts {
            visible: RECT { left: 100, top: 50, right: 900, bottom: 650 },
            window: RECT { left: 93, top: 50, right: 907, bottom: 657 },
            buttons: RECT { left: 670, top: 1, right: 807, bottom: 32 },
            client_top: 82,
            scale: 1.0,
            maximized,
        }
    }

    #[test]
    fn a_painted_bar_covers_the_caption_inside_the_border() {
        let b = bar_rect(&facts(false), &Style::preset(0));
        assert_eq!((b.left, b.top, b.right, b.bottom), (101, 51, 899, 82));
        let m = bar_rect(&facts(true), &Style::preset(0));
        assert_eq!((m.left, m.top), (100, 50));
    }

    #[test]
    fn right_side_presets_cover_only_the_system_buttons() {
        let b = bar_rect(&facts(false), &Style::preset(2));
        assert_eq!((b.left, b.right), (93 + 670, 899));
    }

    #[test]
    fn colours_become_colorrefs() {
        assert_eq!(colorref(hex(0x112233, 1.0)), 0x00332211);
    }

    /// Character Map (a classic Win32 window) gets a bar that follows it, its buttons work, and
    /// everything goes when the feature turns off. Only that process is decorated. Needs a desktop.
    #[test]
    #[ignore]
    fn native_charmap_gets_a_bar_that_follows_and_works() {
        unsafe {
            let mut child = std::process::Command::new("charmap.exe").spawn().expect("charmap");
            *TEST_PID.lock().unwrap() = Some(child.id());
            let mut target = HWND::default();
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                target = top_level_windows().into_iter().map(|h| HWND(h as *mut _)).find(|h| pid_of(*h) == child.id() && shown(*h)).unwrap_or_default();
                if !target.is_invalid() {
                    break;
                }
            }
            assert!(!target.is_invalid(), "charmap window");
            std::thread::sleep(Duration::from_millis(300));
            configure(&TitlebarCfg { on: true, ..Default::default() });
            std::thread::sleep(Duration::from_millis(500));
            let bar = FindWindowW(w!("PerchTitlebar"), None).expect("a bar");
            assert_eq!(GetWindow(bar, GW_OWNER).ok(), Some(target));
            let mut r = RECT::default();
            let _ = GetWindowRect(bar, &mut r);
            let f = super::facts(target).unwrap();
            assert_eq!((r.top, r.bottom), (f.visible.top + 1, f.client_top), "the bar covers the caption");
            assert!(IsWindowVisible(bar).as_bool());
            if let Some(ms) = std::env::var("PERCH_TB_HOLD").ok().and_then(|v| v.parse().ok()) {
                std::thread::sleep(Duration::from_millis(ms)); // time for a screenshot
            }
            let _ = SetWindowPos(target, None, f.window.left + 60, f.window.top + 40, 0, 0, SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE);
            std::thread::sleep(Duration::from_millis(250));
            let _ = GetWindowRect(bar, &mut r);
            assert_eq!(r.top, super::facts(target).unwrap().visible.top + 1, "it follows a move");
            // Charmap can't be maximized: its zoom button is greyed and does nothing; close works.
            let input = FindWindowW(w!("PerchTitlebarButtons"), None).expect("buttons");
            let mut ir = RECT::default();
            let _ = GetWindowRect(input, &mut ir);
            let lay = look::layout(&look::Style::preset(0), (r.right - r.left) as f32, (r.bottom - r.top) as f32, f.scale);
            let close = lay.buttons[0].1;
            let (cx, cy) = (r.left + (close.x + close.w / 2.0) as i32 - ir.left, r.top + (close.y + close.h / 2.0) as i32 - ir.top);
            let lp = LPARAM(((cy as isize) << 16) | (cx as isize & 0xffff));
            let _ = PostMessageW(Some(input), WM_LBUTTONDOWN, WPARAM(1), lp);
            let _ = PostMessageW(Some(input), WM_LBUTTONUP, WPARAM(0), lp);
            let mut gone = false;
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(100));
                if child.try_wait().ok().flatten().is_some() {
                    gone = true;
                    break;
                }
            }
            if !gone {
                let _ = child.kill();
            }
            assert!(gone, "the red button closed Character Map");
            stop();
            assert!(FindWindowW(w!("PerchTitlebar"), None).is_err(), "no bars left");
            assert!(TINTED.lock().unwrap().is_empty(), "no caption left tinted");
        }
    }
}
