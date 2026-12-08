//! Perch's Start menu: a frosted-glass panel that opens just above the dock, on the display it was
//! opened from. Search on top (just type), pinned apps in a grid, every app A–Z one click away, and
//! the user, Settings, File Explorer and Power at the bottom. The Start tile opens it, and so does a
//! lone press of the Windows key (`keys`). Apps come from the shell's Apps folder, the same list
//! Windows' Start shows (`crate::launcher`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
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
use crate::app::App;
use crate::gfx::{hex, Align, Gfx, Image, Rgba, MEDIUM, REGULAR, SEMIBOLD};
use crate::launcher::AppEntry;
use crate::menu::Entry;
use crate::theme::ic;

/// Open or close Start (notch window; `wp` = the display's HMONITOR, 0 = the cursor's).
pub const WM_START: u32 = WM_APP + 100;

const W: f32 = 640.0;
const H: f32 = 680.0;
const PAD: f32 = 28.0;
const SEARCH_Y: f32 = 26.0;
const SEARCH_H: f32 = 42.0;
const HEAD_Y: f32 = 92.0;
const BODY_Y: f32 = 128.0;
const FOOT: f32 = 68.0;
const COLS: usize = 6;
const CELL_H: f32 = 98.0;
const GRID_ICON: f32 = 46.0;
const ROW: f32 = 46.0;
const ROW_ICON: f32 = 30.0;
const LETTER: f32 = 32.0;
const MAX_PINS: usize = 30;
const ACCENT: Rgba = hex(0x0A84FF, 1.0);
const GAP: f32 = 14.0;

/// The mouse left the window (TrackMouseEvent).
const WM_MOUSELEAVE: u32 = 0x02A3;

const M_OPEN: u32 = 1;
const M_PIN: u32 = 2;
const M_DOCK: u32 = 3;
const M_UNINSTALL: u32 = 4;
const M_LOCK: u32 = 10;
const M_SLEEP: u32 = 11;
const M_SIGN_OUT: u32 = 12;
const M_RESTART: u32 = 13;
const M_SHUT_DOWN: u32 = 14;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    App(usize),
    Toggle,
    Power,
    Settings,
    Files,
    Search,
}

pub struct Start {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    h: f32,
    shown: bool,
    /// The A–Z list instead of the pinned grid.
    all: bool,
    query: String,
    hot: Option<Hit>,
    /// The keyboard's pick (an index into `list`).
    sel: Option<usize>,
    scroll: Spring,
    appear: Spring,
    /// 0 → 1 as a new view (pinned / all / results) comes in.
    swap: Spring,
    icons: HashMap<u64, Image>,
    dirty: bool,
    /// A menu of Start's own is open: Start keeps open while it has the focus.
    in_menu: bool,
    last: Instant,
}

thread_local! {
    static START: RefCell<Option<Start>> = const { RefCell::new(None) };
}

/// Pinned and listed apps, as drawn.
struct Item {
    app: AppEntry,
    rect: [f32; 4],
    /// A heading drawn above it (a letter of the A–Z list, "Most used"), and where.
    letter: Option<(String, f32)>,
    /// A pin: a big icon over its name.
    big: bool,
}

/// Apps opened most, not pinned, under the pins.
const MOST_USED: usize = 6;

/// Icons are fetched this big (pixels): a pin's icon at 200 %.
const ICON_PX: i32 = 96;

/// An app's icon, made as the dock's are (icon only, cropped to what shows: no Store-app plates),
/// at Start's size.
fn icon_key(id: &str) -> (u64, String) {
    let p = crate::launcher::shell_path(id);
    (crate::app::path_key(&format!("start|{ICON_PX}|{p}")), p)
}

/// The apps Start shows now: search results, the A–Z list, or the pins then the apps opened most
/// (and how many are pins).
fn apps(a: &App, s: &Start) -> (Vec<AppEntry>, usize) {
    if !s.query.trim().is_empty() {
        return (crate::launcher::search(&a.apps, &s.query, &a.store.launcher_uses).into_iter().take(40).cloned().collect(), 0);
    }
    if s.all {
        return (a.apps.clone(), 0);
    }
    let mut v: Vec<AppEntry> = a.store.launcher_pins.iter().filter_map(|id| a.apps.iter().find(|e| e.id.eq_ignore_ascii_case(id))).take(MAX_PINS).cloned().collect();
    let pins = v.len();
    let uses = &a.store.launcher_uses;
    let mut most: Vec<&AppEntry> = a.apps.iter().filter(|e| uses.get(&e.id).is_some_and(|n| *n > 0) && !v.iter().any(|p| p.id == e.id)).collect();
    most.sort_by_key(|e| std::cmp::Reverse(uses.get(&e.id).copied().unwrap_or(0)));
    v.extend(most.into_iter().take(MOST_USED).cloned());
    (v, pins)
}

fn grid(s: &Start) -> bool {
    s.query.trim().is_empty() && !s.all
}

fn layout(s: &Start, (list, pins): (Vec<AppEntry>, usize)) -> Vec<Item> {
    layout_for(s.all, &s.query, list, pins)
}

