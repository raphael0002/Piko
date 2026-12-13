//! The menu bar's own dropdown panels: Control Center, Wi-Fi, Bluetooth, Notifications and the
//! calendar. Frosted like the menus and dropped from under the item that opened them. Their data
//! and actions are the notch's (the App's), so the two never disagree; the notch doesn't open.
//!
//! Not modal (unlike the menus): sliders drag, lists fill in as scans finish, and the bar stays
//! usable. A click outside, Esc or another app coming forward closes it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::app::App;
use crate::gfx::{hex, Align, Gfx, Image, Rgba, BOLD, MEDIUM, SEMIBOLD};
use crate::store::{local_at, now_ms, DAY_MS};
use crate::theme::ic;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Control,
    Wifi,
    Bluetooth,
    Notes,
    Calendar,
    Music,
    /// The apps running in the background (the notification area).
    Tray,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Back,
    /// A quick setting's switch (`App::quick_toggle`).
    Quick(u8),
    View(Kind),
    /// 0 brightness, 1 volume.
    Slider(u8),
    Mute,
    Net(usize),
    Dev(usize),
    Rescan,
    Settings,
    PwField,
    PwJoin,
    Note(u32),
    NoteClose(u32),
    ClearNotes,
    WinNotes,
    Month(i8),
    Day(i64),
    /// 0 previous, 1 play/pause, 2 next.
    Media(u8),
    Seek,
    /// A background app's row.
    App(usize),
}

const W: f32 = 320.0;
const PAD: f32 = 12.0;
const ROW: f32 = 34.0;
/// Rows of a list shown at once; the wheel scrolls the rest.
const LIST_MAX: usize = 7;
const NOTES_MAX: usize = 5;
const TRAY_MAX: usize = 9;
/// Pixels a wheel notch scrolls.
const WHEEL_STEP: f32 = 56.0;
const CARD: f32 = 66.0;
const BLUE: Rgba = hex(0x0A84FF, 1.0);
/// White on the blue (a switch that is on, the joined network): whatever the look.
const ON_BLUE: Rgba = hex(0xFFFFFF, 1.0);

thread_local! {
    /// The panel's ink for this frame (the menu bar's look).
    static INK: std::cell::Cell<[f32; 3]> = const { std::cell::Cell::new([1.0, 1.0, 1.0]) };
}

/// The ink at alpha `a`: text at 0.96, secondary 0.62, faint 0.4; washes far lower.
fn fg(a: f32) -> Rgba {
    let c = INK.with(|i| i.get());
    [c[0], c[1], c[2], a]
}
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
/// Redraws the music panel's progress while it plays.
const T_TICK: usize = 1;
/// Draw the closing fade (wParam 1: close first, from the outside-click hook).
const WM_PANEL_CLOSE: u32 = WM_APP + 95;

struct Panel {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    kind: Kind,
    /// Views opened from the Control Center (Wi-Fi, Bluetooth): Back returns to it.
    from_control: bool,
    /// The bar item's rectangle, screen pixels: the panel hangs under it.
    anchor: RECT,
    h: f32,
    appear: Spring,
    /// Cross-fade when the view changes.
    fade: Spring,
    hot: Option<Hit>,
    hover: Spring,
    press: Option<Hit>,
    drag: Option<u8>,
    hits: Vec<(Hit, [f32; 4])>,
    /// The list's scroll (DIPs), eased, and how far it can go (from the last frame).
    scroll: Spring,
    scroll_max: f32,
    /// The look last applied to the window's acrylic.
    look: Option<crate::menu::Look>,
    /// A background app right-clicked: its menu opens once the App is free (row top, screen px).
    pending: Option<(usize, i32)>,
    tray_icons: HashMap<String, Image>,
    cal_off: i64,
    cal_sel: Option<i64>,
    /// A secured network asking for its password, and what is typed.
    pw: Option<(String, String)>,
    before: HWND,
    active: bool,
    closing: bool,
    last: Instant,
    sig: u64,
    icons: HashMap<u32, Image>,
    dirty: bool,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static SPARE: RefCell<Option<(HWND, Gfx, f32)>> = const { RefCell::new(None) };
    static HOOKS: RefCell<Option<(HHOOK, HHOOK)>> = const { RefCell::new(None) };
}

/// The Bluetooth view just opened: a scan for nearby devices follows the paired list.
static AUTO_SCAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn take_auto_scan() -> bool {
    AUTO_SCAN.swap(false, std::sync::atomic::Ordering::Relaxed) && open_kind() == Some(Kind::Bluetooth)
}

static PANEL_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

pub fn is_open() -> bool {
    PANEL.with(|p| p.try_borrow().map(|p| p.as_ref().is_some_and(|p| !p.closing)).unwrap_or(true))
}

pub fn open_kind() -> Option<Kind> {
    PANEL.with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().filter(|p| !p.closing).map(|p| p.kind)))
}

/// Opens `kind` under `anchor` (an item of the bar, screen pixels); the same one again closes it.
pub fn toggle(a: &mut App, kind: Kind, anchor: RECT) {
    let same = PANEL.with(|p| p.borrow().as_ref().is_some_and(|p| !p.closing && p.kind == kind && p.anchor == anchor));
    if same {
        close();
        return;
    }
    let switching = PANEL.with(|p| {
        let mut p = p.borrow_mut();
        let Some(p) = p.as_mut().filter(|p| !p.closing) else { return false };
        p.kind = kind;
        p.from_control = false;
        p.anchor = anchor;
        p.scroll.snap(0.0);
        p.pw = None;
        p.fade.snap(0.0);
        p.fade.to(1.0, anim::spring(0.16, 0.0));
        p.dirty = true;
        true
    });
    // Still fading out from a moment ago: gone now, a fresh one opens.
    if !switching && PANEL.with(|p| p.borrow().is_some()) {
        finish_close(a);
    }
    refresh(a, kind);
    if !switching {
        open(kind, anchor);
    }
    frame(a);
}

/// Asks for the data a view shows (scans, radios), as the notch's panel does.
fn refresh(a: &mut App, kind: Kind) {
    match kind {
        Kind::Control => {
            crate::quick::read_radios();
            a.mic_muted = crate::quick::mic_muted();
            // Changed in Settings meanwhile, or never read yet.
            a.dark = crate::quick::dark_mode();
            a.power_saver = crate::quick::power_saver();
            if let Some(b) = crate::quick::read_brightness() {
                a.brightness = b as f32 / 100.0;
            }
        }
        Kind::Wifi => {
            crate::quick::read_radios();
            a.wifi_note = None;
            a.wifi_busy = true;
            crate::conn::scan_wifi();
        }
        Kind::Bluetooth => {
            crate::quick::read_radios();
            if !a.bt_busy {
                a.bt_busy = true;
                a.bt_note = None;
                AUTO_SCAN.store(true, std::sync::atomic::Ordering::Relaxed);
                crate::conn::list_bt(false);
            }
        }
        Kind::Notes => crate::notify::refresh(),
        Kind::Tray => crate::menubar::rescan_tray(a),
        Kind::Calendar | Kind::Music => {}
    }
}

fn open(kind: Kind, anchor: RECT) {
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let class = w!("PikoBarPanel");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let mon = MonitorFromPoint(POINT { x: anchor.left, y: anchor.bottom }, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = dx as f32 / 96.0;
        let h = 200.0;
        let (pw, ph) = ((W * scale).ceil() as i32, (h * scale).ceil() as i32);
        let spare = SPARE.with(|s| s.borrow_mut().take());
        let (hwnd, gfx) = match spare {
            Some((hwnd, gfx, sc)) if sc == scale => (hwnd, gfx),
            other => {
                if let Some((old, ..)) = other {
                    let _ = DestroyWindow(old);
                }
                let Ok(hwnd) = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP,
                    class,
                    w!("Piko panel"),
                    WS_POPUP,
                    0,
                    0,
                    pw,
                    ph,
                    None,
                    None,
                    Some(inst.into()),
                    None,
                ) else {
                    return;
                };
                // Windows 11's rounded corners and soft shadow.
                let dark = windows::core::BOOL(1);
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
                // No system backdrop: its acrylic turns flat grey whenever the window isn't the
                // active one (panels never are). The theme's glass is drawn by `Gfx` instead, the
                // host backdrop the bar and dock use, which doesn't depend on activation.
                let backdrop = DWMSBT_NONE;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &backdrop as *const _ as _, 4);
                let round = DWMWCP_ROUND;
                let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
                let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
                let Ok(gfx) = Gfx::new(hwnd, pw as u32, ph as u32) else {
                    let _ = DestroyWindow(hwnd);
                    return;
                };
                (hwnd, gfx)
            }
        };
        let mut appear = Spring::new(0.0, 0.002);
        appear.to(1.0, anim::spring(0.16, 0.08));
        let before = GetForegroundWindow();
        PANEL.with(|p| {
            *p.borrow_mut() = Some(Panel {
                hwnd,
                gfx,
                scale,
                kind,
                from_control: false,
                anchor,
                h,
                appear,
                fade: Spring::new(1.0, 0.002),
                hot: None,
                hover: Spring::new(0.0, 0.002),
                press: None,
                drag: None,
                hits: Vec::new(),
                scroll: Spring::new(0.0, 0.05),
                scroll_max: 0.0,
                look: None,
                pending: None,
                tray_icons: HashMap::new(),
                cal_off: 0,
                cal_sel: None,
                pw: None,
                before,
                active: false,
                closing: false,
                last: Instant::now(),
                sig: 0,
                icons: HashMap::new(),
                dirty: true,
            })
        });
        PANEL_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        let module = Some(HINSTANCE(inst.0));
        let mh = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0).ok();
        let kh = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), module, 0).ok();
        HOOKS.with(|h| *h.borrow_mut() = mh.zip(kh));
        if mh.is_none() || kh.is_none() {
            for h in [mh, kh].into_iter().flatten() {
                let _ = UnhookWindowsHookEx(h);
            }
        }
    }
}

