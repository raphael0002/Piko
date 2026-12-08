//! Islet's own right-click menu (instead of the plain Win32 one): Windows 11 acrylic with
//! rounded corners as the backdrop, items drawn by Islet, a quick spring-in, hover and
//! keyboard (↑ ↓ Enter Esc). `show` is modal like `TrackPopupMenu`: it returns the chosen id,
//! or 0 when dismissed (Esc, click outside, focus lost).

use std::cell::RefCell;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::gfx::{hex, Align, Gfx, Rgba, MEDIUM, SEMIBOLD};

/// macOS's blue: the hovered item.
const ACCENT: Rgba = hex(0x0A84FF, 1.0);

pub enum Entry {
    /// A choice: a glyph before it (Segoe Fluent Icons), a check after it if `checked`; a
    /// `danger` one (End task, Empty) is red.
    Item { id: u32, label: String, enabled: bool, checked: bool, icon: Option<char>, danger: bool, image: Option<crate::gfx::Image> },
    /// What the menu is about, on top: an image (an app's icon), a title, a line under it.
    Header { title: String, sub: String, image: Option<crate::gfx::Image> },
    /// A search field (see `show_search`): what is typed, or `hint` while empty.
    Search { hint: String },
    Sep,
}

impl Entry {
    pub fn item(id: u32, label: impl Into<String>) -> Self {
        Entry::Item { id, label: label.into(), enabled: true, checked: false, icon: None, danger: false, image: None }
    }
    pub fn check(id: u32, label: impl Into<String>, on: bool) -> Self {
        Entry::Item { id, label: label.into(), enabled: true, checked: on, icon: None, danger: false, image: None }
    }
    /// A section's name: small, not a choice.
    pub fn note(label: impl Into<String>) -> Self {
        Entry::Item { id: 0, label: label.into(), enabled: false, checked: false, icon: None, danger: false, image: None }
    }
    pub fn header(title: impl Into<String>, sub: impl Into<String>, image: Option<crate::gfx::Image>) -> Self {
        Entry::Header { title: title.into(), sub: sub.into(), image }
    }
    pub fn search(hint: impl Into<String>) -> Self {
        Entry::Search { hint: hint.into() }
    }
    pub fn icon(mut self, glyph: char) -> Self {
        if let Entry::Item { icon, .. } = &mut self {
            *icon = Some(glyph);
        }
        self
    }
    /// A picture (an app's icon) where the glyph goes.
    pub fn image(mut self, img: Option<crate::gfx::Image>) -> Self {
        if let Entry::Item { image, .. } = &mut self {
            *image = img;
        }
        self
    }
    pub fn danger(mut self) -> Self {
        if let Entry::Item { danger, .. } = &mut self {
            *danger = true;
        }
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        if let Entry::Item { enabled, .. } = &mut self {
            *enabled = on;
        }
        self
    }
    fn is_note(&self) -> bool {
        matches!(self, Entry::Item { id: 0, enabled: false, .. })
    }
    fn height(&self) -> f32 {
        match self {
            Entry::Sep => SEP,
            Entry::Header { .. } => HEADER,
            Entry::Search { .. } => SEARCH,
            e if e.is_note() => NOTE,
            _ => ITEM,
        }
    }
}

const W: f32 = 280.0;
const ITEM: f32 = 30.0;
const NOTE: f32 = 24.0;
const HEADER: f32 = 54.0;
const SEP: f32 = 9.0;
const PAD: f32 = 6.0;
const SEARCH: f32 = 40.0;
/// Longest search query.
const QUERY_MAX: usize = 40;
/// Rebuilds a search menu's list now and then for a moment after each keystroke: icons asked for
/// while typing come in a little later.
const T_REFRESH: usize = 1;

/// Gives a search menu's entries for what is typed.
type List = Box<dyn FnMut(&str) -> Vec<Entry>>;

struct Menu {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    entries: Vec<Entry>,
    hot: Option<usize>,
    glow: Spring,      // highlight y (in item index units) for a sliding highlight
    appear: Spring,    // 0 → 1 spring-in
    done: Option<u32>, // Some(id) once chosen (0 = dismissed)
    active: bool,      // has had focus (then losing it dismisses)
    last: Instant,
    /// The corner at the cursor (DIPs): the menu grows out of it.
    origin: (f32, f32),
    /// The menu's height (DIPs). A search menu keeps it while its list changes; entries that
    /// don't fit aren't shown.
    h: f32,
    /// A search menu's list and what is typed in its field.
    list: Option<List>,
    query: String,
    typed: Instant,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    /// The last menu's window and graphics, hidden and reused: opening is then just a move and
    /// a redraw (no window, composition target or text setup on the click path).
    static SPARE: RefCell<Vec<(HWND, HWND, Gfx, f32)>> = const { RefCell::new(Vec::new()) };
}

/// The open menu's window, for the low-level hooks (they run on this same thread).
static MENU_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
const WM_MENU_DISMISS: u32 = WM_APP + 90;
/// A key typed into a search menu, from the keyboard hook (wParam: the virtual key). Not a
/// WM_KEYDOWN: the menu's loop would translate that into a WM_CHAR too, typing it twice.
const WM_MENU_TYPE: u32 = WM_APP + 91;

