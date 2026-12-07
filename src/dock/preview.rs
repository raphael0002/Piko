//! Window previews: hold the pointer on an open app (or scroll up on it) and its windows appear
//! above the icon as live thumbnails. Click one to bring it forward, its × (or a middle-click)
//! to close it. The thumbnails are DWM's own (`DwmRegisterThumbnail`): composited by the system,
//! always live, no capture and no permission; they're registered only while the panel shows.
//!
//! The panel closes once the pointer has been away from both it and the icon for a moment
//! (`T_POLL` reads the cursor position; nothing here moves it).
//!
//! Peek (after Muelle's): rest the pointer on a card for a quarter second and that window shows
//! full size where it is (or comes back to, if minimized), as a DWM stand-in on a click-through
//! window of ours. The real window is never moved, restored or activated.

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::App;
use crate::gfx::{hex, Align, Gfx, MEDIUM};

const T_POLL: usize = 1;
/// Thumbnail box (DIPs): height, and the widest a wide window may get.
const TH: f32 = 128.0;
const TW_MAX: f32 = 228.0;
const PAD: f32 = 10.0;
const TITLE: f32 = 24.0;
const GAP: f32 = 8.0;
const MAX_WINDOWS: usize = 8;
/// Rest on a card this long for its full-size peek.
const PEEK_DWELL: std::time::Duration = std::time::Duration::from_millis(250);

pub struct Preview {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    /// The slot it belongs to, and that slot's icon on screen (pixels), for the stay-open test.
    pub key: String,
    anchor: RECT,
    items: Vec<Item>,
    hot: Option<usize>,
    hot_close: bool,
    /// When the pointer came to rest on the hot card, and the peek showing (card, window, thumb).
    hot_since: Option<std::time::Instant>,
    peek: Option<(usize, HWND, isize)>,
    dark: bool,
    w: f32,
    h: f32,
}

struct Item {
    win: HWND,
    thumb: isize,
    title: String,
    /// Card (DIPs, window space): title row + thumbnail box.
    x: f32,
    w: f32,
    /// Thumbnail rect inside the box, aspect kept.
    tr: [f32; 4],
}