/// Where each app goes (DIPs, before scrolling): the pins in a grid, else a list, A–Z with a
/// heading per letter.
fn layout_for(all: bool, query: &str, list: Vec<AppEntry>, pins: usize) -> Vec<Item> {
    let mut out = Vec::with_capacity(list.len());
    if query.trim().is_empty() && !all {
        let cw = (W - PAD * 2.0) / COLS as f32;
        let mut list = list.into_iter();
        for (i, app) in list.by_ref().take(pins).enumerate() {
            let (c, r) = ((i % COLS) as f32, (i / COLS) as f32);
            out.push(Item { app, rect: [PAD + c * cw, BODY_Y + r * CELL_H, cw, CELL_H - 6.0], letter: None, big: true });
        }
        // The apps opened most, two to a row.
        let top = BODY_Y + pins.div_ceil(COLS) as f32 * CELL_H + 8.0;
        let half = (W - PAD * 2.0) / 2.0;
        for (i, app) in list.enumerate() {
            let y = top + LETTER + 4.0 + (i / 2) as f32 * ROW;
            let letter = (i == 0).then(|| ("Most used".to_string(), top));
            out.push(Item { app, rect: [PAD - 8.0 + (i % 2) as f32 * (half + 8.0), y, half, ROW], letter, big: false });
        }
        return out;
    }
    let mut y = BODY_Y;
    let mut prev = None;
    let lettered = all && query.trim().is_empty();
    for app in list {
        let mut letter = None;
        if lettered {
            let c = initial(&app.name);
            if prev != Some(c) {
                letter = Some((c.to_string(), y));
                y += LETTER;
                prev = Some(c);
            }
        }
        out.push(Item { rect: [PAD - 8.0, y, W - PAD * 2.0 + 16.0, ROW], app, letter, big: false });
        y += ROW;
    }
    out
}

/// The A–Z list's heading for an app: its first letter, "#" for digits and symbols.
fn initial(name: &str) -> char {
    match name.chars().next().map(|c| c.to_ascii_uppercase()) {
        Some(c) if c.is_ascii_alphabetic() => c,
        Some(c) if !c.is_ascii() && c.is_alphabetic() => c.to_uppercase().next().unwrap_or(c),
        _ => '#',
    }
}

fn body_bottom(s: &Start) -> f32 {
    s.h - FOOT - 10.0
}

/// How far the list can scroll.
fn max_scroll(s: &Start, items: &[Item]) -> f32 {
    let end = items.last().map_or(BODY_Y, |i| i.rect[1] + i.rect[3]);
    (end - body_bottom(s) + 8.0).max(0.0)
}

// ---------------- opening and closing ----------------

/// The Start tile or the Windows key: Start opens on display `mon` (else the cursor's), or closes
/// if it is open.
pub fn toggle(mon: HMONITOR) {
    if START.with(|s| s.borrow().as_ref().is_some_and(|s| s.shown && s.appear.target > 0.5)) {
        close();
        return;
    }
    open(mon);
}

fn monitor_of_cursor() -> HMONITOR {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
    }
}

fn open(mon: HMONITOR) {
    let mon = if mon.is_invalid() { monitor_of_cursor() } else { mon };
    let (mut dx, mut dy) = (96u32, 96u32);
    let _ = unsafe { GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
    let scale = dx as f32 / 96.0;
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return;
    }
    let shelf = crate::with_app_pub(|a| {
        if a.apps.is_empty() {
            crate::launcher::scan();
        }
        seed(a);
        crate::dock::shelf_top(a, mon)
    })
    .flatten();
    // Just above the dock's shelf (else the work area's bottom), centred on the display.
    let gap = (GAP * scale) as i32;
    let bottom = shelf.unwrap_or(mi.rcWork.bottom) - gap;
    let room = ((bottom - mi.rcWork.top - gap) as f32 / scale).max(360.0);
    let h = H.min(room);
    let (pw, ph) = ((W * scale).round() as i32, (h * scale).round() as i32);
    let x = (mi.rcMonitor.left + mi.rcMonitor.right - pw) / 2;
    let y = bottom - ph;
    let hwnd = START.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(st) = s.as_mut() {
            if st.scale != scale || st.h != h {
                if st.gfx.resize(pw as u32, ph as u32).is_err() {
                    return None;
                }
                st.scale = scale;
                st.h = h;
            }
            return Some(st.hwnd);
        }
        let hwnd = create(x, y, pw, ph)?;
        let gfx = Gfx::new(hwnd, pw as u32, ph as u32).ok()?;
        *s = Some(Start {
            hwnd,
            gfx,
            scale,
            h,
            shown: false,
            all: false,
            query: String::new(),
            hot: None,
            sel: None,
            scroll: Spring::new(0.0, 0.3),
            appear: Spring::new(0.0, 0.002),
            swap: Spring::new(1.0, 0.002),
            icons: HashMap::new(),
            dirty: true,
            in_menu: false,
            last: Instant::now(),
        });
        Some(hwnd)
    });
    let Some(hwnd) = hwnd else { return };
    START.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.shown = true;
            s.all = false;
            s.query.clear();
            s.hot = None;
            s.sel = None;
            s.scroll.snap(0.0);
            s.swap.snap(1.0);
            s.appear.snap(0.0);
            s.appear.to(1.0, anim::spring(0.26, 0.12));
            s.dirty = true;
            s.last = Instant::now();
        }
    });
    // The first frame is drawn before the window shows: no empty glass.
    crate::with_app_pub(frame);
    unsafe {
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_SHOWWINDOW);
        focus(hwnd);
    }
}