/// A search menu is open: the keyboard hook passes it typing too.
static SEARCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The button-up still to swallow after a click outside closed the menu (0: none).
/// The last choice was made with the right button (see `right_clicked`).
static RIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The item `show`/`show_at` just returned was chosen with a right click: callers that offer a
/// second menu for an item (a tray app's actions) open it at the pointer.
pub fn right_clicked() -> bool {
    RIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

/// How the last menu closed, for a second menu stacked on a held one (see `hold`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Closed {
    /// An item was chosen, or the menu went away for another reason.
    Other,
    /// Esc.
    Esc,
    /// A click outside it, at this screen point (`true`: the right button).
    Outside(POINT, bool),
}

/// The next menu stays on screen if it closes by a right click on an item: a second menu opens
/// beside it (`show_beside`) and the first one comes back (`show_at` again) or goes (`release`).
static HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The next menu opens beside the held one (it leaves that one held): 1 to its right, 2 its left.
static BESIDE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

struct Held {
    hwnd: HWND,
    owner: HWND,
    gfx: Gfx,
    scale: f32,
    /// The app in front before the first menu opened: it gets the foreground back at the end.
    before: HWND,
    /// The right-clicked row's top, in screen pixels.
    row: i32,
}

thread_local! {
    static CLOSED: std::cell::Cell<Closed> = const { std::cell::Cell::new(Closed::Other) };
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

pub fn hold() {
    HOLD.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn closed() -> Closed {
    CLOSED.with(|c| c.get())
}

/// The held menu's window rectangle (screen pixels).
pub fn held_rect() -> Option<RECT> {
    HELD.with(|h| {
        let h = h.borrow();
        let mut r = RECT::default();
        h.as_ref().filter(|h| unsafe { GetWindowRect(h.hwnd, &mut r) }.is_ok()).map(|_| r)
    })
}

/// Hides the held menu (nothing came back to it) and gives the foreground back.
pub fn release() {
    let Some(h) = HELD.with(|h| h.borrow_mut().take()) else { return };
    unsafe {
        let _ = ShowWindow(h.hwnd, SW_HIDE);
        let now = GetForegroundWindow();
        if (now == h.hwnd || now.is_invalid()) && !h.before.is_invalid() && IsWindow(Some(h.before)).as_bool() {
            let _ = SetForegroundWindow(h.before);
        }
    }
    keep_spare(h.hwnd, h.owner, h.gfx, h.scale);
}

/// Keeps a hidden menu window for the next menu (the last one kept is used first). Two at most:
/// a menu and the one stacked beside it.
fn keep_spare(hwnd: HWND, owner: HWND, gfx: Gfx, scale: f32) {
    SPARE.with(|s| {
        let mut s = s.borrow_mut();
        s.push((hwnd, owner, gfx, scale));
        while s.len() > 2 {
            let (old, ..) = s.remove(0);
            let _ = unsafe { DestroyWindow(old) };
        }
    });
}

/// Hands a click at screen point `p` to the held menu: it takes it once shown again (`show_at`).
pub fn click_held(p: POINT, right: bool) {
    HELD.with(|h| {
        let Some(h) = h.borrow().as_ref().map(|h| h.hwnd) else { return };
        let mut c = p;
        unsafe {
            let _ = ScreenToClient(h, &mut c);
            let lp = LPARAM(((c.y as isize & 0xffff) << 16) | (c.x as isize & 0xffff));
            let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), lp);
            let _ = PostMessageW(Some(h), if right { WM_RBUTTONUP } else { WM_LBUTTONUP }, WPARAM(0), lp);
        }
    });
}

