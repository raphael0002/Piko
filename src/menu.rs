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
use crate::gfx::{hex, Align, Gfx, MEDIUM, SEMIBOLD};

pub enum Entry {
    Item { id: u32, label: String, enabled: bool, checked: bool },
    Sep,
}

impl Entry {
    pub fn item(id: u32, label: impl Into<String>) -> Self {
        Entry::Item { id, label: label.into(), enabled: true, checked: false }
    }
    pub fn check(id: u32, label: impl Into<String>, on: bool) -> Self {
        Entry::Item { id, label: label.into(), enabled: true, checked: on }
    }
    pub fn note(label: impl Into<String>) -> Self {
        Entry::Item { id: 0, label: label.into(), enabled: false, checked: false }
    }
}

const W: f32 = 268.0;
const ITEM: f32 = 32.0;
const SEP: f32 = 9.0;
const PAD: f32 = 6.0;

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
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    /// The last menu's window and graphics, hidden and reused: opening is then just a move and
    /// a redraw (no window, composition target or text setup on the click path).
    static SPARE: RefCell<Option<(HWND, HWND, Gfx, f32)>> = const { RefCell::new(None) };
}

/// The open menu's window, for the low-level hooks (they run on this same thread).
static MENU_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
const WM_MENU_DISMISS: u32 = WM_APP + 90;

/// The button-up still to swallow after a click outside closed the menu (0: none).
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