/// Closes the panel with a quick fade.
pub fn close() {
    let hwnd = PANEL.with(|p| {
        let mut p = p.try_borrow_mut().ok()?;
        let p = p.as_mut().filter(|p| !p.closing)?;
        p.closing = true;
        p.appear.to(0.0, anim::spring(0.07, 0.0));
        p.drag = None;
        Some(p.hwnd)
    });
    let Some(hwnd) = hwnd else { return };
    PANEL_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    HOOKS.with(|h| {
        if let Some((m, k)) = h.borrow_mut().take() {
            unsafe {
                let _ = UnhookWindowsHookEx(m);
                let _ = UnhookWindowsHookEx(k);
            }
        }
    });
    unsafe {
        let _ = ReleaseCapture();
        // The App's frame loop draws the fade; make sure it runs.
        let _ = PostMessageW(Some(hwnd), WM_PANEL_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// The fade is over: hide, keep the window, and give the foreground back.
fn finish_close(a: &mut App) {
    let Some(p) = PANEL.with(|p| p.borrow_mut().take()) else { return };
    PANEL_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    HOOKS.with(|h| {
        if let Some((m, k)) = h.borrow_mut().take() {
            unsafe {
                let _ = UnhookWindowsHookEx(m);
                let _ = UnhookWindowsHookEx(k);
            }
        }
    });
    unsafe {
        let _ = ShowWindow(p.hwnd, SW_HIDE);
        let now = GetForegroundWindow();
        if (now == p.hwnd || now.is_invalid()) && !p.before.is_invalid() && IsWindow(Some(p.before)).as_bool() {
            let _ = SetForegroundWindow(p.before);
        }
    }
    SPARE.with(|s| *s.borrow_mut() = Some((p.hwnd, p.gfx, p.scale)));
    crate::menubar::panel_closed(a);
}

/// A secured network wants its password: asked for here when the panel shows Wi-Fi.
pub fn ask_password(ssid: &str) -> bool {
    let hwnd = PANEL.with(|p| {
        let mut p = p.try_borrow_mut().ok()?;
        let p = p.as_mut().filter(|p| !p.closing && p.kind == Kind::Wifi)?;
        p.pw = Some((ssid.to_string(), String::new()));
        p.dirty = true;
        Some(p.hwnd)
    });
    if let Some(h) = hwnd {
        unsafe {
            let _ = SetForegroundWindow(h);
            let _ = SetFocus(Some(h));
        }
    }
    hwnd.is_some()
}

// ---------------- frames ----------------

/// What the view shows, cheaply: a change redraws it.
fn signature(a: &App, p: &Panel) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut s = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(&p.kind).hash(&mut s);
    match p.kind {
        Kind::Control => {
            (a.radios.wifi, a.radios.bluetooth, a.power_saver, a.awake, a.mic_muted, a.muted).hash(&mut s);
            ((a.brightness * 100.0) as i32, (a.volume_level() * 100.0) as i32).hash(&mut s);
            a.net.as_ref().map(|n| (n.online, n.wifi, n.name.clone())).hash(&mut s);
            a.bt.iter().filter(|d| d.connected).count().hash(&mut s);
        }
        Kind::Wifi => {
            (a.radios.wifi, a.wifi_busy, &a.wifi_note).hash(&mut s);
            match &a.wifi {
                Some(Ok(l)) => {
                    for n in l {
                        (&n.ssid, n.bars, n.connected, n.secure).hash(&mut s);
                    }
                }
                Some(Err(e)) => e.hash(&mut s),
                None => {}
            }
        }
        Kind::Bluetooth => {
            (a.radios.bluetooth, a.bt_busy, &a.bt_note).hash(&mut s);
            for d in &a.bt {
                (&d.id, d.paired, d.connected).hash(&mut s);
            }
        }
        Kind::Notes => {
            for n in a.visible_notes() {
                n.id.hash(&mut s);
            }
            (now_ms() / 60_000).hash(&mut s);
        }
        Kind::Calendar => {
            a.events.len().hash(&mut s);
            local_at(now_ms()).key().hash(&mut s);
        }
        Kind::Tray => crate::menubar::tray_names(a).hash(&mut s),
        Kind::Music => {
            if let Some(m) = &a.media {
                (&m.title, &m.artist, &m.app, m.playing, m.position() / 500, m.dur_ms).hash(&mut s);
            }
            a.art.is_some().hash(&mut s);
        }
    }
    s.finish()
}

pub fn needs_frame(a: &App) -> bool {
    PANEL.with(|p| {
        let Ok(mut p) = p.try_borrow_mut() else { return false };
        let Some(p) = p.as_mut() else { return false };
        let sig = signature(a, p);
        if sig != p.sig {
            p.sig = sig;
            p.dirty = true;
        }
        p.dirty || !p.appear.settled() || !p.fade.settled() || !p.hover.settled() || !p.scroll.settled()
    })
}

pub fn frame(a: &mut App) {
    if !needs_frame(a) {
        return;
    }
    let done = PANEL.with(|p| {
        let Ok(mut p) = p.try_borrow_mut() else { return false };
        let Some(p) = p.as_mut() else { return false };
        let dt = p.last.elapsed().as_secs_f32().min(1.0 / 30.0);
        p.last = Instant::now();
        p.appear.step(dt);
        p.fade.step(dt);
        p.hover.step(dt);
        // A list that got shorter takes its scroll back with it.
        if p.scroll.target > p.scroll_max + 0.5 {
            p.scroll.to(p.scroll_max, anim::spring(0.3, 0.0));
        }
        p.scroll.step(dt);
        if p.closing && p.appear.value < 0.02 {
            return true;
        }
        p.dirty = false;
        // Drawn until its height settles (a list that came in grows it).
        for _ in 0..3 {
            let h = draw(a, p);
            if (h - p.h).abs() < 0.5 {
                break;
            }
            p.h = h;
            place(p);
        }
        if !p.closing && !unsafe { IsWindowVisible(p.hwnd) }.as_bool() {
            place(p);
            unsafe {
                let _ = ShowWindow(p.hwnd, SW_SHOWNA);
                let _ = SetForegroundWindow(p.hwnd);
            }
        }
        false
    });
    if done {
        finish_close(a);
    }
}

/// Under the anchor, centred on it, kept on its display.
fn place(p: &mut Panel) {
    let mon = unsafe { MonitorFromPoint(POINT { x: p.anchor.left, y: p.anchor.bottom }, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(mon, &mut mi) };
    let m = mi.rcMonitor;
    let (pw, ph) = ((W * p.scale).ceil() as i32, (p.h * p.scale).ceil() as i32);
    let margin = (8.0 * p.scale).round() as i32;
    let cx = (p.anchor.left + p.anchor.right) / 2;
    let x = (cx - pw / 2).clamp(m.left + margin, (m.right - margin - pw).max(m.left + margin));
    let y = p.anchor.bottom + (5.0 * p.scale).round() as i32;
    unsafe {
        let _ = SetWindowPos(p.hwnd, Some(HWND_TOPMOST), x, y, pw, ph, SWP_NOACTIVATE);
    }
    let _ = p.gfx.resize(pw as u32, ph as u32);
}

// ---------------- drawing ----------------

struct Dc<'a> {
    g: &'a Gfx,
    hits: Vec<(Hit, [f32; 4])>,
    hot: Option<Hit>,
    hover: f32,
    press: Option<Hit>,
    /// The list's scroll (in), and how far it can go (out).
    scroll: f32,
    scroll_max: f32,
}

impl Dc<'_> {
    /// A list of `n` rows `rh` tall, at most `max` shown: the rest scroll smoothly under a clip,
    /// rows easing out at the edges, with a thin scroll bar. `row` draws row `i` at `y`.
    /// Returns the y under the list.
    fn list(&mut self, y: f32, n: usize, rh: f32, max: usize, mut row: impl FnMut(&mut Self, usize, f32)) -> f32 {
        let vh = n.min(max) as f32 * rh;
        let total = n as f32 * rh;
        self.scroll_max = (total - vh).max(0.0);
        let off = self.g.whole(self.scroll.clamp(0.0, self.scroll_max));
        let first_hit = self.hits.len();
        let base = self.g.alpha.get();
        self.g.clip(0.0, y, W, vh);
        for i in 0..n {
            let ry = y + i as f32 * rh - off;
            if ry + rh <= y || ry >= y + vh {
                continue;
            }
            let shown = ((ry + rh - y).min(y + vh - ry) / rh).clamp(0.0, 1.0);
            self.g.alpha.set(base * (0.15 + 0.85 * shown));
            row(self, i, ry);
        }
        self.g.alpha.set(base);
        self.g.unclip();
        // Only what shows takes clicks.
        for h in &mut self.hits[first_hit..] {
            let top = h.1[1].max(y);
            let bottom = (h.1[1] + h.1[3]).min(y + vh);
            h.1[1] = top;
            h.1[3] = (bottom - top).max(0.0);
        }
        if self.scroll_max > 0.0 {
            let bh = (vh * vh / total).max(24.0);
            let by = y + (vh - bh) * off / self.scroll_max;
            self.g.fill_rrect(W - 6.0, by, 3.0, bh, 1.5, fg(0.25));
        }
        y + vh
    }
    fn hit(&mut self, h: Hit, r: [f32; 4]) {
        self.hits.push((h, r));
    }
    /// How lit `h` is: hovered (eased in), fully while pressed.
    fn lit(&self, h: Hit) -> f32 {
        if self.press == Some(h) {
            1.0
        } else if self.hot == Some(h) {
            self.hover
        } else {
            0.0
        }
    }
    /// A full-width row's hover wash.
    fn row_bg(&self, h: Hit, y: f32, rh: f32) {
        let l = self.lit(h);
        if l > 0.01 {
            self.g.fill_rrect(PAD - 6.0, y, W - (PAD - 6.0) * 2.0, rh, 8.0, fg(0.1 * l));
        }
    }
    fn sep(&self, y: f32) {
        self.g.fill_rect(PAD, y, W - PAD * 2.0, 1.0, fg(0.1));
    }
    fn switch(&mut self, h: Hit, x: f32, cy: f32, on: Option<bool>) {
        let (sw, sh) = (34.0, 20.0);
        let on_ = on.unwrap_or(false);
        let track = if on.is_none() { fg(0.08) } else if on_ { BLUE } else { fg(0.2 + 0.06 * self.lit(h)) };
        self.g.fill_rrect(x, cy - sh / 2.0, sw, sh, sh / 2.0, track);
        let kx = if on_ { x + sw - sh / 2.0 } else { x + sh / 2.0 };
        self.g.circle(kx, cy, sh / 2.0 - 2.0, hex(0xFFFFFF, if on.is_none() { 0.4 } else { 1.0 }));
        if on.is_some() {
            self.hit(h, [x - 4.0, cy - 14.0, sw + 8.0, 28.0]);
        }
    }
    /// A plain clickable line ("Wi-Fi Settings…").
    fn link(&mut self, h: Hit, label: &str, y: f32) -> f32 {
        self.row_bg(h, y, 28.0);
        self.g.text(label, PAD + 4.0, y, W - PAD * 2.0 - 8.0, 28.0, 13.0, MEDIUM, Align::Left, fg(0.96));
        self.hit(h, [PAD - 6.0, y, W - (PAD - 6.0) * 2.0, 28.0]);
        y + 28.0
    }
    fn header(&mut self, title: &str, back: bool, y: f32) {
        let mut tx = PAD + 4.0;
        if back {
            let l = self.lit(Hit::Back);
            if l > 0.01 {
                self.g.circle(PAD + 10.0, y + 16.0, 13.0, fg(0.12 * l));
            }
            self.g.icon(ic::BACK, PAD + 10.0, y + 16.0, 11.0, fg(0.96));
            self.hit(Hit::Back, [PAD - 4.0, y + 2.0, 28.0, 28.0]);
            tx = PAD + 28.0;
        }
        self.g.text(title, tx, y, 200.0, 32.0, 15.0, BOLD, Align::Left, fg(0.96));
    }
}

/// Draws the panel; returns the height its content needs.
fn draw(a: &App, p: &mut Panel) -> f32 {
    if !p.gfx.begin(p.scale) {
        return p.h;
    }
    // The app's theme: its material and ink.
    let look = crate::dock::theme::menu_look(a);
    INK.with(|i| i.set(look.ink));
    if p.look != Some(look) {
        look.apply(p.hwnd);
        p.look = Some(look);
    }
    let ap = p.appear.value.clamp(0.0, 1.0);
    p.gfx.alpha.set(ap * p.fade.value.clamp(0.25, 1.0));
    // Drops from the bar: a little scale and slide from its top centre.
    let base = p.gfx.push_xf(0.96 + 0.04 * ap, W / 2.0, 0.0, 0.0, -6.0 * (1.0 - ap));
    let (s, ph) = (p.scale, p.h);
    if let Some(geo) = p
        .gfx
        .geometry(|k| unsafe {
            use windows::Win32::Graphics::Direct2D::Common::*;
            let (w, h) = (W * s, ph * s);
            k.BeginFigure(crate::gfx::v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            k.AddLine(crate::gfx::v2(w, 0.0));
            k.AddLine(crate::gfx::v2(w, h));
            k.AddLine(crate::gfx::v2(0.0, h));
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
        .and_then(|g| windows::core::Interface::cast::<windows::Win32::Graphics::Direct2D::ID2D1Geometry>(&g).ok())
    {
        let _ = p.gfx.set_shape(&geo, look.tint, look.glass);
    }
    p.gfx.stroke_rrect(0.5, 0.5, W - 1.0, ph - 1.0, 8.0, 1.0, fg(0.09));
    let mut icons = std::mem::take(&mut p.icons);
    let mut tray_icons = std::mem::take(&mut p.tray_icons);
    let mut dc = Dc { g: &p.gfx, hits: Vec::new(), hot: p.hot, hover: p.hover.value.clamp(0.0, 1.0), press: p.press, scroll: p.scroll.value, scroll_max: 0.0 };
    let h = match p.kind {
        Kind::Control => control(a, &mut dc),
        Kind::Wifi => wifi(a, p, &mut dc),
        Kind::Bluetooth => bluetooth(a, p, &mut dc),
        Kind::Notes => notes(a, &mut icons, &mut dc),
        Kind::Calendar => calendar(a, p, &mut dc),
        Kind::Music => music(a, &mut dc),
        Kind::Tray => tray(a, &mut tray_icons, &mut dc),
    };
    // Progress moves on its own while it plays: a tick redraws it.
    unsafe {
        if p.kind == Kind::Music && a.media.as_ref().is_some_and(|m| m.playing) && !p.closing {
            SetTimer(Some(p.hwnd), T_TICK, 500, None);
        } else {
            let _ = KillTimer(Some(p.hwnd), T_TICK);
        }
    }
    let (hits, scroll_max) = (dc.hits, dc.scroll_max);
    p.hits = hits;
    p.scroll_max = scroll_max;
    p.icons = icons;
    p.tray_icons = tray_icons;
    p.gfx.set_xf(base);
    p.gfx.alpha.set(1.0);
    let _ = p.gfx.end();
    h
}

fn wifi_glyph(bars: u8) -> char {
    match bars {
        0 | 1 => ic::WIFI_1,
        2 => ic::WIFI_2,
        3 => ic::WIFI_3,
        _ => ic::WIFI,
    }
}

fn control(a: &App, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let mut y = PAD;
    // ---- Wi-Fi and Bluetooth: the circle switches, the rest opens the list ----
    let tw = (W - PAD * 2.0 - 8.0) / 2.0;
    let th = 58.0;
    let net = a.net.as_ref();
    let wifi_sub = match (a.radios.wifi, net) {
        (Some(false), _) => "Off".to_string(),
        (_, Some(n)) if n.wifi && !n.name.is_empty() => n.name.clone(),
        (_, Some(n)) if n.online && !n.wifi => "Ethernet".to_string(),
        (None, _) => "Unavailable".to_string(),
        _ => "Not connected".to_string(),
    };
    let bt_on = a.radios.bluetooth;
    let bt_sub = match bt_on {
        None => "Unavailable".to_string(),
        Some(false) => "Off".to_string(),
        Some(true) => match a.bt.iter().filter(|d| d.connected).count() {
            0 => "On".to_string(),
            1 => a.bt.iter().find(|d| d.connected).map(|d| d.name.clone()).unwrap_or_default(),
            n => format!("{n} devices"),
        },
    };
    for (i, (title, sub, glyph, on, q, view)) in [("Wi-Fi", wifi_sub, ic::WIFI, a.radios.wifi, 0u8, Kind::Wifi), ("Bluetooth", bt_sub, ic::BLUETOOTH, bt_on, 1, Kind::Bluetooth)].into_iter().enumerate() {
        let x = PAD + i as f32 * (tw + 8.0);
        g.fill_rrect(x, y, tw, th, 12.0, fg(0.07 + 0.05 * dc.lit(Hit::View(view))));
        let (cx, cy) = (x + 25.0, y + th / 2.0);
        let active = on == Some(true);
        let lit = dc.lit(Hit::Quick(q));
        g.circle(cx, cy, 15.0, if on.is_none() { fg(0.06) } else if active { BLUE } else { fg(0.14 + 0.08 * lit) });
        g.icon(glyph, cx, cy, 13.0, if on.is_none() { fg(0.4) } else if active { ON_BLUE } else { fg(0.96) });
        if on.is_some() {
            dc.hit(Hit::Quick(q), [cx - 17.0, cy - 17.0, 34.0, 34.0]);
        }
        let tx = cx + 23.0;
        g.text(title, tx, cy - 17.0, x + tw - tx - 18.0, 17.0, 12.5, SEMIBOLD, Align::Left, fg(0.96));
        g.text(&sub, tx, cy + 1.0, x + tw - tx - 18.0, 15.0, 11.0, MEDIUM, Align::Left, fg(0.62));
        g.icon(ic::FORWARD, x + tw - 12.0, cy, 9.0, fg(0.4));
        dc.hit(Hit::View(view), [tx - 4.0, y, x + tw - tx + 4.0, th]);
    }
    y += th + 8.0;
    // ---- quick switches ----
    let mic_off = a.mic_muted == Some(true);
    let tiles = [(6u8, ic::LEAF, "Power saver", a.power_saver), (3, ic::SUN, "Keep awake", a.awake), (2, if mic_off { ic::MIC_OFF } else { ic::MIC }, "Mic off", mic_off), (5, ic::SCISSORS, "Snip", false)];
    let sw = (W - PAD * 2.0 - 8.0 * 3.0) / 4.0;
    let sh = 66.0;
    for (i, (q, glyph, label, on)) in tiles.into_iter().enumerate() {
        let x = PAD + i as f32 * (sw + 8.0);
        let l = dc.lit(Hit::Quick(q));
        g.fill_rrect(x, y, sw, sh, 12.0, fg(0.07 + 0.05 * l));
        g.circle(x + sw / 2.0, y + 23.0, 14.0, if on { BLUE } else { fg(0.12) });
        g.icon(glyph, x + sw / 2.0, y + 23.0, 12.0, if on { ON_BLUE } else { fg(0.96) });
        g.text(label, x + 2.0, y + 41.0, sw - 4.0, 18.0, 10.5, MEDIUM, Align::Center, if on { fg(0.96) } else { fg(0.62) });
        dc.hit(Hit::Quick(q), [x, y, sw, sh]);
    }
    y += sh + 8.0;
    // ---- display and sound: tall, round sliders, the icon riding in the fill ----
    let vol = a.volume_level();
    for (k, title, v) in [(0u8, "Display", a.brightness), (1, "Sound", vol)] {
        let bh = 76.0;
        g.fill_rrect(PAD, y, W - PAD * 2.0, bh, 14.0, fg(0.07));
        g.text(title, PAD + 14.0, y + 8.0, 140.0, 20.0, 12.5, SEMIBOLD, Align::Left, fg(0.96));
        g.text(&format!("{}%", (v.clamp(0.0, 1.0) * 100.0).round()), W - PAD - 74.0, y + 8.0, 60.0, 20.0, 12.0, MEDIUM, Align::Right, fg(0.62));
        let (sx, sy, sw_, sh_) = (PAD + 12.0, y + 36.0, W - PAD * 2.0 - 24.0, 30.0);
        let l = dc.lit(Hit::Slider(k));
        g.fill_rrect(sx, sy, sw_, sh_, sh_ / 2.0, fg(0.13 + 0.04 * l));
        let filled = (sw_ * v.clamp(0.0, 1.0)).max(sh_);
        g.fill_rrect(sx, sy, filled, sh_, sh_ / 2.0, hex(0xF5F5FA, 0.96));
        // A soft edge where the fill ends, like a knob.
        // A faint ring sets it off a white fill on light glass.
        g.circle(sx + filled - sh_ / 2.0, sy + sh_ / 2.0, sh_ / 2.0 - 2.0, fg(0.12));
        g.circle(sx + filled - sh_ / 2.0, sy + sh_ / 2.0, sh_ / 2.0 - 3.0, hex(0xFFFFFF, 1.0));
        let glyph = if k == 0 { ic::SUN } else if a.muted || vol < 0.01 { ic::MUTE } else if vol < 0.34 { ic::VOL_1 } else if vol < 0.67 { ic::VOL_2 } else { ic::VOL_3 };
        g.icon(glyph, sx + 15.0, sy + sh_ / 2.0, 13.0, hex(0x15151D, 0.78));
        if k == 1 {
            // The speaker mutes.
            dc.hit(Hit::Mute, [sx, sy, 30.0, sh_]);
        }
        dc.hit(Hit::Slider(k), [sx, sy - 6.0, sw_, sh_ + 12.0]);
        y += bh + 8.0;
    }
    y - 8.0 + PAD
}

fn wifi(a: &App, p: &Panel, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let mut y = PAD - 2.0;
    dc.header("Wi-Fi", p.from_control, y);
    dc.switch(Hit::Quick(0), W - PAD - 38.0, y + 16.0, a.radios.wifi);
    y += 36.0;
    dc.sep(y);
    y += 6.0;
    if a.radios.wifi == Some(false) {
        g.text("Wi-Fi is off", PAD + 4.0, y, W - PAD * 2.0, 30.0, 12.5, MEDIUM, Align::Left, fg(0.4));
        y += 30.0;
    } else {
        g.text("Networks", PAD + 4.0, y, 140.0, 22.0, 11.5, SEMIBOLD, Align::Left, fg(0.4));
        if a.wifi_busy {
            g.text("Looking…", W - PAD - 120.0, y, 116.0, 22.0, 11.0, MEDIUM, Align::Right, fg(0.4));
        } else {
            let l = dc.lit(Hit::Rescan);
            g.icon(ic::REFRESH, W - PAD - 10.0, y + 11.0, 10.0, if l > 0.5 { fg(0.96) } else { fg(0.4) });
            dc.hit(Hit::Rescan, [W - PAD - 24.0, y, 26.0, 22.0]);
        }
        y += 22.0;
        match &a.wifi {
            Some(Ok(list)) if !list.is_empty() => {
                y = dc.list(y, list.len(), ROW, LIST_MAX, |dc, i, ry| {
                    let n = &list[i];
                    let g = dc.g;
                    dc.row_bg(Hit::Net(i), ry, ROW);
                    g.icon(wifi_glyph(n.bars), PAD + 14.0, ry + ROW / 2.0, 13.0, if n.connected { BLUE } else { fg(0.96) });
                    let right = if n.secure { 40.0 } else { 22.0 };
                    g.text(&n.ssid, PAD + 34.0, ry, W - PAD * 2.0 - 34.0 - right, ROW, 13.0, if n.connected { SEMIBOLD } else { MEDIUM }, Align::Left, fg(0.96));
                    if n.secure {
                        g.icon(ic::LOCK, W - PAD - 30.0, ry + ROW / 2.0, 10.0, fg(0.4));
                    }
                    if n.connected {
                        g.icon(ic::CHECK, W - PAD - 12.0, ry + ROW / 2.0, 10.0, BLUE);
                    }
                    dc.hit(Hit::Net(i), [PAD - 6.0, ry, W - (PAD - 6.0) * 2.0, ROW]);
                });
            }
            // Still looking (the adapter can take a moment): say so rather than the error.
            Some(Err(_)) if a.wifi_busy => {
                g.text("Looking for networks…", PAD + 4.0, y, W - PAD * 2.0, 30.0, 12.0, MEDIUM, Align::Left, fg(0.4));
                y += 30.0;
            }
            Some(Err(e)) => {
                g.text(e, PAD + 4.0, y, W - PAD * 2.0 - 8.0, 30.0, 12.0, MEDIUM, Align::Left, fg(0.4));
                y += 30.0;
            }
            _ => {
                g.text(if a.wifi_busy { "Looking for networks…" } else { "No networks found" }, PAD + 4.0, y, W - PAD * 2.0, 30.0, 12.0, MEDIUM, Align::Left, fg(0.4));
                y += 30.0;
            }
        }
        if let Some((ssid, typed)) = &p.pw {
            y += 4.0;
            g.text(&format!("Password for {ssid}"), PAD + 4.0, y, W - PAD * 2.0, 20.0, 11.5, SEMIBOLD, Align::Left, fg(0.62));
            y += 22.0;
            let fw = W - PAD * 2.0 - 70.0;
            g.fill_rrect(PAD, y, fw, 30.0, 8.0, fg(0.08));
            g.stroke_rrect(PAD + 0.5, y + 0.5, fw - 1.0, 29.0, 8.0, 1.0, [BLUE[0], BLUE[1], BLUE[2], 0.8]);
            let dots: String = "•".repeat(typed.chars().count());
            let shown = if dots.is_empty() { 0.0 } else { g.measure(&dots, 13.0, MEDIUM) };
            g.text(&dots, PAD + 10.0, y, fw - 20.0, 30.0, 13.0, MEDIUM, Align::Left, fg(0.96));
            g.fill_rect(PAD + 10.0 + shown.min(fw - 20.0) + 1.0, y + 8.0, 1.5, 14.0, BLUE);
            dc.hit(Hit::PwField, [PAD, y, fw, 30.0]);
            let bx = PAD + fw + 8.0;
            g.fill_rrect(bx, y, 62.0, 30.0, 8.0, hex(0x0A84FF, 0.85 + 0.15 * dc.lit(Hit::PwJoin)));
            g.text("Join", bx, y, 62.0, 30.0, 12.5, SEMIBOLD, Align::Center, ON_BLUE);
            dc.hit(Hit::PwJoin, [bx, y, 62.0, 30.0]);
            y += 36.0;
        } else if let Some(note) = &a.wifi_note {
            g.text(note, PAD + 4.0, y, W - PAD * 2.0, 24.0, 11.5, MEDIUM, Align::Left, fg(0.62));
            y += 24.0;
        }
    }
    y += 4.0;
    dc.sep(y);
    y += 5.0;
    y = dc.link(Hit::Settings, "Wi-Fi Settings…", y);
    y + PAD - 6.0
}

fn bluetooth(a: &App, p: &Panel, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let mut y = PAD - 2.0;
    dc.header("Bluetooth", p.from_control, y);
    dc.switch(Hit::Quick(1), W - PAD - 38.0, y + 16.0, a.radios.bluetooth);
    y += 36.0;
    dc.sep(y);
    y += 6.0;
    if a.radios.bluetooth == Some(false) {
        g.text("Bluetooth is off", PAD + 4.0, y, W - PAD * 2.0, 30.0, 12.5, MEDIUM, Align::Left, fg(0.4));
        y += 30.0;
    } else {
        g.text("Devices", PAD + 4.0, y, 140.0, 22.0, 11.5, SEMIBOLD, Align::Left, fg(0.4));
        if a.bt_busy {
            g.text("Looking…", W - PAD - 120.0, y, 116.0, 22.0, 11.0, MEDIUM, Align::Right, fg(0.4));
        }
        y += 22.0;
        if a.bt.is_empty() {
            g.text(if a.bt_busy { "Looking for devices…" } else { "No devices" }, PAD + 4.0, y, W - PAD * 2.0, 30.0, 12.0, MEDIUM, Align::Left, fg(0.4));
            y += 30.0;
        }
        y = dc.list(y, a.bt.len(), ROW, LIST_MAX, |dc, i, ry| {
            let d = &a.bt[i];
            let g = dc.g;
            dc.row_bg(Hit::Dev(i), ry, ROW);
            g.circle(PAD + 14.0, ry + ROW / 2.0, 12.0, if d.connected { BLUE } else { fg(0.12) });
            g.icon(ic::BLUETOOTH, PAD + 14.0, ry + ROW / 2.0, 11.0, if d.connected { ON_BLUE } else { fg(0.96) });
            g.text(&d.name, PAD + 34.0, ry, W - PAD * 2.0 - 110.0, ROW, 13.0, MEDIUM, Align::Left, fg(0.96));
            let state = if d.connected { "Connected" } else if d.paired { "Paired" } else { "Pair" };
            g.text(state, W - PAD - 84.0, ry, 80.0, ROW, 11.5, MEDIUM, Align::Right, if d.paired || d.connected { fg(0.4) } else { BLUE });
            dc.hit(Hit::Dev(i), [PAD - 6.0, ry, W - (PAD - 6.0) * 2.0, ROW]);
        });
        if let Some(note) = &a.bt_note {
            g.text(note, PAD + 4.0, y, W - PAD * 2.0, 24.0, 11.5, MEDIUM, Align::Left, fg(0.62));
            y += 24.0;
        }
    }
    y += 4.0;
    dc.sep(y);
    y += 5.0;
    if a.radios.bluetooth != Some(false) {
        y = dc.link(Hit::Rescan, if a.bt_busy { "Looking for devices…" } else { "Look for nearby devices" }, y);
    }
    y = dc.link(Hit::Settings, "Bluetooth Settings…", y);
    y + PAD - 6.0
}

fn ago(at_ms: i64, now: i64) -> String {
    let m = (now - at_ms).max(0) / 60_000;
    match m {
        0 => "now".into(),
        1..=59 => format!("{m}m ago"),
        60..=1439 => format!("{}h ago", m / 60),
        _ => format!("{}d ago", m / 1440),
    }
}

fn notes(a: &App, icons: &mut HashMap<u32, Image>, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let mut y = PAD - 2.0;
    let list: Vec<&crate::notify::Note> = a.visible_notes().collect();
    dc.header("Notifications", false, y);
    if !list.is_empty() {
        let l = dc.lit(Hit::ClearNotes);
        g.fill_rrect(W - PAD - 74.0, y + 5.0, 74.0, 22.0, 11.0, fg(0.1 + 0.08 * l));
        g.text("Clear all", W - PAD - 74.0, y + 5.0, 74.0, 22.0, 11.5, SEMIBOLD, Align::Center, fg(0.96));
        dc.hit(Hit::ClearNotes, [W - PAD - 74.0, y + 5.0, 74.0, 22.0]);
    }
    y += 38.0;
    if list.is_empty() {
        g.icon(ic::BELL, W / 2.0, y + 26.0, 22.0, fg(0.4));
        g.text("No new notifications", PAD, y + 44.0, W - PAD * 2.0, 22.0, 12.5, MEDIUM, Align::Center, fg(0.4));
        y += 78.0;
    } else {
        let now = now_ms();
        icons.retain(|id, _| list.iter().any(|n| n.id == *id));
        y = dc.list(y, list.len(), CARD, NOTES_MAX, |dc, i, y| {
            let n = list[i];
            let g = dc.g;
            let l = dc.lit(Hit::Note(n.id));
            g.fill_rrect(PAD, y, W - PAD * 2.0, CARD - 6.0, 12.0, fg(0.07 + 0.05 * l));
            let ix = PAD + 10.0;
            if let Some((w, h, px)) = &n.icon {
                let img = icons.entry(n.id).or_insert_with(|| Image::new(*w, *h, px.clone()));
                g.image(img, ix, y + 10.0, 22.0, 22.0, 5.0, 1.0);
            } else {
                g.fill_rrect(ix, y + 10.0, 22.0, 22.0, 6.0, fg(0.14));
                g.icon(ic::BELL, ix + 11.0, y + 21.0, 11.0, fg(0.96));
            }
            let tx = ix + 30.0;
            let tw = W - PAD - 10.0 - tx;
            g.text(&n.app, tx, y + 6.0, tw - 60.0, 16.0, 10.5, SEMIBOLD, Align::Left, fg(0.4));
            // Hovering a card offers its close button where its time was.
            if matches!(dc.hot, Some(Hit::Note(id) | Hit::NoteClose(id)) if id == n.id) {
                let cl = dc.lit(Hit::NoteClose(n.id));
                g.circle(W - PAD - 16.0, y + 14.0, 9.0, fg(0.14 + 0.12 * cl));
                g.icon(ic::CLOSE, W - PAD - 16.0, y + 14.0, 7.5, fg(0.96));
            } else {
                g.text(&ago(n.at_ms, now), tx, y + 6.0, tw, 16.0, 10.5, MEDIUM, Align::Right, fg(0.4));
            }
            g.text(&n.title, tx, y + 21.0, tw, 17.0, 12.5, SEMIBOLD, Align::Left, fg(0.96));
            g.text(&n.body.replace(['\r', '\n'], " "), tx, y + 37.0, tw, 17.0, 11.5, MEDIUM, Align::Left, fg(0.62));
            // The close button first: it sits over the card.
            dc.hit(Hit::NoteClose(n.id), [W - PAD - 28.0, y + 3.0, 24.0, 22.0]);
            dc.hit(Hit::Note(n.id), [PAD, y, W - PAD * 2.0, CARD - 6.0]);
        });
    }
    dc.sep(y);
    y += 5.0;
    y = dc.link(Hit::WinNotes, "Windows notification center", y);
    y = dc.link(Hit::Settings, "Notification Settings…", y);
    y + PAD - 6.0
}

fn calendar(a: &App, p: &Panel, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let now = now_ms();
    let today = local_at(now);
    let (yr, mo, _) = crate::store::add_months(today.year as i64, today.month as i64, 1, p.cal_off);
    let mut y = PAD - 2.0;
    let title = if yr == today.year as i64 { MONTHS[(mo - 1) as usize].to_string() } else { format!("{} {yr}", MONTHS[(mo - 1) as usize]) };
    g.text(&title, PAD + 4.0, y, 180.0, 32.0, 15.0, BOLD, Align::Left, fg(0.96));
    for (d, cx, glyph) in [(-1i8, W - PAD - 46.0, ic::BACK), (1, W - PAD - 14.0, ic::FORWARD)] {
        let l = dc.lit(Hit::Month(d));
        if l > 0.01 {
            g.circle(cx, y + 16.0, 13.0, fg(0.12 * l));
        }
        g.icon(glyph, cx, y + 16.0, 10.0, fg(0.96));
        dc.hit(Hit::Month(d), [cx - 14.0, y + 2.0, 28.0, 28.0]);
    }
    if p.cal_off != 0 {
        let l = dc.lit(Hit::Month(0));
        g.fill_rrect(W - PAD - 126.0, y + 6.0, 56.0, 20.0, 10.0, fg(0.1 + 0.08 * l));
        g.text("Today", W - PAD - 126.0, y + 6.0, 56.0, 20.0, 11.0, SEMIBOLD, Align::Center, fg(0.96));
        dc.hit(Hit::Month(0), [W - PAD - 126.0, y + 6.0, 56.0, 20.0]);
    }
    y += 36.0;
    let cw = (W - PAD * 2.0) / 7.0;
    for (d, s) in ["M", "T", "W", "T", "F", "S", "S"].iter().enumerate() {
        g.text(s, PAD + d as f32 * cw, y, cw, 16.0, 10.5, SEMIBOLD, Align::Center, fg(0.4));
    }
    y += 20.0;
    let (lead, len) = crate::store::month_grid(yr, mo);
    let rows = (lead + len + 6) / 7;
    let ch = 32.0;
    let day0 = crate::store::days_from_civil(yr, mo, 1);
    let today_n = crate::store::days_from_civil(today.year as i64, today.month as i64, today.day as i64);
    let sel = p.cal_sel.unwrap_or(today_n);
    for d in 1..=len {
        let cell = lead + d - 1;
        let (col, row) = ((cell % 7) as f32, (cell / 7) as f32);
        let (cx, cy) = (PAD + col * cw + cw / 2.0, y + row * ch + ch / 2.0 - 2.0);
        let n = day0 + d - 1;
        let is_today = n == today_n;
        let l = dc.lit(Hit::Day(n));
        if is_today {
            g.circle(cx, cy, 13.0, BLUE);
        } else if n == sel {
            g.circle(cx, cy, 13.0, fg(0.2));
        } else if l > 0.01 {
            g.circle(cx, cy, 13.0, fg(0.1 * l));
        }
        let ink = if is_today { ON_BLUE } else if col < 5.0 { fg(0.96) } else { fg(0.62) };
        g.text(&d.to_string(), cx - cw / 2.0, cy - 10.0, cw, 20.0, 12.5, if is_today { BOLD } else { MEDIUM }, Align::Center, ink);
        let key = crate::store::fmt_date(yr, mo, d);
        if a.events.iter().any(|e| local_at(e.start).key() == key) {
            g.circle(cx, cy + 11.0, 1.8, if is_today { fg(0.96) } else { fg(0.62) });
        }
        dc.hit(Hit::Day(n), [cx - cw / 2.0, cy - ch / 2.0, cw, ch]);
    }
    y += rows as f32 * ch + 4.0;
    dc.sep(y);
    y += 8.0;
    // ---- the picked day's events ----
    let day_ms = crate::store::local_midnight(now) + (sel - today_n) * DAY_MS;
    let dl = local_at(day_ms + 12 * 3_600_000);
    let label = if sel == today_n { "Today".to_string() } else if sel == today_n + 1 { "Tomorrow".to_string() } else { format!("{} {}", dl.day, MONTHS[(dl.month as usize + 11) % 12]) };
    g.text(&label, PAD + 4.0, y, W - PAD * 2.0, 20.0, 12.5, SEMIBOLD, Align::Left, fg(0.96));
    y += 24.0;
    let key = dl.key();
    let mut evs: Vec<&crate::calendar::Event> = a.events.iter().filter(|e| local_at(e.start).key() == key).collect();
    evs.sort_by_key(|e| (!e.all_day, e.start));
    if evs.is_empty() {
        g.text("No events", PAD + 4.0, y, W - PAD * 2.0, 22.0, 12.0, MEDIUM, Align::Left, fg(0.4));
        y += 24.0;
    }
    for e in evs.iter().take(5) {
        g.fill_rrect(PAD + 4.0, y + 4.0, 3.0, 22.0, 1.5, BLUE);
        let when = if e.all_day { "All day".to_string() } else { format!("{}–{}", local_at(e.start).hhmm(), local_at(e.end).hhmm()) };
        g.text(&e.title, PAD + 14.0, y, W - PAD * 2.0 - 110.0, 30.0, 12.5, MEDIUM, Align::Left, fg(0.96));
        g.text(&when, W - PAD - 96.0, y, 92.0, 30.0, 11.0, MEDIUM, Align::Right, fg(0.4));
        y += 30.0;
    }
    y += 2.0;
    dc.sep(y);
    y += 5.0;
    y = dc.link(Hit::Settings, "Date & Time Settings…", y);
    y + PAD - 6.0
}

fn mmss(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

fn music(a: &App, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let mut y = PAD + 2.0;
    let Some(m) = &a.media else {
        g.icon(ic::MUSIC, W / 2.0, y + 26.0, 22.0, fg(0.4));
        g.text("Nothing playing", PAD, y + 44.0, W - PAD * 2.0, 22.0, 12.5, MEDIUM, Align::Center, fg(0.4));
        return y + 78.0;
    };
    // The notch's Media page in small: large rounded artwork, title over "artist · app", the
    // accent waveform scrubber, and drawn transport glyphs that lift on hover and sink on press.
    let (x0, x1) = (PAD + 4.0, W - PAD - 4.0);
    let side = 76.0;
    match &a.art {
        Some(img) => g.image(img, x0, y, side, side, 12.0, 1.0),
        None => {
            g.fill_rrect(x0, y, side, side, 12.0, fg(0.1));
            g.icon(ic::MUSIC, x0 + side / 2.0, y + side / 2.0, 24.0, fg(0.45));
        }
    }
    let (tx, tw) = (x0 + side + 14.0, x1 - x0 - side - 14.0);
    let sub = [m.artist.as_str(), m.app.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
    g.text(&m.title, tx, y + 14.0, tw, 22.0, 15.0, SEMIBOLD, Align::Left, fg(0.96));
    g.text(&sub, tx, y + 38.0, tw, 18.0, 12.5, MEDIUM, Align::Left, fg(0.6));
    y += side + 22.0;
    // ---- scrubber ----
    let pos = m.position();
    let f = if m.dur_ms > 0 { (pos as f32 / m.dur_ms as f32).clamp(0.0, 1.0) } else { 0.0 };
    let accent = if a.art.is_some() { crate::theme::mix(a.accent, hex(0xFFFFFF, 1.0), 0.10) } else { hex(0xEA41C9, 1.0) };
    let ink = INK.with(|i| i.get());
    // ponytail: the wave holds still (time 0): the panel redraws twice a second, not every frame.
    crate::ui::media_progress(g, x0, y, x1 - x0, f, dc.lit(Hit::Seek), (0.0, m.playing as u8 as f32), accent, m.can_seek || f > 0.0, ink);
    if m.can_seek && m.dur_ms > 0 {
        dc.hit(Hit::Seek, [x0, y - 12.0, x1 - x0, 24.0]);
    }
    let (left, right) = if m.dur_ms > 0 { (mmss(pos), mmss(m.dur_ms)) } else { ("Live".into(), String::new()) };
    g.text(&left, x0, y + 8.0, 80.0, 16.0, 11.0, MEDIUM, Align::Left, fg(0.5));
    g.text(&right, x1 - 80.0, y + 8.0, 80.0, 16.0, 11.0, MEDIUM, Align::Right, fg(0.5));
    y += 30.0;
    // ---- transport ----
    let cy = y + 26.0;
    let c = fg(0.96);
    for (i, (dx, r)) in [(-64.0, 20.0), (0.0, 25.0), (64.0, 20.0)].into_iter().enumerate() {
        let (cx, h) = (W / 2.0 + dx, Hit::Media(i as u8));
        let l = dc.lit(h);
        if l > 0.01 {
            g.circle(cx, cy, r, fg(0.1 * l));
        }
        let s = if dc.press == Some(h) { 0.86 } else { 1.0 + 0.04 * l };
        crate::ui::scaled(g, s, cx, cy, || match i {
            0 => crate::ui::skip_glyph(g, cx, cy, 20.0, -1.0, c),
            2 => crate::ui::skip_glyph(g, cx, cy, 20.0, 1.0, c),
            _ if m.playing => crate::ui::pause_glyph(g, cx, cy, 20.0, c),
            _ => crate::ui::play_glyph(g, cx, cy, 22.0, c),
        });
        dc.hit(h, [cx - r, cy - r, r * 2.0, r * 2.0]);
    }
    cy + 25.0 + PAD
}

fn tray(a: &App, icons: &mut HashMap<String, Image>, dc: &mut Dc) -> f32 {
    let g = dc.g;
    let mut y = PAD - 2.0;
    let apps = crate::menubar::tray_apps(a);
    dc.header("Background apps", false, y);
    if !apps.is_empty() {
        g.text(&apps.len().to_string(), W - PAD - 64.0, y, 60.0, 32.0, 12.0, MEDIUM, Align::Right, fg(0.4));
    }
    y += 32.0;
    g.text("Click to open, right-click for more", PAD + 4.0, y - 4.0, W - PAD * 2.0, 18.0, 11.0, MEDIUM, Align::Left, fg(0.4));
    y += 18.0;
    dc.sep(y);
    y += 6.0;
    icons.retain(|exe, _| apps.iter().any(|t| &t.1 == exe));
    if apps.is_empty() {
        g.text("Nothing running in the background", PAD + 4.0, y, W - PAD * 2.0, 30.0, 12.0, MEDIUM, Align::Left, fg(0.4));
        y += 30.0;
    }
    y = dc.list(y, apps.len(), ROW, TRAY_MAX, |dc, i, ry| {
        let (name, exe, img) = &apps[i];
        let g = dc.g;
        dc.row_bg(Hit::App(i), ry, ROW);
        match img {
            Some(px) => {
                let im = icons.entry(exe.clone()).or_insert_with(|| Image::new(px.0, px.1, px.2.clone()));
                g.app_icon(im, PAD + 4.0, ry + (ROW - 24.0) / 2.0, 24.0);
            }
            None => {
                g.fill_rrect(PAD + 4.0, ry + (ROW - 24.0) / 2.0, 24.0, 24.0, 6.0, fg(0.14));
                g.icon(ic::APPS, PAD + 16.0, ry + ROW / 2.0, 12.0, fg(0.96));
            }
        }
        g.text(name, PAD + 38.0, ry, W - PAD * 2.0 - 46.0, ROW, 13.0, MEDIUM, Align::Left, fg(0.96));
        dc.hit(Hit::App(i), [PAD - 6.0, ry, W - (PAD - 6.0) * 2.0, ROW]);
    });
    y += 4.0;
    dc.sep(y);
    y += 5.0;
    y = dc.link(Hit::Settings, "Notification area settings…", y);
    y + PAD - 6.0
}

// ---------------- input ----------------

fn hit_at(p: &Panel, x: f32, y: f32) -> Option<Hit> {
    p.hits.iter().find(|(_, r)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|h| h.0)
}

fn set_hot(p: &mut Panel, h: Option<Hit>) {
    if h != p.hot {
        p.hot = h;
        p.hover.snap(0.0);
        p.hover.to(1.0, anim::spring(0.08, 0.0));
        p.dirty = true;
    }
}

fn seek(a: &mut App, p: &Panel, x: f32) {
    let Some((_, r)) = p.hits.iter().find(|(h, _)| *h == Hit::Seek) else { return };
    if let Some(m) = &mut a.media {
        let ms = (((x - r[0]) / r[2]).clamp(0.0, 1.0) * m.dur_ms as f32) as i64;
        m.pos_ms = ms;
        m.at = Instant::now();
        crate::media::command(crate::media::Cmd::Seek(ms, m.start_ticks));
    }
}

fn slide(a: &mut App, p: &Panel, k: u8, x: f32) {
    let Some((_, r)) = p.hits.iter().find(|(h, _)| *h == Hit::Slider(k)) else { return };
    let f = ((x - r[0]) / r[2]).clamp(0.0, 1.0);
    if k == 0 {
        if (f * 100.0).round() as i32 != (a.brightness * 100.0).round() as i32 {
            a.brightness = f;
            crate::quick::set_brightness_soon((f * 100.0).round() as u32);
        }
    } else if let Some(au) = &a.audio {
        au.set(f);
        a.volume = f;
    }
    a.dirty = true;
}

fn with_panel(f: impl FnOnce(&mut Panel)) {
    PANEL.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            f(p);
            p.dirty = true;
        }
    })
}

/// Shows view `k` (a list's scroll and typing start over).
fn show_view(p: &mut Panel, k: Kind, from_control: bool) {
    p.kind = k;
    p.from_control = from_control;
    p.scroll.snap(0.0);
    p.pw = None;
    p.fade.snap(0.0);
    p.fade.to(1.0, anim::spring(0.16, 0.0));
}

/// A click on `h`.
fn act(a: &mut App, h: Hit) {
    let kind = open_kind().unwrap_or(Kind::Control);
    match h {
        Hit::Back => {
            with_panel(|p| show_view(p, Kind::Control, false));
            refresh(a, Kind::Control);
        }
        Hit::View(k) => {
            with_panel(|p| show_view(p, k, true));
            refresh(a, k);
        }
        Hit::Quick(5) => {
            close();
            a.quick_toggle(5);
        }
        Hit::Quick(n) => {
            a.quick_toggle(n);
            // A radio just turned on: list what it finds.
            if n == 0 && a.radios.wifi == Some(true) && kind == Kind::Wifi {
                a.wifi_busy = true;
                crate::conn::scan_wifi();
            }
            if n == 1 && a.radios.bluetooth == Some(true) && kind == Kind::Bluetooth && !a.bt_busy {
                a.bt_busy = true;
                crate::conn::list_bt(false);
            }
        }
        Hit::Mute => a.toggle_mute(),
        Hit::Slider(_) | Hit::PwField => {}
        Hit::Net(i) => {
            if let Some(Ok(list)) = &a.wifi {
                if let Some(n) = list.get(i).filter(|n| !n.connected) {
                    a.wifi_note = Some(format!("Joining {}…", n.ssid));
                    crate::conn::join_wifi(n.ssid.clone(), None);
                }
            }
            with_panel(|p| p.pw = None);
        }
        Hit::PwJoin => {
            let pw = PANEL.with(|p| p.borrow_mut().as_mut().and_then(|p| p.pw.take()));
            if let Some((ssid, typed)) = pw.filter(|(_, t)| !t.is_empty()) {
                a.wifi_note = Some(format!("Joining {ssid}…"));
                crate::conn::join_wifi(ssid, Some(typed));
            }
            with_panel(|_| {});
        }
        Hit::Dev(i) if !a.bt_busy => {
            if let Some(d) = a.bt.get(i).cloned() {
                if d.paired {
                    close();
                    crate::conn::open_bt_settings(); // Windows connects paired devices
                } else {
                    a.bt_busy = true;
                    a.bt_note = Some(format!("Pairing {}…", d.name));
                    crate::conn::pair_bt(d.id, d.name);
                }
            }
        }
        Hit::Dev(_) => {}
        Hit::Rescan => match kind {
            Kind::Wifi if !a.wifi_busy => {
                a.wifi_busy = true;
                crate::conn::scan_wifi();
            }
            Kind::Bluetooth if !a.bt_busy => {
                a.bt_busy = true;
                a.bt_note = Some("Looking for nearby devices…".into());
                crate::conn::list_bt(true);
            }
            _ => {}
        },
        Hit::Settings => {
            close();
            match kind {
                Kind::Wifi | Kind::Control => crate::conn::open_wifi_settings(),
                Kind::Bluetooth => crate::conn::open_bt_settings(),
                Kind::Notes => crate::sys::open_path("ms-settings:notifications"),
                Kind::Calendar => crate::sys::open_path("ms-settings:dateandtime"),
                Kind::Music => {}
                Kind::Tray => crate::sys::open_path("ms-settings:taskbar"),
            }
        }
        Hit::Note(id) => {
            if let Some(n) = a.notes.iter().find(|n| n.id == id) {
                if crate::notify::open_app(&n.aumid) {
                    close();
                }
            }
        }
        Hit::NoteClose(id) => {
            a.dismissed.insert(id);
        }
        Hit::ClearNotes => {
            crate::notify::clear();
            a.store.notes_cleared_at = now_ms();
            a.store.save();
        }
        Hit::WinNotes => {
            close();
            crate::sys::win_chord(Some(VK_N));
        }
        Hit::Month(d) => with_panel(|p| {
            p.cal_off = if d == 0 { 0 } else { p.cal_off + d as i64 };
            if d == 0 {
                p.cal_sel = None;
            }
        }),
        Hit::Day(n) => with_panel(|p| p.cal_sel = Some(n)),
        Hit::Media(0) => crate::media::command(crate::media::Cmd::Prev),
        Hit::Media(2) => crate::media::command(crate::media::Cmd::Next),
        Hit::Media(_) => {
            // Answer at once; the player follows.
            if let Some(m) = &mut a.media {
                m.pos_ms = m.position();
                m.at = Instant::now();
                m.playing = !m.playing;
            }
            crate::media::command(crate::media::Cmd::Toggle);
        }
        Hit::Seek => {}
        Hit::App(i) => {
            if let Some((name, exe, _)) = crate::menubar::tray_apps(a).into_iter().nth(i) {
                // Its own action, as a left click on its icon; what it opens comes under the bar.
                let at = PANEL.with(|p| p.borrow().as_ref().map(|p| POINT { x: p.anchor.left, y: p.anchor.bottom }));
                close();
                crate::tray::activate(name, exe, at.unwrap_or_default(), false);
            }
        }
    }
    a.dirty = true;
}

/// A click outside the panel and the bar closes it (and goes on to what is there).
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && matches!(wp.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
        let h = HWND(PANEL_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let mut r = RECT::default();
        if !h.is_invalid() && unsafe { GetWindowRect(h, &mut r) }.is_ok() {
            let p = info.pt;
            let inside = p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
            // The bar handles its own clicks: its item closes or switches the panel.
            let on_bar = crate::menubar::is_bar(unsafe { WindowFromPoint(p) });
            if !inside && !on_bar && !crate::menu::is_open() {
                let _ = unsafe { PostMessageW(Some(h), WM_PANEL_CLOSE, WPARAM(1), LPARAM(0)) };
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Esc closes the panel even when Windows didn't give it the keyboard.
unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_KEYDOWN {
        let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let h = HWND(PANEL_HWND.load(std::sync::atomic::Ordering::Relaxed) as _);
        if k.vkCode == VK_ESCAPE.0 as u32 && !h.is_invalid() && unsafe { GetForegroundWindow() } != h && !crate::menu::is_open() {
            let _ = unsafe { PostMessageW(Some(h), WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0)) };
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let r = match msg {
        WM_MOUSEACTIVATE => Some(LRESULT(MA_ACTIVATE as isize)),
        WM_PANEL_CLOSE => {
            if wp.0 == 1 {
                close();
            }
            crate::with_app_pub(frame);
            Some(LRESULT(0))
        }
        WM_ACTIVATE => {
            let inactive = (wp.0 & 0xffff) as u32 == WA_INACTIVE;
            let lost = PANEL.with(|p| {
                let Ok(mut p) = p.try_borrow_mut() else { return false };
                let Some(p) = p.as_mut().filter(|p| p.hwnd == hwnd) else { return false };
                if !inactive {
                    p.active = true;
                    return false;
                }
                // A menu of the panel's own (an app's actions) taking the keyboard isn't leaving.
                p.active && !crate::menu::is_open()
            });
            // Another app came forward (Alt+Tab, a click in it).
            if lost {
                close();
            }
            Some(LRESULT(0))
        }
        WM_TIMER if wp.0 == T_TICK => {
            PANEL.with(|p| {
                if let Some(p) = p.try_borrow_mut().ok().as_mut().and_then(|p| p.as_mut()) {
                    p.dirty = true;
                }
            });
            crate::with_app_pub(frame);
            Some(LRESULT(0))
        }
        WM_SETCURSOR => {
            unsafe { SetCursor(LoadCursorW(None, IDC_ARROW).ok()) };
            Some(LRESULT(1))
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            PANEL.with(|p| {
                if let Some(p) = p.try_borrow_mut().ok().as_mut().and_then(|p| p.as_mut()) {
                    p.dirty = true;
                }
            });
            Some(LRESULT(0))
        }
        _ => crate::with_app_pub(|a| on_input(a, hwnd, msg, wp, lp)).flatten(),
    };
    run_pending(hwnd);
    r.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

/// A background app right-clicked: its actions in a menu beside the panel, which stays open.
/// Open and the like close both; Close and End task close only the menu. The click that closes
/// the menu (the menu takes it) goes on: to the panel or the bar (the same bar item closes the
/// panel, another switches it); anywhere else it closes the panel too.
fn run_pending(hwnd: HWND) {
    let Some((i, row)) = PANEL.with(|p| p.try_borrow_mut().ok()?.as_mut()?.pending.take()) else { return };
    let Some(Some(app)) = crate::with_app_pub(|a| crate::menubar::tray_apps(a).into_iter().nth(i)) else { return };
    let mut wr = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut wr) };
    let chosen = crate::menubar::tray_actions(hwnd, app, wr, row);
    with_panel(|p| p.press = None);
    match chosen {
        Some(true) => close(),
        Some(false) => {}
        None => {
            if let crate::menu::Closed::Outside(pt, right) = crate::menu::closed() {
                let inside = pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
                let target = if inside { hwnd } else { unsafe { WindowFromPoint(pt) } };
                if inside || crate::menubar::is_bar(target) {
                    click(target, pt, right);
                } else {
                    close();
                }
            }
        }
    }
    crate::with_app_pub(frame);
}

/// Replays a click at screen point `pt` on window `h` (one of Piko's).
fn click(h: HWND, pt: POINT, right: bool) {
    let mut c = pt;
    unsafe {
        let _ = ScreenToClient(h, &mut c);
        let lp = LPARAM(((c.y as isize & 0xffff) << 16) | (c.x as isize & 0xffff));
        let _ = PostMessageW(Some(h), WM_MOUSEMOVE, WPARAM(0), lp);
        if !right {
            let _ = PostMessageW(Some(h), WM_LBUTTONDOWN, WPARAM(1), lp);
        }
        let _ = PostMessageW(Some(h), if right { WM_RBUTTONUP } else { WM_LBUTTONUP }, WPARAM(0), lp);
    }
}

fn on_input(a: &mut App, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let scale = PANEL.with(|p| p.borrow().as_ref().filter(|p| p.hwnd == hwnd && !p.closing).map(|p| p.scale))?;
    let pt = ((lp.0 & 0xffff) as i16 as f32 / scale, ((lp.0 >> 16) & 0xffff) as i16 as f32 / scale);
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = unsafe { TrackMouseEvent(&mut t) };
            PANEL.with(|p| {
                if let Some(p) = p.borrow_mut().as_mut() {
                    match p.drag {
                        Some(k) => slide(a, p, k, pt.0),
                        None => {
                            let h = hit_at(p, pt.0, pt.1);
                            set_hot(p, h);
                        }
                    }
                }
            });
        }
        WM_MOUSELEAVE => PANEL.with(|p| {
            if let Some(p) = p.borrow_mut().as_mut().filter(|p| p.drag.is_none()) {
                set_hot(p, None);
            }
        }),
        WM_LBUTTONDOWN => {
            let dragging = PANEL.with(|p| {
                let mut p = p.borrow_mut();
                let p = p.as_mut()?;
                let h = hit_at(p, pt.0, pt.1);
                p.press = h;
                p.dirty = true;
                if let Some(Hit::Slider(k)) = h {
                    p.drag = Some(k);
                    slide(a, p, k, pt.0);
                    return Some(());
                }
                if h == Some(Hit::Seek) {
                    seek(a, p, pt.0);
                }
                None
            });
            if dragging.is_some() {
                unsafe { SetCapture(hwnd) };
            }
        }
        // Capture taken mid-drag (Alt+Tab, a dialog, the lock screen): no button-up will come,
        // so stop the slider here instead of letting it follow a released mouse.
        WM_CAPTURECHANGED | WM_CANCELMODE => with_panel(|p| {
            if p.drag.take().is_some() || p.press.take().is_some() {
                p.dirty = true;
            }
        }),
        WM_LBUTTONUP => {
            let (down, up, dragged) = PANEL.with(|p| {
                let mut p = p.borrow_mut();
                let Some(p) = p.as_mut() else { return (None, None, false) };
                let dragged = p.drag.take().is_some();
                p.dirty = true;
                (p.press.take(), hit_at(p, pt.0, pt.1), dragged)
            });
            if dragged {
                let _ = unsafe { ReleaseCapture() };
            } else if let Some(h) = up.filter(|h| Some(*h) == down) {
                act(a, h);
            }
        }
        WM_RBUTTONUP => {
            let mut wr = RECT::default();
            let _ = unsafe { GetWindowRect(hwnd, &mut wr) };
            with_panel(|p| {
                if let Some((Hit::App(i), r)) = p.hits.iter().find(|(h, r)| matches!(h, Hit::App(_)) && pt.0 >= r[0] && pt.0 < r[0] + r[2] && pt.1 >= r[1] && pt.1 < r[1] + r[3]).copied() {
                    p.press = Some(Hit::App(i));
                    p.pending = Some((i, wr.top + (r[1] * p.scale).round() as i32));
                }
            });
        }
        WM_MOUSEWHEEL => {
            let notches = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
            with_panel(|p| {
                let to = (p.scroll.target - notches * WHEEL_STEP).clamp(0.0, p.scroll_max);
                p.scroll.to(to, anim::spring(0.28, 0.0));
            });
        }
        WM_KEYDOWN => {
            let typing = PANEL.with(|p| p.borrow().as_ref().is_some_and(|p| p.pw.is_some()));
            match VIRTUAL_KEY(wp.0 as u16) {
                VK_ESCAPE if typing => with_panel(|p| p.pw = None),
                VK_ESCAPE => close(),
                VK_RETURN if typing => act(a, Hit::PwJoin),
                VK_BACK if typing => with_panel(|p| {
                    if let Some((_, t)) = p.pw.as_mut() {
                        t.pop();
                    }
                }),
                _ => {}
            }
        }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp.0 as u32).filter(|c| !c.is_control()) {
                with_panel(|p| {
                    if let Some((_, t)) = p.pw.as_mut().filter(|(_, t)| t.chars().count() < 63) {
                        t.push(c);
                    }
                });
            }
        }
        _ => return None,
    }
    frame(a);
    Some(LRESULT(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_times_for_notifications() {
        let now = 10 * DAY_MS;
        assert_eq!(ago(now - 20_000, now), "now");
        assert_eq!(ago(now - 5 * 60_000, now), "5m ago");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3h ago");
        assert_eq!(ago(now - 2 * DAY_MS, now), "2d ago");
    }

    /// The Control Center over a window half red, half blue, and never activated (panels don't
    /// take focus): the theme's glass must let both colours through. Windows' acrylic, which
    /// panels used before, turns flat grey on inactive windows, so both halves came out the same.
    /// Saves `panel.png` in `PIKO_SHOTS` when set.
    #[test]
    #[ignore = "shows a backdrop and a panel for a second"]
    fn native_panel_glass_shows_through_while_inactive() {
        unsafe extern "system" fn paint(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == WM_PAINT {
                let mut ps = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(h, &mut ps) };
                let mut r = RECT::default();
                let _ = unsafe { GetClientRect(h, &mut r) };
                let mid = (r.left + r.right) / 2;
                // COLORREF is 0x00BBGGRR: red on the left, blue on the right.
                for (part, c) in [(RECT { right: mid, ..r }, 0x0000E0u32), (RECT { left: mid, ..r }, 0xE00000)] {
                    let b = unsafe { CreateSolidBrush(COLORREF(c)) };
                    unsafe {
                        FillRect(dc, &part, b);
                        let _ = DeleteObject(b.into());
                    }
                }
                let _ = unsafe { EndPaint(h, &ps) };
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
            let inst = GetModuleHandleW(None).expect("module");
            let class = w!("PikoPanelBackdrop");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(paint), hInstance: inst.into(), lpszClassName: class, ..Default::default() });
            let bg = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, class, w!(""), WS_POPUP, 100, 100, 1200, 900, None, None, Some(inst.into()), None).expect("backdrop");
            let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
            let mut a = App::new(crate::create_window().expect("window")).expect("app");
            assert!(a.transparency, "needs Windows' transparency effects on");
            a.store.settings.appearance = 2;
            a.store.settings.solid = false;
            let pump = || {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            };
            // As in real use, where Windows often refuses Piko the foreground: the panel opens
            // inactive.
            let _ = LockSetForegroundWindow(LSFW_LOCK);
            toggle(&mut a, Kind::Control, RECT { left: 680, top: 100, right: 720, bottom: 130 });
            let p = FindWindowW(w!("PikoBarPanel"), None).expect("panel");
            let mut r = RECT::default();
            for _ in 0..60 {
                frame(&mut a);
                pump();
                let _ = GetWindowRect(p, &mut r);
                // The backdrop's red/blue split under the panel's middle (it stays below the panel).
                let _ = SetWindowPos(bg, None, (r.left + r.right) / 2 - 600, r.top - 60, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            assert!(IsWindowVisible(p).as_bool());
            assert_ne!(GetForegroundWindow(), p, "the panel must not be the active window");
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let px = crate::ocr::grab(r.left, r.top, w, h).expect("screen pixels");
            if let Some(dir) = std::env::var_os("PIKO_SHOTS") {
                let mut png = px.clone();
                png.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
                let _ = std::fs::write(std::path::PathBuf::from(dir).join("panel.png"), crate::sys::png_bytes(w as u32, h as u32, &png).unwrap());
            }
            // Empty padding along the bottom, a quarter in from each side (BGRA).
            let at = |x: i32| {
                let i = (((h - 5) * w + x) * 4) as usize;
                (px[i + 2] as i32, px[i] as i32)
            };
            let ((lr, lb), (rr, rb)) = (at(w / 4), at(w * 3 / 4));
            let _ = LockSetForegroundWindow(LSFW_UNLOCK);
            close();
            for _ in 0..20 {
                frame(&mut a);
                pump();
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            let _ = DestroyWindow(bg);
            assert!(lr > rr + 20 && rb > lb + 20, "glass shows the backdrop: left (r {lr}, b {lb}), right (r {rr}, b {rb})");
        }
    }
}