/// A second menu beside the held one, level with its right-clicked row, like a submenu: to its
/// right, or its left when there's no room. Returns the chosen id (0 = nothing; see `closed`).
pub fn show_beside(owner: HWND, entries: Vec<Entry>) -> u32 {
    let Some((r, row, scale)) = HELD.with(|h| {
        let h = h.borrow();
        let h = h.as_ref()?;
        let mut r = RECT::default();
        unsafe { GetWindowRect(h.hwnd, &mut r) }.ok()?;
        Some((r, h.row, h.scale))
    }) else {
        return show(owner, entries);
    };
    let mon = unsafe { MonitorFromPoint(POINT { x: r.left, y: r.top }, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(mon, &mut mi) };
    let (pw, gap) = ((W * scale).ceil() as i32, (4.0 * scale).round() as i32);
    let right = r.right + gap + pw <= mi.rcWork.right;
    let x = if right { r.right + gap } else { (r.left - gap - pw).max(mi.rcWork.left) };
    BESIDE.store(if right { 1 } else { 2 }, std::sync::atomic::Ordering::Relaxed);
    show_at(owner, entries, POINT { x, y: row - (PAD * scale).round() as i32 })
}

static EAT_UP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// While the menu is open: any click outside it closes it, wherever it lands, and goes no further
/// (as with the system's menus): neither its press nor its release reaches the dock or another
/// app, so closing the menu never clicks something by accident. Perch's windows never take focus,
/// so mouse capture alone can't see clicks in other apps.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use std::sync::atomic::Ordering::Relaxed;
    if code >= 0 {
        let msg = wp.0 as u32;
        let up = match msg {
            WM_LBUTTONDOWN => WM_LBUTTONUP,
            WM_RBUTTONDOWN => WM_RBUTTONUP,
            WM_MBUTTONDOWN => WM_MBUTTONUP,
            _ => 0,
        };
        if up != 0 {
            let h = HWND(MENU_HWND.load(Relaxed) as _);
            let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
            let mut r = RECT::default();
            if !h.is_invalid() && unsafe { GetWindowRect(h, &mut r) }.is_ok() {
                let p = info.pt;
                if p.x < r.left || p.x >= r.right || p.y < r.top || p.y >= r.bottom {
                    CLOSED.with(|c| c.set(Closed::Outside(p, msg == WM_RBUTTONDOWN)));
                    let _ = unsafe { PostMessageW(Some(h), WM_MENU_DISMISS, WPARAM(0), LPARAM(0)) };
                    EAT_UP.store(up, Relaxed);
                    return LRESULT(1);
                }
            }
        } else if msg != 0 && msg == EAT_UP.load(Relaxed) {
            EAT_UP.store(0, Relaxed);
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Handles waiting messages, and draws a frame of anything else of the app's that moves (the dock
/// under the menu keeps animating). `true` if the app has more frames to draw.
fn pump_and_app_frame() -> bool {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                PostQuitMessage(msg.wParam.0 as i32);
                finish(0);
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    crate::with_app_pub(|a| {
        let more = a.needs_frame();
        if more {
            a.frame();
        }
        more
    })
    .unwrap_or(false)
}

/// A key that types into a search field (no Ctrl, Alt or Windows key held).
fn types(vk: VIRTUAL_KEY) -> bool {
    let held = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
    let text = matches!(vk.0, 0x30..=0x5A | 0x60..=0x69 | 0xBA..=0xE2) || vk == VK_SPACE || vk == VK_BACK;
    text && ![VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(held)
}

/// Esc, arrows and Enter (and typing, in a search menu) drive the menu even when Windows didn't
/// give it focus. Only these keys, only while it's open; everything else passes through untouched.
unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_KEYDOWN {
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let vk = VIRTUAL_KEY(k.vkCode as u16);
        let nav = matches!(vk, VK_ESCAPE | VK_UP | VK_DOWN | VK_RETURN);
        if nav || (SEARCHING.load(std::sync::atomic::Ordering::Relaxed) && types(vk)) {
            let h = HWND(MENU_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
            if !h.is_invalid() && unsafe { GetForegroundWindow() } != h {
                let msg = if nav { WM_KEYDOWN } else { WM_MENU_TYPE };
                let _ = unsafe { PostMessageW(Some(h), msg, WPARAM(vk.0 as usize), LPARAM(0)) };
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

fn layout(entries: &[Entry]) -> (Vec<f32>, f32) {
    let mut ys = Vec::with_capacity(entries.len());
    let mut y = PAD;
    for e in entries {
        ys.push(y);
        y += e.height();
    }
    (ys, y + PAD)
}

/// Show the menu at the cursor; returns the chosen id (0 = nothing).
pub fn show(owner: HWND, entries: Vec<Entry>) -> u32 {
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    show_at(owner, entries, pt)
}

pub fn is_open() -> bool {
    MENU.with(|m| m.borrow().is_some())
}

/// Show the menu at a screen-space anchor.
pub fn show_at(owner: HWND, entries: Vec<Entry>, pt: POINT) -> u32 {
    open(owner, entries, pt, None, String::new()).0
}

/// A menu at the cursor whose entries follow what is typed into its search field
/// (`Entry::Search`, given by `list`): typing goes to the field, Backspace and Esc clear it, and
/// the first result is ready for Enter. Opens with `query` typed; returns the chosen id (0 =
/// nothing) and what was typed. As tall as `list("")` (or `list(query)`, if taller).
pub fn show_search(owner: HWND, query: String, mut list: impl FnMut(&str) -> Vec<Entry> + 'static) -> (u32, String) {
    let mut pt = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pt) };
    let entries = list(&query);
    open(owner, entries, pt, Some(Box::new(list)), query)
}

fn open(owner: HWND, entries: Vec<Entry>, pt: POINT, mut list: Option<List>, query: String) -> (u32, String) {
    RIGHT.store(false, std::sync::atomic::Ordering::Relaxed);
    CLOSED.with(|c| c.set(Closed::Other));
    let hold = HOLD.swap(false, std::sync::atomic::Ordering::Relaxed);
    let beside = BESIDE.swap(0, std::sync::atomic::Ordering::Relaxed);
    if entries.is_empty() || MENU.with(|m| m.borrow().is_some()) {
        return (0, query);
    }
    // The held menu coming back: its window, already showing, with no opening animation.
    let resumed = (beside == 0).then(|| HELD.with(|h| h.borrow_mut().take())).flatten().map(|h| {
        let before = h.before;
        keep_spare(h.hwnd, h.owner, h.gfx, h.scale);
        before
    });
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return (0, query) };
        let class = w!("IsletMenu");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = dx as f32 / 96.0;
        let mut h = layout(&entries).1;
        if let Some(list) = list.as_mut().filter(|_| !query.is_empty()) {
            h = h.max(layout(&list("")).1);
        }
        let (pw, ph) = ((W * scale).ceil() as i32, (h * scale).ceil() as i32);
        // Keep it on screen: open up / left when the cursor is near an edge.
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let wa = mi.rcWork;
        let left = pt.x + pw > wa.right;
        let up = pt.y + ph > wa.bottom;
        let x = if left { (pt.x - pw).max(wa.left) } else { pt.x };
        let y = if up { (pt.y - ph).max(wa.top) } else { pt.y };
        // Grows out of the corner nearest what opened it (a menu beside another: its inner edge).
        let origin = (if left || beside == 2 { W } else { 0.0 }, if up { h } else { 0.0 });
        let spare = SPARE.with(|s| {
            let mut s = s.borrow_mut();
            let i = s.iter().rposition(|(_, o, _, sc)| *o == owner && *sc == scale)?;
            Some(s.remove(i))
        });
        let (hwnd, gfx) = match spare {
            Some((hwnd, _, gfx, _)) => {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_NOACTIVATE);
                if gfx.resize(pw as u32, ph as u32).is_err() {
                    let _ = DestroyWindow(hwnd);
                    return (0, query);
                }
                (hwnd, gfx)
            }
            None => {
                let Ok(hwnd) = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
                    class,
                    w!("Perch menu"),
                    WS_POPUP,
                    x,
                    y,
                    pw,
                    ph,
                    Some(owner),
                    None,
                    Some(inst.into()),
                    None,
                ) else {
                    return (0, query);
                };
                // Real acrylic + Windows 11's rounded corners and soft shadow.
                let dark = windows::core::BOOL(1);
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
                let backdrop = DWMSBT_TRANSIENTWINDOW;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop as *const _ as _, 4);
                let round = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
                let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
                let Ok(gfx) = Gfx::new(hwnd, pw as u32, ph as u32) else {
                    let _ = DestroyWindow(hwnd);
                    return (0, query);
                };
                (hwnd, gfx)
            }
        };
        let first = entries.iter().position(|e| matches!(e, Entry::Item { enabled: true, .. }));
        let mut appear = Spring::new(0.0, 0.002);
        if resumed.is_some() {
            appear.snap(1.0);
        } else {
            appear.to(1.0, anim::spring(0.1, 0.06));
        }
        let searching = list.is_some();
        let typed = !query.is_empty();
        MENU.with(|m| {
            let mut menu = Menu { hwnd, gfx, scale, entries, hot: None, glow: Spring::new(first.unwrap_or(0) as f32, 0.002), appear, done: None, active: false, last: Instant::now(), origin, h, list, query, typed: Instant::now() };
            if typed {
                let first = first_fit(&menu);
                set_hot(&mut menu, first);
            }
            *m.borrow_mut() = Some(menu);
        });
        SEARCHING.store(searching, std::sync::atomic::Ordering::Relaxed);
        // First frame drawn before the window shows: no empty acrylic flash.
        MENU.with(|m| {
            if let Some(m) = m.borrow_mut().as_mut() {
                frame(m);
            }
        });
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        // Given back when the menu closes: the app the user was in stays the one in front.
        let before = resumed.unwrap_or_else(|| GetForegroundWindow());
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        SetCapture(hwnd); // clicks anywhere come here first: outside = dismiss
        MENU_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        let module = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let mh = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0).ok();
        let kh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module, 0).ok();

        // Modal loop: animate while something moves, otherwise sleep in GetMessage.
        let mut msg = MSG::default();
        loop {
            if let Some(id) = MENU.with(|m| m.borrow().as_ref().and_then(|m| m.done)) {
                MENU_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
                // The hook stays until the closing click's release is swallowed too.
                let t0 = Instant::now();
                while EAT_UP.load(std::sync::atomic::Ordering::Relaxed) != 0 && t0.elapsed().as_millis() < 1500 {
                    let held = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| GetAsyncKeyState(k.0 as i32) < 0);
                    if !held {
                        break;
                    }
                    pump_and_app_frame();
                    crate::gfx::wait_vblank();
                }
                EAT_UP.store(0, std::sync::atomic::Ordering::Relaxed);
                SEARCHING.store(false, std::sync::atomic::Ordering::Relaxed);
                let _ = KillTimer(Some(hwnd), T_REFRESH);
                if let Some(h) = mh {
                    let _ = UnhookWindowsHookEx(h);
                }
                if let Some(h) = kh {
                    let _ = UnhookWindowsHookEx(h);
                }
                let _ = ReleaseCapture();
                // Right-clicked an item of a held menu: it stays up for the menu opened beside it.
                if hold && id != 0 && RIGHT.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Some(m) = MENU.with(|m| m.borrow_mut().take()) {
                        let mut r = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut r);
                        let ys = layout(&m.entries).0;
                        let row = r.top + (m.hot.and_then(|i| ys.get(i)).copied().unwrap_or(0.0) * m.scale).round() as i32;
                        HELD.with(|h| *h.borrow_mut() = Some(Held { hwnd, owner, gfx: m.gfx, scale: m.scale, before, row }));
                        return (id, m.query);
                    }
                }
                // A quick fade out (~60 ms) instead of vanishing.
                let t0 = Instant::now();
                MENU.with(|m| {
                    if let Some(m) = m.borrow_mut().as_mut() {
                        m.appear.to(0.0, anim::spring(0.06, 0.0));
                    }
                });
                while t0.elapsed().as_millis() < 60 {
                    if !MENU.with(|m| m.borrow_mut().as_mut().is_some_and(frame)) {
                        break;
                    }
                    pump_and_app_frame();
                    crate::gfx::wait_vblank();
                }
                // Hide and keep the window for next time (destroyed with the app).
                let _ = ShowWindow(hwnd, SW_HIDE);
                // Nothing chosen took the foreground elsewhere: back to the app that had it.
                let now = GetForegroundWindow();
                if (now == hwnd || now.is_invalid()) && !before.is_invalid() && before != hwnd && IsWindow(Some(before)).as_bool() {
                    let _ = SetForegroundWindow(before);
                }
                let mut query = String::new();
                if let Some(m) = MENU.with(|m| m.borrow_mut().take()) {
                    query = m.query;
                    keep_spare(hwnd, owner, m.gfx, m.scale);
                }
                return (id, query);
            }
            // The menu's own frame and the app's (the dock under it keeps moving).
            let menu_moves = MENU.with(|m| m.borrow_mut().as_mut().is_some_and(frame));
            if pump_and_app_frame() || menu_moves {
                crate::gfx::wait_vblank();
                pump_and_app_frame();
            } else if GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                PostQuitMessage(msg.wParam.0 as i32);
                finish(0);
            }
        }
    }
}