/// Brings Start to the front with the keyboard. Opened by the Windows key, Perch did not get the
/// input that would let it take the front, so it joins the input of the app in front for a moment.
unsafe fn focus(hwnd: HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    unsafe {
        let fg = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let joined = theirs != 0 && theirs != me && AttachThreadInput(me, theirs, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if joined {
            let _ = AttachThreadInput(me, theirs, false);
        }
    }
}

fn create(x: i32, y: i32, pw: i32, ph: i32) -> Option<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None).ok()?;
        let class = w!("PerchStart");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP, class, w!("Perch Start"), WS_POPUP, x, y, pw, ph, None, None, Some(inst.into()), None).ok()?;
        // Acrylic with Windows 11's rounded corners and shadow, as Perch's menus.
        let dark = windows::core::BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let backdrop = DWMSBT_TRANSIENTWINDOW;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop as *const _ as _, 4);
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
        Some(hwnd)
    }
}

/// Fades out, then hides (the window is kept: opening again is instant).
pub fn close() {
    START.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            if let Some(s) = s.as_mut().filter(|s| s.shown) {
                s.appear.to(0.0, anim::spring(0.12, 0.0));
                s.dirty = true;
            }
        }
    });
}

/// Pins for a first Start: the dock's apps, then the usual ones, those installed.
fn seed(a: &mut App) {
    if a.store.dock.start_seeded || a.apps.is_empty() {
        return;
    }
    a.store.dock.start_seeded = true;
    if !a.store.launcher_pins.is_empty() {
        a.store.save();
        return;
    }
    let mut ids: Vec<String> = crate::dock::dock_apps(a).into_iter().map(|r| r.id).filter(|id| id != crate::dock::START).collect();
    let usual = [
        "Microsoft.Windows.Explorer",
        "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel",
        "Microsoft.WindowsStore_8wekyb3d8bbwe!App",
        "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App",
        "Microsoft.Paint_8wekyb3d8bbwe!App",
        "Microsoft.Windows.Photos_8wekyb3d8bbwe!App",
        "Microsoft.ScreenSketch_8wekyb3d8bbwe!App",
        "Microsoft.WindowsAlarms_8wekyb3d8bbwe!App",
        "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
        "Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic",
        "Microsoft.Todos_8wekyb3d8bbwe!App",
    ];
    ids.extend(usual.iter().map(|s| s.to_string()));
    let mut pins: Vec<String> = Vec::new();
    for id in ids {
        if let Some(e) = a.apps.iter().find(|e| e.id.eq_ignore_ascii_case(&id)) {
            if !pins.iter().any(|p| p.eq_ignore_ascii_case(&e.id)) && pins.len() < 18 {
                pins.push(e.id.clone());
            }
        }
    }
    a.store.launcher_pins = pins;
    a.store.save();
}

// ---------------- frames ----------------

pub fn needs_frame() -> bool {
    START.with(|s| s.try_borrow().is_ok_and(|s| s.as_ref().is_some_and(|s| s.shown && (s.dirty || !s.appear.settled() || !s.scroll.settled() || !s.swap.settled()))))
}

/// A thumbnail arrived: an icon may be in.
pub fn touch() {
    START.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            if let Some(s) = s.as_mut() {
                s.dirty = true;
            }
        }
    });
}

pub fn frame(a: &mut App) {
    START.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else { return };
        let Some(s) = b.as_mut().filter(|s| s.shown) else { return };
        let dt = s.last.elapsed().as_secs_f32().min(1.0 / 30.0);
        s.last = Instant::now();
        s.appear.step(dt);
        s.scroll.step(dt);
        s.swap.step(dt);
        s.dirty = false;
        if s.appear.target < 0.5 && s.appear.value < 0.02 {
            s.shown = false;
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_HIDE);
            }
            return;
        }
        let items = layout(s, apps(a, s));
        icons_for(a, s, &items);
        draw(a, s, &items);
    });
}

/// Icons of the apps in view: copied once from the app's thumbnails, asked for when missing.
fn icons_for(a: &mut App, s: &mut Start, items: &[Item]) {
    let (top, bottom) = (s.scroll.value - CELL_H, s.scroll.value + s.h);
    let mut want = Vec::new();
    for it in items.iter().filter(|it| it.rect[1] >= top && it.rect[1] <= bottom) {
        let (k, path) = icon_key(&it.app.id);
        if s.icons.contains_key(&k) {
            continue;
        }
        match a.thumbs.get(&k) {
            Some(i) => {
                s.icons.insert(k, Image::new(i.w, i.h, i.px.clone()));
            }
            None if !a.icon_req.contains(&k) => want.push((k, path)),
            None => {}
        }
    }
    if !want.is_empty() {
        a.icon_req.extend(want.iter().map(|w| w.0));
        crate::sys::spawn_icons(want, ICON_PX);
    }
}