fn title_of(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// Open (or move) the panel for `windows`, centred on `anchor` (the icon, screen pixels), on the
/// side of it away from the screen edge `edge` (0 bottom, 1 left, 2 right).
pub fn show(a: &mut App, key: &str, windows: &[HWND], anchor: RECT, edge: u8, dark: bool) {
    let wins: Vec<HWND> = windows.iter().copied().filter(|h| unsafe { IsWindowVisible(*h).as_bool() && !IsHungAppWindow(*h).as_bool() }).take(MAX_WINDOWS).collect();
    if wins.is_empty() {
        hide(a);
        return;
    }
    if a.dock.as_ref().and_then(|ds| ds.preview.as_ref()).is_some_and(|p| p.key == key && p.items.iter().map(|i| i.win).eq(wins.iter().copied())) {
        return; // already showing these
    }
    hide(a);
    let Some(hwnd) = create() else { return };
    let Ok(gfx) = Gfx::new(hwnd, 1, 1) else {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    };
    let mid = POINT { x: (anchor.left + anchor.right) / 2, y: (anchor.top + anchor.bottom) / 2 };
    let mon = unsafe { MonitorFromPoint(mid, MONITOR_DEFAULTTONEAREST) };
    let scale = crate::app::monitor_scale(mon);
    // Lay the cards out in a row, each as wide as its window's shape allows.
    let mut items = Vec::new();
    let mut x = PAD;
    for win in wins {
        let Ok(thumb) = (unsafe { DwmRegisterThumbnail(hwnd, win) }) else { continue };
        let src = unsafe { DwmQueryThumbnailSourceSize(thumb) }.unwrap_or(SIZE { cx: 16, cy: 10 });
        let aspect = (src.cx.max(1) as f32 / src.cy.max(1) as f32).clamp(0.5, 3.0);
        let w = (TH * aspect).clamp(TH * 0.75, TW_MAX);
        let (tw, th) = if aspect >= w / TH { (w, w / aspect) } else { (TH * aspect, TH) };
        let tr = [x + (w - tw) / 2.0, PAD + TITLE + (TH - th) / 2.0, tw, th];
        items.push(Item { win, thumb, title: title_of(win), x, w, tr });
        x += w + GAP;
    }
    if items.is_empty() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        return;
    }
    let (w, h) = (x - GAP + PAD, PAD + TITLE + TH + PAD);
    let (pw, ph) = ((w * scale).round() as i32, (h * scale).round() as i32);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(mon, &mut mi);
    }
    let wa = mi.rcWork;
    let gap = (10.0 * scale) as i32;
    let (px, py) = match edge {
        1 => (anchor.right + gap, mid.y - ph / 2),
        2 => (anchor.left - gap - pw, mid.y - ph / 2),
        _ => (mid.x - pw / 2, anchor.top - gap - ph),
    };
    let px = px.clamp(wa.left + 4, (wa.right - pw - 4).max(wa.left + 4));
    let py = py.clamp(wa.top + 4, (wa.bottom - ph - 4).max(wa.top + 4));
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), px, py, pw, ph, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    let _ = gfx.resize(pw.max(1) as u32, ph.max(1) as u32);
    for it in &items {
        let r = RECT { left: (it.tr[0] * scale) as i32, top: (it.tr[1] * scale) as i32, right: ((it.tr[0] + it.tr[2]) * scale) as i32, bottom: ((it.tr[1] + it.tr[3]) * scale) as i32 };
        let p = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_OPACITY,
            rcDestination: r,
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        unsafe {
            let _ = DwmUpdateThumbnailProperties(it.thumb, &p);
        }
    }
    unsafe {
        SetTimer(Some(hwnd), T_POLL, 120, None);
    }
    let p = Preview { hwnd, gfx, scale, key: key.to_string(), anchor, items, hot: None, hot_close: false, hot_since: None, peek: None, dark, w, h };
    draw(&p);
    if let Some(ds) = a.dock.as_mut() {
        ds.preview = Some(p);
    }
}

pub fn hide(a: &mut App) {
    if let Some(p) = a.dock.as_mut().and_then(|ds| ds.preview.take()) {
        close(p);
    }
}

pub fn close(mut p: Preview) {
    unpeek(&mut p);
    unsafe {
        for it in &p.items {
            let _ = DwmUnregisterThumbnail(it.thumb);
        }
        let _ = KillTimer(Some(p.hwnd), T_POLL);
        let _ = DestroyWindow(p.hwnd);
    }
}

unsafe extern "system" fn peek_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn unpeek(p: &mut Preview) {
    if let Some((_, h, thumb)) = p.peek.take() {
        unsafe {
            let _ = DwmUnregisterThumbnail(thumb);
            let _ = DestroyWindow(h);
        }
    }
}

/// The full-size stand-in for card `i`, right under the panel.
fn peek(p: &mut Preview, i: usize) {
    unpeek(p);
    let Some(win) = p.items.get(i).map(|it| it.win) else { return };
    let whole = unsafe {
        if IsIconic(win).as_bool() {
            match super::flight::rect_before_minimize(win) {
                Some((whole, _)) => whole,
                None => return,
            }
        } else {
            let mut r = RECT::default();
            if GetWindowRect(win, &mut r).is_err() {
                return;
            }
            r
        }
    };
    if whole.right <= whole.left || whole.bottom <= whole.top {
        return;
    }
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let class = w!("PerchDockPeek");
        let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(peek_proc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        RegisterClassExW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        let Ok(h) = CreateWindowExW(ex, class, w!(""), WS_POPUP, whole.left, whole.top, whole.right - whole.left, whole.bottom - whole.top, None, None, Some(inst.into()), None) else { return };
        let _ = SetLayeredWindowAttributes(h, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA);
        let Ok(thumb) = DwmRegisterThumbnail(h, win) else {
            let _ = DestroyWindow(h);
            return;
        };
        // The thumbnail leaves the invisible resize borders out.
        let shown = DwmQueryThumbnailSourceSize(thumb).map_or(whole, |s| super::flight::thumbnail_rect(whole, (s.cx, s.cy)));
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY | DWM_TNP_OPACITY,
            rcDestination: RECT { left: shown.left - whole.left, top: shown.top - whole.top, right: shown.right - whole.left, bottom: shown.bottom - whole.top },
            opacity: 255,
            fVisible: true.into(),
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        let _ = DwmUpdateThumbnailProperties(thumb, &props);
        let _ = SetWindowPos(h, Some(p.hwnd), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        p.peek = Some((i, h, thumb));
    }
}

fn create() -> Option<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("PerchDockPreview");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        CreateWindowExW(ex, class, w!("Window previews"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst.into()), None).ok()
    }
}