fn finish(id: u32) {
    // Never panic on a re-entrant borrow (a frame mid-draw can dispatch sent messages; see
    // `wndproc`): the menu just closes on the next pass instead.
    MENU.with(|m| {
        if let Some(m) = m.try_borrow_mut().ok().as_mut().and_then(|b| b.as_mut()) {
            if m.done.is_none() {
                m.done = Some(id);
            }
        }
    });
}

/// Step springs and draw; true while anything still moves.
fn frame(m: &mut Menu) -> bool {
    let dt = m.last.elapsed().as_secs_f32().min(1.0 / 30.0);
    m.last = Instant::now();
    m.appear.step(dt);
    m.glow.step(dt);
    draw(m);
    !(m.appear.settled() && m.glow.settled())
}

fn draw(m: &Menu) {
    let g = &m.gfx;
    if !g.begin(m.scale) {
        return;
    }
    let ys = layout(&m.entries).0;
    let h = m.h;
    let a = m.appear.value.clamp(0.0, 1.0);
    g.alpha.set(a);
    // Grow out of the corner at the cursor, like iOS and macOS context menus, sliding the way it
    // opens: down from a bar at the top, up from the dock.
    let slide = (1.0 - a) * if m.origin.1 > 0.0 { 8.0 } else { -8.0 };
    let base = g.push_xf(0.92 + 0.08 * a, m.origin.0, m.origin.1, 0.0, slide);
    if let Some(geo) = g
        .geometry(|k| unsafe {
            use windows::Win32::Graphics::Direct2D::Common::*;
            let s = m.scale;
            k.BeginFigure(crate::gfx::v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            k.AddLine(crate::gfx::v2(W * s, 0.0));
            k.AddLine(crate::gfx::v2(W * s, h * s));
            k.AddLine(crate::gfx::v2(0.0, h * s));
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
        .and_then(|p| windows::core::Interface::cast::<windows::Win32::Graphics::Direct2D::ID2D1Geometry>(&p).ok())
    {
        let _ = g.set_shape(&geo, [0.10, 0.10, 0.11, 0.42], 0.0);
    }
    // A light rim, as on frosted glass.
    g.stroke_rrect(0.5, 0.5, W - 1.0, h - 1.0, 8.0, 1.0, hex(0xFFFFFF, 0.09));
    // Sliding highlight under the hovered item, in the accent (red for a destructive one).
    let hot_danger = m.hot.and_then(|i| m.entries.get(i)).is_some_and(|e| matches!(e, Entry::Item { danger: true, .. }));
    if m.hot.is_some() {
        let i = m.glow.value;
        let lo = (i.floor() as usize).min(ys.len() - 1);
        let hi = (lo + 1).min(ys.len() - 1);
        let y = ys[lo] + (ys[hi] - ys[lo]) * i.fract();
        let fill = if hot_danger { hex(0xE5484D, 0.92) } else { [ACCENT[0], ACCENT[1], ACCENT[2], 0.88] };
        g.fill_rrect(PAD, y, W - PAD * 2.0, ITEM, 7.0, fill);
    }
    for (i, e) in m.entries.iter().enumerate().take_while(|(i, _)| fits(m, *i)) {
        let y = ys[i];
        let hot = m.hot == Some(i);
        match e {
            Entry::Sep => g.fill_rect(PAD + 10.0, y + SEP / 2.0, W - PAD * 2.0 - 20.0, 1.0, hex(0xFFFFFF, 0.1)),
            Entry::Search { hint } => {
                let (fx, fy, fw, fh) = (PAD + 4.0, y + 4.0, W - PAD * 2.0 - 8.0, SEARCH - 8.0);
                g.fill_rrect(fx, fy, fw, fh, 8.0, hex(0xFFFFFF, 0.07));
                let rim = if m.query.is_empty() { hex(0xFFFFFF, 0.1) } else { [ACCENT[0], ACCENT[1], ACCENT[2], 0.75] };
                g.stroke_rrect(fx + 0.5, fy + 0.5, fw - 1.0, fh - 1.0, 8.0, 1.0, rim);
                g.icon(crate::theme::ic::SEARCH, fx + 16.0, fy + fh / 2.0, 13.0, hex(0xFFFFFF, 0.55));
                let (tx, tw) = (fx + 32.0, fw - 40.0);
                let shown = if m.query.is_empty() { 0.0 } else { g.measure(&m.query, 13.0, MEDIUM) };
                if m.query.is_empty() {
                    g.text(hint, tx, fy, tw, fh, 13.0, MEDIUM, Align::Left, hex(0xFFFFFF, 0.38));
                } else {
                    g.text(&m.query, tx, fy, tw, fh, 13.0, MEDIUM, Align::Left, hex(0xFFFFFF, 0.96));
                }
                // The caret, after the text: typing goes here.
                g.fill_rect(tx + shown.min(tw) + 1.0, fy + 8.0, 1.5, fh - 16.0, ACCENT);
            }
            Entry::Header { title, sub, image } => {
                let (side, x) = (32.0, PAD + 8.0);
                if let Some(img) = image {
                    g.image(img, x, y + (HEADER - side) / 2.0 - 1.0, side, side, 0.0, 1.0);
                }
                let tx = if image.is_some() { x + side + 10.0 } else { x + 4.0 };
                let tw = W - tx - PAD - 8.0;
                g.text(title, tx, y + 8.0, tw, 20.0, 13.5, SEMIBOLD, Align::Left, hex(0xFFFFFF, 0.96));
                g.text(sub, tx, y + 27.0, tw, 16.0, 11.5, MEDIUM, Align::Left, hex(0xFFFFFF, 0.5));
            }
            e if e.is_note() => {
                if let Entry::Item { label, .. } = e {
                    g.text(label, PAD + 12.0, y + 6.0, W - PAD * 2.0 - 24.0, NOTE - 6.0, 11.0, SEMIBOLD, Align::Left, hex(0xFFFFFF, 0.42));
                }
            }
            Entry::Item { label, enabled, checked, icon, danger, image, .. } => {
                let (text, tab) = label.split_once('\t').unwrap_or((label.as_str(), ""));
                let c = match (hot, *enabled, *danger) {
                    (true, ..) => hex(0xFFFFFF, 1.0),
                    (_, false, _) => hex(0xFFFFFF, 0.34),
                    (_, _, true) => hex(0xFF6961, 1.0),
                    _ => hex(0xFFFFFF, 0.93),
                };
                if let Some(img) = image {
                    g.image(img, PAD + 8.0, y + (ITEM - 18.0) / 2.0, 18.0, 18.0, 0.0, if *enabled { 1.0 } else { 0.4 });
                } else if let Some(glyph) = icon {
                    let ic = if hot || *danger { c } else { hex(0xFFFFFF, if *enabled { 0.72 } else { 0.3 }) };
                    g.icon(*glyph, PAD + 17.0, y + ITEM / 2.0, 14.0, ic);
                }
                let right = if *checked { 30.0 } else { 12.0 };
                g.text(text, PAD + 34.0, y, W - PAD * 2.0 - 34.0 - right, ITEM, 13.0, MEDIUM, Align::Left, c);
                if *checked {
                    g.icon(crate::theme::ic::CHECK, W - PAD - 17.0, y + ITEM / 2.0, 12.0, if hot { c } else { ACCENT });
                } else if !tab.is_empty() {
                    g.text(tab, PAD + 34.0, y, W - PAD * 2.0 - 46.0, ITEM, 11.5, SEMIBOLD, Align::Right, hex(0xFFFFFF, if hot { 0.8 } else { 0.4 }));
                }
            }
        }
    }
    g.set_xf(base);
    g.alpha.set(1.0);
    let _ = g.end();
}

/// Entry `i` is inside the menu's height (a search menu's long list is cut off).
fn fits(m: &Menu, i: usize) -> bool {
    let ys = layout(&m.entries[..=i.min(m.entries.len().saturating_sub(1))]).0;
    m.entries.get(i).is_some_and(|e| ys[i] + e.height() <= m.h - PAD + 0.5)
}

/// The first choice shown.
fn first_fit(m: &Menu) -> Option<usize> {
    m.entries.iter().enumerate().position(|(i, e)| matches!(e, Entry::Item { enabled: true, .. }) && fits(m, i))
}

fn item_at(m: &Menu, y: f32) -> Option<usize> {
    let (ys, _) = layout(&m.entries);
    m.entries.iter().enumerate().position(|(i, e)| matches!(e, Entry::Item { enabled: true, .. }) && y >= ys[i] && y < ys[i] + e.height() && fits(m, i))
}

fn move_hot(m: &mut Menu, dir: i32) {
    let n = m.entries.len() as i32;
    let mut i = m.hot.map(|h| h as i32).unwrap_or(if dir > 0 { -1 } else { n });
    for _ in 0..n {
        i = (i + dir).rem_euclid(n);
        if matches!(m.entries[i as usize], Entry::Item { enabled: true, .. }) && fits(m, i as usize) {
            set_hot(m, Some(i as usize));
            return;
        }
    }
}

fn set_hot(m: &mut Menu, h: Option<usize>) {
    if h != m.hot {
        if let Some(i) = h {
            if m.hot.is_none() {
                m.glow.snap(i as f32); // first highlight appears in place
            } else {
                m.glow.to(i as f32, anim::spring(0.07, 0.0));
            }
        }
        m.hot = h;
    }
}

/// The query changed: the list follows, its first result ready for Enter.
fn requery(m: &mut Menu) {
    let Some(list) = m.list.as_mut() else { return };
    m.entries = list(&m.query);
    m.typed = Instant::now();
    m.hot = None;
    let first = if m.query.is_empty() { None } else { first_fit(m) };
    set_hot(m, first);
    unsafe { SetTimer(Some(m.hwnd), T_REFRESH, 250, None) };
}

/// Types `c` (or Backspace / Ctrl+Backspace) into the search field.
fn type_char(m: &mut Menu, c: char) {
    match c {
        '\u{8}' => {
            m.query.pop();
        }
        '\u{7F}' => m.query.clear(),
        c if !c.is_control() && m.query.chars().count() < QUERY_MAX => m.query.extend(c.to_lowercase()),
        _ => return,
    }
    requery(m);
}

fn choose(m: &Menu) -> u32 {
    match m.hot.and_then(|i| m.entries.get(i)) {
        Some(Entry::Item { id, enabled: true, .. }) => *id,
        _ => 0,
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let handled = MENU.with(|cell| {
        // Busy drawing: a message sent from another process (PrintWindow, accessibility) can
        // arrive inside a COM call mid-frame. Let Windows handle it rather than abort.
        let mut b = cell.try_borrow_mut().ok()?;
        let m = b.as_mut()?;
        if m.hwnd != hwnd {
            return None;
        }
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / m.scale;
        match msg {
            WM_MOUSEMOVE => {
                let h = item_at(m, y);
                set_hot(m, h);
                frame(m);
                Some(LRESULT(0))
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(h) = item_at(m, y) {
                    m.hot = Some(h);
                    RIGHT.store(msg == WM_RBUTTONUP, std::sync::atomic::Ordering::Relaxed);
                    m.done = Some(choose(m));
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                let search = m.list.is_some();
                match VIRTUAL_KEY(wp.0 as u16) {
                    VK_DOWN => move_hot(m, 1),
                    VK_UP => move_hot(m, -1),
                    VK_RETURN => m.done = Some(choose(m)),
                    VK_SPACE if !search => m.done = Some(choose(m)),
                    // Esc clears what was typed first, then closes.
                    VK_ESCAPE if search && !m.query.is_empty() => {
                        m.query.clear();
                        requery(m);
                    }
                    VK_ESCAPE => {
                        CLOSED.with(|c| c.set(Closed::Esc));
                        m.done = Some(0)
                    }
                    _ => {}
                }
                frame(m);
                Some(LRESULT(0))
            }
            // From the keyboard hook (the menu isn't in front, so no WM_CHAR comes): the key's
            // character, typed here.
            WM_MENU_TYPE if m.list.is_some() => {
                let vk = VIRTUAL_KEY(wp.0 as u16);
                let c = if vk == VK_BACK { 8 } else { (unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_CHAR) }) & 0xFFFF };
                if let Some(c) = char::from_u32(c) {
                    type_char(m, c);
                    frame(m);
                }
                Some(LRESULT(0))
            }
            WM_CHAR if m.list.is_some() => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    type_char(m, c);
                    frame(m);
                }
                Some(LRESULT(0))
            }
            // Icons asked for while typing arrive: shown once in.
            WM_TIMER if wp.0 == T_REFRESH => {
                if m.typed.elapsed().as_secs() >= 2 {
                    let _ = unsafe { KillTimer(Some(hwnd), T_REFRESH) };
                } else if let Some(list) = m.list.as_mut() {
                    m.entries = list(&m.query);
                    if m.hot.is_some_and(|i| !matches!(m.entries.get(i), Some(Entry::Item { enabled: true, .. }))) {
                        m.hot = None;
                    }
                    draw(m);
                }
                Some(LRESULT(0))
            }
            // A click outside (the menu holds the mouse capture): dismiss, like a system menu.
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let x = (lp.0 & 0xffff) as i16 as f32 / m.scale;
                if x < 0.0 || x > W || y < 0.0 || y > m.h {
                    m.done.get_or_insert(0);
                }
                Some(LRESULT(0))
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xffff) as u32 == WA_INACTIVE {
                    // Alt+Tab or another window took over, but only once we actually had focus
                    // (Windows may refuse focus to a menu opened without fresh user input).
                    if m.active {
                        m.done.get_or_insert(0);
                    }
                } else {
                    m.active = true;
                }
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED if m.done.is_none() && HWND(lp.0 as _) != hwnd => {
                m.done = Some(0); // another window grabbed the mouse
                Some(LRESULT(0))
            }
            WM_MOUSEACTIVATE => Some(LRESULT(MA_ACTIVATE as isize)),
            WM_MENU_DISMISS => {
                m.done.get_or_insert(0);
                Some(LRESULT(0))
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                draw(m);
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            _ => None,
        }
    });
    handled.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_counts_items_and_separators() {
        let e = vec![Entry::header("App", "Running", None), Entry::item(1, "A"), Entry::Sep, Entry::item(2, "B"), Entry::note("C")];
        let (ys, h) = layout(&e);
        let top = PAD + HEADER;
        assert_eq!(ys, vec![PAD, top, top + ITEM, top + ITEM + SEP, top + ITEM + SEP + ITEM]);
        assert_eq!(h, top + ITEM * 2.0 + SEP + NOTE + PAD);
    }

    /// Draws a dock-style menu on screen and saves it as `menu.png` in `PERCH_SHOTS`.
    #[test]
    #[ignore = "shows a menu on screen"]
    fn native_menu_shot() {
        let Some(dir) = std::env::var_os("PERCH_SHOTS") else { return };
        use crate::theme::ic;
        let img = crate::gfx::Image::new(2, 2, [255u8, 132, 10, 255].repeat(4));
        let entries = vec![
            Entry::header("Visual Studio Code", "2 windows open", Some(img)),
            Entry::Sep,
            Entry::item(1, "main.rs — win-notch").icon('\u{E7C4}'),
            Entry::item(2, "README.md — docs").icon('\u{E7C4}'),
            Entry::Sep,
            Entry::note("Recent"),
            Entry::item(3, r"D:\Projects\win-notch").icon(ic::DOC),
            Entry::Sep,
            Entry::item(4, "New window").icon(ic::OPEN),
            Entry::check(5, "Keep in dock", true).icon(ic::PIN),
            Entry::item(6, "Open file location").icon(ic::FOLDER_OPEN),
            Entry::Sep,
            Entry::item(7, "Close all windows").icon(ic::CLOSE),
            Entry::item(8, "End task").icon('\u{E733}').danger(),
            Entry::item(9, "Empty Recycle Bin").icon(ic::DELETE).danger().enabled(false),
        ];
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let h = unsafe { FindWindowW(w!("IsletMenu"), w!("Perch menu")) }.unwrap_or_default();
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(h, &mut r) };
            // The third item hovered, to show the highlight.
            let s = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) } as f32 / 96.0;
            let y = ((PAD + HEADER + SEP + ITEM * 2.0 + SEP + NOTE + ITEM / 2.0) * s) as isize;
            let _ = unsafe { PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), LPARAM((y << 16) | 40)) };
            std::thread::sleep(std::time::Duration::from_millis(300));
            let (w, hh) = (r.right - r.left + 40, r.bottom - r.top + 40);
            if let Some(mut px) = crate::ocr::grab(r.left - 20, r.top - 20, w, hh) {
                px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
                let _ = std::fs::write(std::path::PathBuf::from(dir).join("menu.png"), crate::sys::png_bytes(w as u32, hh as u32, &px).unwrap());
            }
            let _ = unsafe { PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0)) };
        });
        let owner = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None) }.unwrap();
        assert_eq!(show_at(owner, entries, POINT { x: 400, y: 200 }), 0);
    }

    /// A search menu on screen, typed into by messages to its window only: characters (as when it
    /// has focus) and the keyboard hook's key presses (as when it hasn't) go into the field, the
    /// list follows, Backspace and Esc clear, and Enter takes the first result.
    #[test]
    #[ignore = "shows a menu on screen"]
    fn native_typing_filters_a_search_menu() {
        use std::sync::{Arc, Mutex};
        let names = ["Brave", "Calculator", "Camera", "Notepad"];
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        let list = move |q: &str| {
            log.lock().unwrap().push(q.to_string());
            let mut e = vec![Entry::header("Add apps", "", None), Entry::search("Search apps"), Entry::Sep];
            e.extend(names.iter().enumerate().filter(|(_, n)| n.to_lowercase().contains(q)).map(|(i, n)| Entry::item(10 + i as u32, *n)));
            e
        };
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let h = unsafe { FindWindowW(w!("IsletMenu"), w!("Perch menu")) }.unwrap_or_default();
            let post = |m: u32, wp: usize, lp: isize| {
                let _ = unsafe { PostMessageW(Some(h), m, WPARAM(wp), LPARAM(lp)) };
                std::thread::sleep(std::time::Duration::from_millis(60));
            };
            post(WM_CHAR, 'x' as usize, 1);
            post(WM_KEYDOWN, VK_ESCAPE.0 as usize, 0); // clears, doesn't close
            post(WM_CHAR, 'c' as usize, 1);
            post(WM_MENU_TYPE, 'A' as usize, 0); // from the hook: typed as "a"
            post(WM_MENU_TYPE, 'M' as usize, 0);
            post(WM_MENU_TYPE, VK_BACK.0 as usize, 0);
            post(WM_KEYDOWN, VK_RETURN.0 as usize, 0);
        });
        let owner = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None) }.unwrap();
        let (id, query) = show_search(owner, String::new(), list);
        assert_eq!(query, "ca");
        assert_eq!(id, 11, "Enter takes the first match, Calculator");
        assert_eq!(*seen.lock().unwrap(), ["", "x", "", "c", "ca", "cam", "ca"]);
    }

    /// The outside-click hook, fed synthetic low-level events (no real mouse): a press outside
    /// the menu's rectangle asks it to close, a press inside or a plain move doesn't.
    #[test]
    fn clicks_outside_dismiss_inside_do_not() {
        unsafe {
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""), WS_POPUP, 100, 100, 200, 150, None, None, None, None).unwrap();
            MENU_HWND.store(h.0 as isize, std::sync::atomic::Ordering::Relaxed);
            let fire = |msg: u32, x: i32, y: i32| {
                let info = MSLLHOOKSTRUCT { pt: POINT { x, y }, ..Default::default() };
                mouse_hook(0, WPARAM(msg as usize), LPARAM(&info as *const _ as isize));
                let mut m = MSG::default();
                PeekMessageW(&mut m, Some(h), WM_MENU_DISMISS, WM_MENU_DISMISS, PM_REMOVE).as_bool()
            };
            assert!(!fire(WM_LBUTTONDOWN, 150, 150), "inside");
            assert!(!fire(WM_MOUSEMOVE, 20, 20), "a move outside");
            assert!(fire(WM_LBUTTONDOWN, 20, 20), "left click outside");
            assert!(fire(WM_RBUTTONDOWN, 400, 120), "right click outside");
            assert!(fire(WM_LBUTTONDOWN, 300, 120), "just past the right edge");
            // The closing click goes no further: its press and its release are both swallowed.
            let info = MSLLHOOKSTRUCT { pt: POINT { x: 20, y: 20 }, ..Default::default() };
            let raw = |msg: u32| mouse_hook(0, WPARAM(msg as usize), LPARAM(&info as *const _ as isize)).0;
            EAT_UP.store(0, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(raw(WM_LBUTTONDOWN), 1, "the press is eaten");
            assert_eq!(raw(WM_MOUSEMOVE), 0, "moves pass");
            assert_eq!(raw(WM_LBUTTONUP), 1, "and its release");
            let inside = MSLLHOOKSTRUCT { pt: POINT { x: 150, y: 150 }, ..Default::default() };
            assert_eq!(mouse_hook(0, WPARAM(WM_LBUTTONDOWN as usize), LPARAM(&inside as *const _ as isize)).0, 0, "inside: the menu gets it");
            MENU_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
            let _ = DestroyWindow(h);
        }
    }
}