/// Esc, arrows and Enter drive the menu even when Windows didn't give it focus. Only these
/// keys, only while it's open; everything else passes through untouched.
unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_KEYDOWN {
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let vk = VIRTUAL_KEY(k.vkCode as u16);
        if matches!(vk, VK_ESCAPE | VK_UP | VK_DOWN | VK_RETURN) {
            let h = HWND(MENU_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
            if !h.is_invalid() && unsafe { GetForegroundWindow() } != h {
                let _ = unsafe { PostMessageW(Some(h), WM_KEYDOWN, WPARAM(vk.0 as usize), LPARAM(0)) };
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
        y += if matches!(e, Entry::Sep) { SEP } else { ITEM };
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
    if entries.is_empty() || MENU.with(|m| m.borrow().is_some()) {
        return 0;
    }
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return 0 };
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
        let (_, h) = layout(&entries);
        let (pw, ph) = ((W * scale).ceil() as i32, (h * scale).ceil() as i32);
        // Keep it on screen: open up / left when the cursor is near an edge.
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let wa = mi.rcWork;
        let left = pt.x + pw > wa.right;
        let up = pt.y + ph > wa.bottom;
        let x = if left { (pt.x - pw).max(wa.left) } else { pt.x };
        let y = if up { (pt.y - ph).max(wa.top) } else { pt.y };
        let origin = (if left { W } else { 0.0 }, if up { h } else { 0.0 });
        let spare = SPARE.with(|s| s.borrow_mut().take()).filter(|(_, o, _, sc)| *o == owner && *sc == scale);
        let (hwnd, gfx) = match spare {
            Some((hwnd, _, gfx, _)) => {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_NOACTIVATE);
                if gfx.resize(pw as u32, ph as u32).is_err() {
                    let _ = DestroyWindow(hwnd);
                    return 0;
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
                    return 0;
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
                    return 0;
                };
                (hwnd, gfx)
            }
        };
        let first = entries.iter().position(|e| matches!(e, Entry::Item { enabled: true, .. }));
        let mut appear = Spring::new(0.0, 0.002);
        appear.to(1.0, anim::spring(0.14, 0.1));
        MENU.with(|m| {
            *m.borrow_mut() = Some(Menu { hwnd, gfx, scale, entries, hot: None, glow: Spring::new(first.unwrap_or(0) as f32, 0.002), appear, done: None, active: false, last: Instant::now(), origin })
        });
        // First frame drawn before the window shows: no empty acrylic flash.
        MENU.with(|m| {
            if let Some(m) = m.borrow_mut().as_mut() {
                frame(m);
            }
        });
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        // Given back when the menu closes: the app the user was in stays the one in front.
        let before = GetForegroundWindow();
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
                if let Some(h) = mh {
                    let _ = UnhookWindowsHookEx(h);
                }
                if let Some(h) = kh {
                    let _ = UnhookWindowsHookEx(h);
                }
                let _ = ReleaseCapture();
                // A quick fade out (~80 ms) instead of vanishing.
                let t0 = Instant::now();
                MENU.with(|m| {
                    if let Some(m) = m.borrow_mut().as_mut() {
                        m.appear.to(0.0, anim::spring(0.1, 0.0));
                    }
                });
                while t0.elapsed().as_millis() < 90 {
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
                if let Some(m) = MENU.with(|m| m.borrow_mut().take()) {
                    SPARE.with(|s| *s.borrow_mut() = Some((hwnd, owner, m.gfx, m.scale)));
                }
                return id;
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
    let (ys, h) = layout(&m.entries);
    let a = m.appear.value.clamp(0.0, 1.0);
    g.alpha.set(a);
    // Grow out of the corner at the cursor, like iOS and macOS context menus.
    let base = g.push_xf(0.92 + 0.08 * a, m.origin.0, m.origin.1, 0.0, 0.0);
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
    // Sliding highlight under the hovered item.
    if m.hot.is_some() {
        let i = m.glow.value;
        let lo = (i.floor() as usize).min(ys.len() - 1);
        let hi = (lo + 1).min(ys.len() - 1);
        let y = ys[lo] + (ys[hi] - ys[lo]) * i.fract();
        g.fill_rrect(PAD, y, W - PAD * 2.0, ITEM, 8.0, hex(0xFFFFFF, 0.13));
    }
    for (i, e) in m.entries.iter().enumerate() {
        let y = ys[i];
        match e {
            Entry::Sep => g.fill_rect(PAD + 10.0, y + SEP / 2.0, W - PAD * 2.0 - 20.0, 1.0, hex(0xFFFFFF, 0.1)),
            Entry::Item { label, enabled, checked, .. } => {
                let (text, tab) = label.split_once('\t').unwrap_or((label.as_str(), ""));
                let c = if *enabled { hex(0xFFFFFF, 0.95) } else { hex(0xFFFFFF, 0.38) };
                if *checked {
                    g.icon(crate::theme::ic::CHECK, PAD + 18.0, y + ITEM / 2.0, 11.0, hex(0x0A84FF, 1.0));
                }
                g.text(text, PAD + 34.0, y, W - PAD * 2.0 - 44.0, ITEM, 13.0, if *enabled { MEDIUM } else { MEDIUM }, Align::Left, c);
                if !tab.is_empty() {
                    g.text(tab, PAD + 34.0, y, W - PAD * 2.0 - 46.0, ITEM, 11.5, SEMIBOLD, Align::Right, hex(0xFFFFFF, 0.4));
                }
            }
        }
    }
    g.set_xf(base);
    g.alpha.set(1.0);
    let _ = g.end();
}

fn item_at(m: &Menu, y: f32) -> Option<usize> {
    let (ys, _) = layout(&m.entries);
    m.entries.iter().enumerate().position(|(i, e)| matches!(e, Entry::Item { enabled: true, .. }) && y >= ys[i] && y < ys[i] + ITEM)
}

fn move_hot(m: &mut Menu, dir: i32) {
    let n = m.entries.len() as i32;
    let mut i = m.hot.map(|h| h as i32).unwrap_or(if dir > 0 { -1 } else { n });
    for _ in 0..n {
        i = (i + dir).rem_euclid(n);
        if matches!(m.entries[i as usize], Entry::Item { enabled: true, .. }) {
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
                m.glow.to(i as f32, anim::spring(0.12, 0.08));
            }
        }
        m.hot = h;
    }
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
                    m.done = Some(choose(m));
                }
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                match VIRTUAL_KEY(wp.0 as u16) {
                    VK_DOWN => move_hot(m, 1),
                    VK_UP => move_hot(m, -1),
                    VK_RETURN | VK_SPACE => m.done = Some(choose(m)),
                    VK_ESCAPE => m.done = Some(0),
                    _ => {}
                }
                frame(m);
                Some(LRESULT(0))
            }
            // A click outside (the menu holds the mouse capture): dismiss, like a system menu.
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                let x = (lp.0 & 0xffff) as i16 as f32 / m.scale;
                if x < 0.0 || x > W || y < 0.0 || y > layout(&m.entries).1 {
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
        let e = vec![Entry::item(1, "A"), Entry::Sep, Entry::item(2, "B"), Entry::note("C")];
        let (ys, h) = layout(&e);
        assert_eq!(ys, vec![PAD, PAD + ITEM, PAD + ITEM + SEP, PAD + ITEM + SEP + ITEM]);
        assert_eq!(h, PAD + ITEM * 3.0 + SEP + PAD);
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