/// Panel, card highlight, titles and close buttons; the thumbnails are composited on top by DWM.
fn draw(p: &Preview) {
    let g = &p.gfx;
    if !g.begin(p.scale) {
        return;
    }
    let (bg, fg, edge) = if p.dark { (hex(0x1E1E20, 0.94), hex(0xFFFFFF, 0.92), hex(0xFFFFFF, 0.14)) } else { (hex(0xF4F4F6, 0.95), hex(0x1D1D1F, 0.92), hex(0x000000, 0.12)) };
    g.fill_rrect(0.5, 0.5, p.w - 1.0, p.h - 1.0, 12.0, bg);
    g.stroke_rrect(0.5, 0.5, p.w - 1.0, p.h - 1.0, 12.0, 1.0, edge);
    for (i, it) in p.items.iter().enumerate() {
        let hot = p.hot == Some(i);
        if hot {
            g.fill_rrect(it.x - 4.0, PAD - 4.0, it.w + 8.0, TITLE + TH + 8.0, 8.0, if p.dark { hex(0xFFFFFF, 0.10) } else { hex(0x000000, 0.06) });
        }
        let tw = if hot { it.w - 24.0 } else { it.w };
        g.text(&it.title, it.x + 2.0, PAD, tw - 4.0, TITLE - 4.0, 12.0, MEDIUM, Align::Left, fg);
        if hot {
            let (cx, cy) = (it.x + it.w - 10.0, PAD + (TITLE - 4.0) / 2.0);
            g.circle(cx, cy, 9.0, if p.hot_close { hex(0xE81123, 1.0) } else if p.dark { hex(0xFFFFFF, 0.16) } else { hex(0x000000, 0.10) });
            let c = if p.hot_close { hex(0xFFFFFF, 1.0) } else { fg };
            g.line(cx - 3.5, cy - 3.5, cx + 3.5, cy + 3.5, 1.4, c);
            g.line(cx + 3.5, cy - 3.5, cx - 3.5, cy + 3.5, 1.4, c);
        }
    }
    let _ = g.end();
}

/// Card under a window point (DIPs), and whether it's on that card's ×.
fn hit(items: &[Item], x: f32, y: f32) -> Option<(usize, bool)> {
    let i = items.iter().position(|it| (it.x - 4.0..=it.x + it.w + 4.0).contains(&x) && (PAD - 4.0..=PAD + TITLE + TH + 4.0).contains(&y))?;
    let it = &items[i];
    let (cx, cy) = (it.x + it.w - 10.0, PAD + (TITLE - 4.0) / 2.0);
    Some((i, (x - cx).powi(2) + (y - cy).powi(2) <= 11.0 * 11.0))
}