fn draw(a: &App, s: &Start, items: &[Item]) {
    let g = &s.gfx;
    if !g.begin(s.scale) {
        return;
    }
    let h = s.h;
    let k = s.appear.value.clamp(0.0, 1.0);
    g.alpha.set(k);
    // Rises a little as it fades in (and sinks as it goes), from the dock.
    let base = g.push_xf(0.97 + 0.03 * k, W / 2.0, h, 0.0, (1.0 - k) * 18.0);
    if let Some(geo) = g
        .geometry(|sink| unsafe {
            use windows::Win32::Graphics::Direct2D::Common::*;
            let sc = s.scale;
            sink.BeginFigure(crate::gfx::v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(crate::gfx::v2(W * sc, 0.0));
            sink.AddLine(crate::gfx::v2(W * sc, h * sc));
            sink.AddLine(crate::gfx::v2(0.0, h * sc));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
        .and_then(|p| windows::core::Interface::cast::<windows::Win32::Graphics::Direct2D::ID2D1Geometry>(&p).ok())
    {
        let _ = g.set_shape(&geo, [0.08, 0.08, 0.09, 0.55], 0.0);
    }
    g.stroke_rrect(0.5, 0.5, W - 1.0, h - 1.0, 8.0, 1.0, hex(0xFFFFFF, 0.10));

    // Search.
    let searching = !s.query.is_empty();
    let field = if s.hot == Some(Hit::Search) { 0.11 } else { 0.08 };
    g.fill_rrect(PAD, SEARCH_Y, W - PAD * 2.0, SEARCH_H, SEARCH_H / 2.0, hex(0xFFFFFF, field));
    g.stroke_rrect(PAD + 0.5, SEARCH_Y + 0.5, W - PAD * 2.0 - 1.0, SEARCH_H - 1.0, SEARCH_H / 2.0, 1.0, if searching { [ACCENT[0], ACCENT[1], ACCENT[2], 0.9] } else { hex(0xFFFFFF, 0.10) });
    g.icon(ic::SEARCH, PAD + 24.0, SEARCH_Y + SEARCH_H / 2.0, 15.0, hex(0xFFFFFF, 0.7));
    let tx = PAD + 44.0;
    if searching {
        g.text(&s.query, tx, SEARCH_Y, W - PAD * 2.0 - 60.0, SEARCH_H, 14.5, REGULAR, Align::Left, hex(0xFFFFFF, 0.96));
        let cx = tx + g.measure(&s.query, 14.5, REGULAR) + 1.5;
        g.fill_rect(cx.min(W - PAD - 16.0), SEARCH_Y + 12.0, 1.5, SEARCH_H - 24.0, [ACCENT[0], ACCENT[1], ACCENT[2], 1.0]);
    } else {
        g.fill_rect(tx - 1.0, SEARCH_Y + 12.0, 1.5, SEARCH_H - 24.0, [ACCENT[0], ACCENT[1], ACCENT[2], 1.0]);
        g.text("Search apps", tx + 4.0, SEARCH_Y, 300.0, SEARCH_H, 14.5, REGULAR, Align::Left, hex(0xFFFFFF, 0.45));
    }

    // Heading, and the button to the other view.
    let (title, button) = match (searching, s.all) {
        (true, _) => (if items.is_empty() { "No apps match" } else { "Apps" }, None),
        (false, false) => ("Pinned", Some(("All apps", '\u{E76C}', true))),
        (false, true) => ("All apps", Some(("Back", ic::BACK, false))),
    };
    let sw = s.swap.value.clamp(0.0, 1.0);
    g.text(title, PAD, HEAD_Y, 300.0, 24.0, 15.0, SEMIBOLD, Align::Left, hex(0xFFFFFF, 0.95));
    if let Some((label, glyph, after)) = button {
        let r = toggle_rect();
        let hot = s.hot == Some(Hit::Toggle);
        g.fill_rrect(r[0], r[1], r[2], r[3], r[3] / 2.0, hex(0xFFFFFF, if hot { 0.16 } else { 0.08 }));
        let lw = g.measure(label, 12.5, MEDIUM);
        let total = lw + 16.0;
        let x0 = r[0] + (r[2] - total) / 2.0;
        if after {
            g.text(label, x0, r[1], lw + 2.0, r[3], 12.5, MEDIUM, Align::Left, hex(0xFFFFFF, 0.92));
            g.icon(glyph, x0 + lw + 10.0, r[1] + r[3] / 2.0, 10.0, hex(0xFFFFFF, 0.8));
        } else {
            g.icon(glyph, x0 + 5.0, r[1] + r[3] / 2.0, 10.0, hex(0xFFFFFF, 0.8));
            g.text(label, x0 + 16.0, r[1], lw + 2.0, r[3], 12.5, MEDIUM, Align::Left, hex(0xFFFFFF, 0.92));
        }
    }

    // The apps.
    let bottom = body_bottom(s);
    let max = max_scroll(s, items);
    let shift = s.scroll.value;
    g.clip(0.0, BODY_Y - 6.0, W, bottom - BODY_Y + 6.0);
    // Rows dissolve at the edges they scroll past, rather than being cut.
    let faded = max > 0.0 && g.push_fade(0.0, BODY_Y - 6.0, W, bottom - BODY_Y + 6.0, 26.0, (shift / 26.0).clamp(0.0, 1.0), ((max - shift) / 26.0).clamp(0.0, 1.0));
    let slide = (1.0 - sw) * 14.0;
    g.alpha.set(k * sw);
    for (i, it) in items.iter().enumerate() {
        if let Some((head, ly)) = &it.letter {
            let y = ly - shift;
            if y > BODY_Y - LETTER - 4.0 && y < bottom {
                if head.chars().count() == 1 {
                    g.text(head, PAD + slide, y + 6.0, 60.0, LETTER - 8.0, 13.0, SEMIBOLD, Align::Left, [ACCENT[0], ACCENT[1], ACCENT[2], 1.0]);
                } else {
                    g.text(head, PAD, y + 4.0, 300.0, 24.0, 15.0, SEMIBOLD, Align::Left, hex(0xFFFFFF, 0.95));
                }
            }
        }
        let [x, y0, w, rh] = it.rect;
        let y = y0 - shift + slide;
        if y + rh < BODY_Y - 6.0 || y > bottom {
            continue;
        }
        let hot = s.hot == Some(Hit::App(i));
        let picked = s.sel == Some(i);
        if hot || picked {
            g.fill_rrect(x + 2.0, y, w - 4.0, rh, 10.0, hex(0xFFFFFF, if hot { 0.10 } else { 0.07 }));
        }
        if picked {
            g.stroke_rrect(x + 2.5, y + 0.5, w - 5.0, rh - 1.0, 10.0, 1.5, [ACCENT[0], ACCENT[1], ACCENT[2], 0.9]);
        }
        let icon = s.icons.get(&icon_key(&it.app.id).0);
        if it.big {
            let ix = x + (w - GRID_ICON) / 2.0;
            let iy = y + 12.0;
            match icon {
                Some(img) => g.image(img, ix, iy, GRID_ICON, GRID_ICON, 0.0, 1.0),
                None => g.fill_rrect(ix + 4.0, iy + 4.0, GRID_ICON - 8.0, GRID_ICON - 8.0, 10.0, hex(0xFFFFFF, 0.08)),
            }
            g.text(&it.app.name, x + 6.0, iy + GRID_ICON + 8.0, w - 12.0, 18.0, 12.0, REGULAR, Align::Center, hex(0xFFFFFF, 0.9));
        } else {
            let iy = y + (rh - ROW_ICON) / 2.0;
            match icon {
                Some(img) => g.image(img, x + 12.0, iy, ROW_ICON, ROW_ICON, 0.0, 1.0),
                None => g.fill_rrect(x + 14.0, iy + 2.0, ROW_ICON - 4.0, ROW_ICON - 4.0, 7.0, hex(0xFFFFFF, 0.08)),
            }
            g.text(&it.app.name, x + 12.0 + ROW_ICON + 14.0, y, w - ROW_ICON - 60.0, rh, 13.5, REGULAR, Align::Left, hex(0xFFFFFF, 0.93));
        }
    }
    g.alpha.set(k);
    if items.is_empty() {
        let msg = if searching {
            format!("Nothing called “{}”. Try another name.", s.query.trim())
        } else if s.all || a.apps.is_empty() {
            "Loading apps…".to_string()
        } else {
            "Right-click an app in All apps and choose Pin to Start.".to_string()
        };
        g.text(&msg, PAD, BODY_Y + 30.0, W - PAD * 2.0, 22.0, 13.0, REGULAR, Align::Center, hex(0xFFFFFF, 0.55));
    }
    if faded {
        g.pop_layer();
    }
    g.unclip();
    // A scroll bar, only for the list.
    if max > 0.0 {
        let view = bottom - BODY_Y;
        let bar = (view * view / (view + max)).max(28.0);
        let y = BODY_Y + (view - bar) * (s.scroll.value / max).clamp(0.0, 1.0);
        g.fill_rrect(W - 10.0, y, 3.5, bar, 1.75, hex(0xFFFFFF, 0.22));
    }

    // The user, and the buttons.
    let fy = h - FOOT;
    g.fill_rect(0.0, fy, W, FOOT, hex(0x000000, 0.22));
    g.fill_rect(0.0, fy, W, 1.0, hex(0xFFFFFF, 0.07));
    let cy = fy + FOOT / 2.0;
    let name = user_name();
    g.circle(PAD + 18.0, cy, 18.0, [ACCENT[0], ACCENT[1], ACCENT[2], 0.95]);
    let initials: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase();
    g.text(&initials, PAD, cy - 18.0, 36.0, 36.0, 13.5, SEMIBOLD, Align::Center, hex(0xFFFFFF, 1.0));
    g.text(&name, PAD + 46.0, fy, 260.0, FOOT, 13.5, MEDIUM, Align::Left, hex(0xFFFFFF, 0.92));
    for (hit, glyph) in [(Hit::Files, ic::FOLDER), (Hit::Settings, ic::SETTINGS), (Hit::Power, ic::POWER)] {
        let r = foot_rect(s, hit);
        if s.hot == Some(hit) {
            g.fill_rrect(r[0], r[1], r[2], r[3], 9.0, hex(0xFFFFFF, 0.12));
        }
        g.icon(glyph, r[0] + r[2] / 2.0, r[1] + r[3] / 2.0, 16.0, hex(0xFFFFFF, 0.88));
    }
    g.set_xf(base);
    g.alpha.set(1.0);
    let _ = g.end();
}

/// The signed-in user's account name, capitalised.
/// ponytail: the account name, not the display name ("Jane Doe"); GetUserNameExW needs another
/// windows-crate feature.
fn user_name() -> String {
    thread_local! {
        static NAME: String = {
            let n = std::env::var("USERNAME").unwrap_or_else(|_| "You".into());
            let mut c = n.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or(n)
        };
    }
    NAME.with(|n| n.clone())
}

fn toggle_rect() -> [f32; 4] {
    [W - PAD - 104.0, HEAD_Y - 1.0, 104.0, 26.0]
}

fn foot_rect(s: &Start, hit: Hit) -> [f32; 4] {
    let i = match hit {
        Hit::Files => 2.0,
        Hit::Settings => 1.0,
        _ => 0.0,
    };
    [W - PAD - 40.0 - i * 46.0, s.h - FOOT + (FOOT - 40.0) / 2.0, 40.0, 40.0]
}

fn inside(r: [f32; 4], x: f32, y: f32) -> bool {
    x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
}

fn hit(s: &Start, items: &[Item], x: f32, y: f32) -> Option<Hit> {
    if inside([PAD, SEARCH_Y, W - PAD * 2.0, SEARCH_H], x, y) {
        return Some(Hit::Search);
    }
    if s.query.is_empty() && inside(toggle_rect(), x, y) {
        return Some(Hit::Toggle);
    }
    for h in [Hit::Files, Hit::Settings, Hit::Power] {
        if inside(foot_rect(s, h), x, y) {
            return Some(h);
        }
    }
    if y < BODY_Y - 6.0 || y > body_bottom(s) {
        return None;
    }
    let y = y + s.scroll.value;
    items.iter().position(|it| inside(it.rect, x, y)).map(Hit::App)
}

// ---------------- input ----------------

fn with_start<R>(f: impl FnOnce(&mut Start) -> R) -> Option<R> {
    START.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

/// The items as laid out now (needs the app's list).
fn items_now() -> Option<Vec<Item>> {
    crate::with_app_pub(|a| START.with(|s| s.try_borrow().ok().and_then(|s| s.as_ref().map(|s| layout(s, apps(a, s)))))).flatten()
}

fn launch(app: &AppEntry) {
    if crate::launcher::launch(&app.id) {
        crate::with_app_pub(|a| {
            *a.store.launcher_uses.entry(app.id.clone()).or_insert(0) += 1;
            a.store.save();
        });
    }
    close();
}

fn act(hit: Hit, items: &[Item]) {
    match hit {
        Hit::App(i) => {
            if let Some(it) = items.get(i) {
                launch(&it.app);
            }
        }
        Hit::Toggle => set_view(|s| s.all = !s.all),
        Hit::Settings => {
            crate::sys::open_path("ms-settings:");
            close();
        }
        Hit::Files => {
            crate::launcher::launch("Microsoft.Windows.Explorer");
            close();
        }
        Hit::Power => power(),
        Hit::Search => {}
    }
}

/// Switches what is shown, sliding the new view in.
fn set_view(f: impl FnOnce(&mut Start)) {
    with_start(|s| {
        f(s);
        s.scroll.snap(0.0);
        s.sel = None;
        s.hot = None;
        s.swap.snap(0.0);
        s.swap.to(1.0, anim::spring(0.22, 0.0));
        s.dirty = true;
    });
}

/// Runs one of Start's menus, keeping Start open while it shows.
fn menu(entries: Vec<Entry>, at: Option<POINT>) -> u32 {
    let Some(hwnd) = with_start(|s| {
        s.in_menu = true;
        s.hwnd
    }) else {
        return 0;
    };
    let id = match at {
        Some(p) => crate::menu::show_at(hwnd, entries, p),
        None => crate::menu::show(hwnd, entries),
    };
    with_start(|s| s.in_menu = false);
    unsafe { focus(hwnd) };
    id
}

fn power() {
    let Some((hwnd, scale, r)) = with_start(|s| (s.hwnd, s.scale, foot_rect(s, Hit::Power))) else { return };
    let mut wr = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut wr) };
    // Above the button, its right edge on the button's (a menu that has no room below opens up).
    let at = POINT { x: wr.left + ((r[0] + r[2] - crate::menu::W) * scale) as i32, y: wr.top + ((r[1] - 6.0) * scale) as i32 };
    let e = vec![
        Entry::header("Power", user_name(), None),
        Entry::Sep,
        Entry::item(M_LOCK, "Lock").icon(ic::LOCK),
        Entry::item(M_SLEEP, "Sleep").icon('\u{E708}'),
        Entry::item(M_SIGN_OUT, "Sign out").icon('\u{E748}'),
        Entry::Sep,
        Entry::item(M_RESTART, "Restart").icon('\u{E72C}'),
        Entry::item(M_SHUT_DOWN, "Shut down").icon(ic::POWER).danger(),
    ];
    let id = menu(e, Some(at));
    if id != 0 {
        close();
    }
    use std::os::windows::process::CommandExt;
    let run = |exe: &str, args: &[&str]| {
        let _ = std::process::Command::new(exe).args(args).creation_flags(0x0800_0000).spawn(); // CREATE_NO_WINDOW
    };
    match id {
        M_LOCK => run("rundll32.exe", &["user32.dll,LockWorkStation"]),
        M_SLEEP => {
            let _ = unsafe { windows::Win32::System::Power::SetSuspendState(false, false, false) };
        }
        M_SIGN_OUT => run("shutdown.exe", &["/l"]),
        M_RESTART => run("shutdown.exe", &["/r", "/t", "0"]),
        M_SHUT_DOWN => run("shutdown.exe", &["/s", "/t", "0"]),
        _ => {}
    }
}

/// An app's own menu: open it, pin or unpin it, keep it in the dock, uninstall it.
fn app_menu(app: &AppEntry) {
    let (pinned, docked, image) = crate::with_app_pub(|a| {
        let pinned = a.store.launcher_pins.iter().any(|p| p.eq_ignore_ascii_case(&app.id));
        let img = a.thumbs.get(&icon_key(&app.id).0).map(|i| Image::new(i.w, i.h, i.px.clone()));
        (pinned, crate::dock::is_docked(a, &app.id), img)
    })
    .unwrap_or((false, false, None));
    let e = vec![
        Entry::header(app.name.clone(), if pinned { "Pinned to Start" } else { "App" }, image),
        Entry::Sep,
        Entry::item(M_OPEN, "Open").icon(ic::OPEN),
        Entry::Sep,
        Entry::item(M_PIN, if pinned { "Unpin from Start" } else { "Pin to Start" }).icon(if pinned { ic::UNPIN } else { ic::PIN }),
        Entry::item(M_DOCK, if docked { "Remove from dock" } else { "Keep in dock" }).icon(if docked { '\u{E738}' } else { ic::ADD }),
        Entry::Sep,
        Entry::item(M_UNINSTALL, "Uninstall…").icon(ic::DELETE).danger(),
    ];
    match menu(e, None) {
        M_OPEN => launch(app),
        M_PIN => {
            crate::with_app_pub(|a| {
                let pins = &mut a.store.launcher_pins;
                match pins.iter().position(|p| p.eq_ignore_ascii_case(&app.id)) {
                    Some(i) => {
                        pins.remove(i);
                    }
                    None => pins.push(app.id.clone()),
                }
                a.store.save();
            });
            with_start(|s| s.dirty = true);
        }
        M_DOCK => {
            crate::with_app_pub(|a| crate::dock::toggle_docked(a, &app.id));
        }
        M_UNINSTALL => {
            crate::sys::open_path("ms-settings:appsfeatures");
            close();
        }
        _ => {}
    }
}

/// Moves the keyboard's pick by `d` (a row of the grid with ↑ ↓), scrolling it into view.
fn step_sel(d: i32, rows: bool) {
    let Some(items) = items_now() else { return };
    if items.is_empty() {
        return;
    }
    with_start(|s| {
        let d = if rows && grid(s) { d * COLS as i32 } else { d };
        let n = items.len() as i32;
        let i = match s.sel {
            None => 0,
            Some(i) => (i as i32 + d).clamp(0, n - 1),
        } as usize;
        s.sel = Some(i);
        let r = items[i].rect;
        let (top, bottom) = (BODY_Y, body_bottom(s));
        let max = max_scroll(s, &items);
        let mut to = s.scroll.target;
        let heading = if items[i].letter.is_some() { LETTER } else { 0.0 };
        if r[1] - heading - to < top {
            to = r[1] - heading - top;
        } else if r[1] + r[3] - to > bottom {
            to = r[1] + r[3] - bottom + 4.0;
        }
        s.scroll.to(to.clamp(0.0, max), anim::spring(0.2, 0.0));
        s.dirty = true;
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let dip = |lp: LPARAM| -> Option<(f32, f32)> {
        let sc = with_start(|s| s.scale)?;
        Some(((lp.0 & 0xffff) as i16 as f32 / sc, ((lp.0 >> 16) & 0xffff) as i16 as f32 / sc))
    };
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => {
            if with_start(|s| !s.in_menu).unwrap_or(false) {
                close(); // a click anywhere else, or another app in front
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            if let (Some((x, y)), Some(items)) = (dip(lp), items_now()) {
                with_start(|s| {
                    let h = hit(s, &items, x, y);
                    if h != s.hot {
                        s.hot = h;
                        s.dirty = true;
                    }
                });
                let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                let _ = unsafe { TrackMouseEvent(&mut tme) };
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with_start(|s| {
                s.hot = None;
                s.dirty = true;
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            if let (Some((x, y)), Some(items)) = (dip(lp), items_now()) {
                let h = with_start(|s| hit(s, &items, x, y)).flatten();
                match (msg, h) {
                    (WM_LBUTTONUP, Some(h)) => act(h, &items),
                    (WM_RBUTTONUP, Some(Hit::App(i))) => {
                        if let Some(it) = items.get(i) {
                            app_menu(&it.app);
                        }
                    }
                    _ => {}
                }
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = (wp.0 >> 16) as i16 as f32 / 120.0;
            if let Some(items) = items_now() {
                with_start(|s| {
                    let max = max_scroll(s, &items);
                    let to = (s.scroll.target - delta * ROW * 2.5).clamp(0.0, max);
                    s.scroll.to(to, anim::spring(0.22, 0.0));
                    s.dirty = true;
                });
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            match vk {
                VK_ESCAPE => {
                    let had = with_start(|s| !s.query.is_empty() || s.all).unwrap_or(false);
                    if had {
                        set_view(|s| {
                            s.query.clear();
                            s.all = false;
                        });
                    } else {
                        close();
                    }
                }
                VK_DOWN => step_sel(1, true),
                VK_UP => step_sel(-1, true),
                VK_RIGHT => step_sel(1, false),
                VK_LEFT => step_sel(-1, false),
                VK_RETURN => {
                    if let Some(items) = items_now() {
                        let i = with_start(|s| s.sel.unwrap_or(0)).unwrap_or(0);
                        if let Some(it) = items.get(i) {
                            launch(&it.app);
                        }
                    }
                }
                VK_TAB => set_view(|s| s.all = !s.all),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_CHAR => {
            let c = char::from_u32(wp.0 as u32).unwrap_or('\0');
            let changed = with_start(|s| {
                if c == '\u{8}' {
                    s.query.pop().is_some()
                } else if !c.is_control() && s.query.chars().count() < 60 {
                    s.query.push(c);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false);
            if changed {
                with_start(|s| {
                    s.scroll.snap(0.0);
                    s.hot = None;
                    // The best match is the pick: Enter opens it.
                    s.sel = (!s.query.is_empty()).then_some(0);
                    s.dirty = true;
                });
            }
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

// ---------------- the Windows key ----------------

static KEY_ON: AtomicBool = AtomicBool::new(false);
static KEY_THREAD: AtomicBool = AtomicBool::new(false);

/// A press of the Windows key, followed by what else is pressed before it is let go.
#[derive(Default)]
struct Tap {
    down: bool,
    other: bool,
}

/// Follows the keyboard; `true` for the release of a Windows key pressed on its own (a shortcut
/// like Win+E is never a tap).
fn tap(t: &mut Tap, vk: u16, down: bool) -> bool {
    let win = vk == VK_LWIN.0 || vk == VK_RWIN.0;
    match (win, down) {
        (true, true) => {
            if !t.down {
                *t = Tap { down: true, other: false };
            }
            false
        }
        (true, false) => {
            let lone = t.down && !t.other;
            *t = Tap::default();
            lone
        }
        (false, _) => {
            if t.down {
                t.other = true;
            }
            false
        }
    }
}

unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    thread_local! {
        static TAP: RefCell<Tap> = RefCell::new(Tap::default());
    }
    if code >= 0 {
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        if k.flags.0 & LLKHF_INJECTED.0 == 0 {
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let lone = TAP.with(|t| tap(&mut t.borrow_mut(), k.vkCode as u16, down));
            if lone && KEY_ON.load(Relaxed) {
                // Windows opens its Start when the key goes up with nothing pressed in between: a
                // key Windows ignores goes in between, then the release.
                let key = |vk: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
                };
                let keys = [key(0xE8, KEYBD_EVENT_FLAGS(0)), key(0xE8, KEYEVENTF_KEYUP), key(k.vkCode as u16, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
                unsafe { SendInput(&keys, std::mem::size_of::<INPUT>() as i32) };
                crate::sys::post_raw(WM_START, 0, 0);
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Lets the Windows key open Perch's Start (`on`) or Windows' own. The keyboard is watched from a
/// thread of its own, so a busy Perch never slows typing down.
pub fn keys(on: bool) {
    KEY_ON.store(on, Relaxed);
    if !on || KEY_THREAD.swap(true, Relaxed) {
        return;
    }
    let _ = std::thread::Builder::new().name("perch-start-key".into()).spawn(|| unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module, 0) else {
            KEY_THREAD.store(false, Relaxed);
            return;
        };
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {}
        let _ = UnhookWindowsHookEx(hook);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys_of(events: &[(u16, bool)]) -> Vec<bool> {
        let mut t = Tap::default();
        events.iter().map(|(vk, down)| tap(&mut t, *vk, *down)).collect()
    }

    #[test]
    fn only_a_lone_windows_key_press_opens_start() {
        let (win, e) = (VK_LWIN.0, 0x45);
        assert_eq!(keys_of(&[(win, true), (win, false)]), [false, true], "a tap");
        assert_eq!(keys_of(&[(win, true), (win, true), (win, true), (win, false)]), [false, false, false, true], "held, repeating, then let go");
        assert_eq!(keys_of(&[(win, true), (e, true), (e, false), (win, false)]), [false; 4], "Win+E is a shortcut");
        assert_eq!(keys_of(&[(win, true), (e, false), (win, false)]), [false; 3], "a key let go meanwhile");
        assert_eq!(keys_of(&[(VK_RWIN.0, true), (VK_RWIN.0, false)]), [false, true], "the right key too");
        assert_eq!(keys_of(&[(win, false)]), [false], "a release Perch never saw pressed");
    }

    #[test]
    fn the_a_to_z_list_has_a_heading_per_letter() {
        assert_eq!(initial("brave"), 'B');
        assert_eq!(initial("7-Zip"), '#');
        assert_eq!(initial("Éclair"), 'É');
        let apps: Vec<AppEntry> = ["Alarms", "Brave", "Bing", "Calculator"].iter().map(|n| AppEntry { name: n.to_string(), id: n.to_string() }).collect();
        let items = layout_for(true, "", apps.clone(), 0);
        let letters: Vec<&str> = items.iter().filter_map(|i| i.letter.as_ref().map(|l| l.0.as_str())).collect();
        assert_eq!(letters, ["A", "B", "C"]);
        assert!(items.windows(2).all(|w| w[1].rect[1] >= w[0].rect[1] + ROW), "rows never overlap");
        assert!(layout_for(false, "b", apps.clone(), 0).iter().all(|i| i.letter.is_none()), "search results: no headings");
        let pins = layout_for(false, "", apps, 3);
        assert_eq!(pins[1].rect[1], pins[0].rect[1], "pins side by side");
        assert!(pins[1].rect[0] > pins[0].rect[0]);
        assert!(pins[..3].iter().all(|i| i.big) && !pins[3].big, "then the apps opened most, as rows");
        assert_eq!(pins[3].letter.as_ref().map(|l| l.0.as_str()), Some("Most used"));
        assert!(pins[3].rect[1] > pins[0].rect[1] + pins[0].rect[3], "under the pins");
    }
}