fn inside(r: &RECT, p: POINT, slack: i32) -> bool {
    p.x >= r.left - slack && p.x < r.right + slack && p.y >= r.top - slack && p.y < r.bottom + slack
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if let Some(Some(r)) = crate::with_app_pub(|a| on_msg(a, hwnd, msg, wp, lp)) {
        return r;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn on_msg(a: &mut App, hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let p = a.dock.as_mut()?.preview.as_mut().filter(|p| p.hwnd == hwnd)?;
    let pt = || ((lp.0 & 0xffff) as i16 as f32 / p.scale, ((lp.0 >> 16) & 0xffff) as i16 as f32 / p.scale);
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            unsafe {
                let _ = TrackMouseEvent(&mut t);
            }
            let (x, y) = pt();
            let h = hit(&p.items, x, y);
            if (h.map(|h| h.0), h.is_some_and(|h| h.1)) != (p.hot, p.hot_close) {
                if h.map(|h| h.0) != p.hot {
                    p.hot_since = h.map(|_| std::time::Instant::now());
                }
                (p.hot, p.hot_close) = (h.map(|h| h.0), h.is_some_and(|h| h.1));
                if p.peek.is_some_and(|(i, ..)| Some(i) != p.hot || p.hot_close) {
                    unpeek(p);
                }
                draw(p);
            }
            Some(LRESULT(0))
        }
        windows::Win32::UI::Controls::WM_MOUSELEAVE => {
            (p.hot, p.hot_close, p.hot_since) = (None, false, None);
            unpeek(p);
            draw(p);
            Some(LRESULT(0))
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let (x, y) = pt();
            let (i, on_x) = hit(&p.items, x, y)?;
            let win = p.items[i].win;
            unpeek(p);
            if on_x || msg == WM_MBUTTONUP {
                unsafe {
                    let _ = PostMessageW(Some(win), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                // The rest stay; the panel closes when the last one goes.
                let left: Vec<HWND> = p.items.iter().map(|it| it.win).filter(|h| *h != win).collect();
                let (key, anchor, dark) = (p.key.clone(), p.anchor, p.dark);
                let edge = a.store.dock.edge;
                hide(a);
                show(a, &key, &left, anchor, edge, dark);
            } else {
                super::activate(win);
                hide(a);
            }
            Some(LRESULT(0))
        }
        WM_TIMER => {
            // Close once the pointer is away from both the panel and the icon.
            let mut c = POINT::default();
            let mut r = RECT::default();
            unsafe {
                let _ = GetCursorPos(&mut c);
                let _ = GetWindowRect(hwnd, &mut r);
            }
            let slack = (12.0 * p.scale) as i32;
            // The strip between icon and panel counts as inside, so moving across never closes it.
            let bridge = RECT { left: r.left.min(p.anchor.left), top: r.top.min(p.anchor.top), right: r.right.max(p.anchor.right), bottom: r.bottom.max(p.anchor.bottom) };
            let near_bridge = inside(&bridge, c, 0) && (inside(&RECT { left: p.anchor.left, right: p.anchor.right, ..bridge }, c, slack) || inside(&RECT { top: p.anchor.top, bottom: p.anchor.bottom, ..bridge }, c, slack));
            if !(inside(&r, c, slack) || inside(&p.anchor, c, slack) || near_bridge) {
                hide(a);
            } else if let (Some(i), Some(t), false) = (p.hot, p.hot_since, p.hot_close) {
                if p.peek.is_none() && t.elapsed() >= PEEK_DWELL {
                    peek(p, i);
                }
            }
            Some(LRESULT(0))
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            hide(a);
            Some(LRESULT(0))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_finds_cards_and_close_buttons() {
        // A hit test without a window: two cards side by side.
        let items = |x: f32| Item { win: HWND::default(), thumb: 0, title: String::new(), x, w: 150.0, tr: [0.0; 4] };
        let it = vec![items(PAD), items(PAD + 150.0 + GAP)];
        let near = |x: f32, y: f32| hit(&it, x, y);
        assert_eq!(near(50.0, 80.0), Some((0, false)));
        assert_eq!(near(PAD + 150.0 + GAP + 20.0, 80.0), Some((1, false)));
        assert_eq!(near(PAD + 150.0 - 10.0, PAD + 10.0), Some((0, true)), "the × top-right of the card");
        assert_eq!(near(PAD + 150.0 + GAP + 150.0 + 30.0, 80.0), None);
    }

    #[test]
    fn inside_counts_slack() {
        let r = RECT { left: 10, top: 10, right: 20, bottom: 20 };
        assert!(inside(&r, POINT { x: 10, y: 19 }, 0));
        assert!(!inside(&r, POINT { x: 20, y: 15 }, 0));
        assert!(inside(&r, POINT { x: 24, y: 15 }, 5));
    }
}
