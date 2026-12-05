//! Settings window. Native Win32 with a Mica (or Acrylic) backdrop, dark by default and
//! switchable to light, drawn with the island's Direct2D + composition pipeline and springs.
//!
//! Layout follows macOS System Settings / iOS: a sidebar with search on top and the pages in
//! four groups, one scrolling column of grouped cards on the right. Search reaches every
//! setting by title, synonym or value; typing anywhere starts it. Every change applies at once.
//! Lives on the UI thread; state is the app's `Store`.

use std::collections::HashMap;
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_BEGIN_FILLED;
use windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_END_CLOSED;
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::{self, Spring};
use crate::app::{App, Editor, MODULES};
use crate::gfx::*;
use crate::store::{self, now_ms, WIDGETS};
use crate::sys;
use crate::theme::ic;

/// Default and minimum window size (DIPs).
const W0: f32 = 1040.0;
const H0: f32 = 720.0;
const MIN_W: f32 = 820.0;
const MIN_H: f32 = 520.0;
/// Sidebar width, its row height, and where its list starts (below the search box).
const SIDE: f32 = 272.0;
const SROW: f32 = 30.0;
const LIST_TOP: f32 = 60.0;
/// Page header (title) height; content scrolls and fades under it.
const HEAD: f32 = 78.0;

const WHITE: Rgba = hex(0xFFFFFF, 1.0);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Autostart,
    Display,
    HideFs,
    Hotkey,
    HoverDelay,
    CloseDelay,
    Glass,
    Waveform,
    Companion,
    PrivacyDots,
    Lyrics,
    LyricsCompact,
    TrackPeek,
    Notifications,
    Peeks,
    HideOsd,
    Clipboard,
    FocusMin,
    ShortMin,
    LongMin,
    Rounds,
    Motion,
    GameAuto,
    CpuAlerts,
    DownloadPeek,
    ScreenshotPeek,
    Slot0,
    Slot1,
    ClockSearch,
    CdSearch,
    CdDay,
    CdMonth,
    DataFolder,
    PreviewCompanion,
    PreviewCharging,
    PreviewPeeks,
    Share,
    ShareReset,
    ShareShortcuts,
    SmbSetup,
    SmbCopy,
    SmbRemove,
    PreviewLyrics,
    ShowClock,
    Minimal,
    TrayIcon,
    Floating,
    Ocr,
    LsEnabled,
    LsForget,
    PhoneClipPeek,
    PhoneScreens,
    QsEnabled,
    QsVisible,
    QsPublic,
    QsSendTo,
    KdeEnabled,
    KdeForget,
    KdePairQr,
    KdeAlwaysOn,
    AskHotkey,
    IcsUrl,
    CalRemind,
    CalRefresh,
    AiKey,
    AiModel,
    OpenAiKey,
    ClaudeKey,
    AiProvider,
    TranslateTo,
    /// Settings window theme (Dark / Light) and backdrop (Mica / Acrylic / Mica Alt).
    Theme,
    Backdrop,
    /// Pin to the tab bar / move module #n (index into `app::MODULES`).
    Page(u8),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SAct {
    Page(u8),
    Toggle(Key),
    Step(Key, i8),
    /// Segment #n of a segmented control.
    Seg(Key, u8),
    Slide(Key),
    Field(Key),
    Button(Key),
    /// Pick suggestion #n in a search field's dropdown.
    Pick(Key, u8),
    /// The sidebar's search box.
    Query,
    /// Search result #n.
    Result(u16),
    /// The live notch preview (click: open / close it).
    Preview,
}

enum Row {
    /// Section heading above a card.
    Head(&'static str),
    Toggle(Key, &'static str, &'static str),
    /// Segmented choice: (key, title, value line).
    Seg(Key, &'static str, &'static str),
    Slider(Key, &'static str),
    Step(Key, &'static str, &'static str),
    Button(Key, &'static str, &'static str, &'static str),
    /// Footer text under a card.
    Info(String),
    /// Text field with a live suggestion dropdown (time zones, countdown events).
    Search(Key, &'static str, &'static str),
    /// One notch module: show in the tab bar, move left / right.
    Module(u8),
    /// Plain text field: (key, label, sub-label).
    Text(Key, &'static str, &'static str),
    /// Live notch preview (its own card).
    Preview,
}

impl Row {
    /// In a card (vs. headings, footers and the preview, which sit outside one).
    fn carded(&self) -> bool {
        !matches!(self, Row::Head(_) | Row::Info(_) | Row::Preview)
    }

    fn key(&self) -> Option<Key> {
        match self {
            Row::Toggle(k, ..) | Row::Seg(k, ..) | Row::Slider(k, _) | Row::Step(k, ..) | Row::Button(k, ..) | Row::Search(k, ..) | Row::Text(k, ..) => Some(*k),
            Row::Module(i) => Some(Key::Page(*i)),
            _ => None,
        }
    }

    fn title(&self) -> Option<&str> {
        match self {
            Row::Toggle(_, t, _) | Row::Seg(_, t, _) | Row::Slider(_, t) | Row::Step(_, t, _) | Row::Button(_, t, ..) | Row::Search(_, t, _) | Row::Text(_, t, _) => Some(t),
            Row::Module(i) => MODULES.get(*i as usize).map(|m| m.label()),
            _ => None,
        }
    }
}

// ---------------- pages ----------------

struct PageDef {
    name: &'static str,
    icon: char,
    tile: u32,
}

const PAGES: [PageDef; 17] = [
    PageDef { name: "Home", icon: '\u{E80F}', tile: 0x5B6170 },
    PageDef { name: "Appearance", icon: '\u{E790}', tile: 0x7C4DDB },
    PageDef { name: "Motion", icon: ic::GAUGE, tile: 0xE8651A },
    PageDef { name: "Behaviour", icon: ic::SLIDERS, tile: 0x0E9384 },
    PageDef { name: "Position & displays", icon: '\u{E7F4}', tile: 0x2F6FED },
    PageDef { name: "Media", icon: ic::MUSIC, tile: 0xD6336C },
    PageDef { name: "Notifications", icon: ic::BELL, tile: 0xE5484D },
    PageDef { name: "System indicators", icon: ic::VOLUME, tile: 0x2E9E4F },
    PageDef { name: "Timers & focus", icon: ic::TIMER, tile: 0xC77700 },
    PageDef { name: "Calendar", icon: ic::CALENDAR, tile: 0x1C7ED6 },
    PageDef { name: "Modules", icon: ic::APPS, tile: 0x4F5BD5 },
    PageDef { name: "Phone & sharing", icon: ic::PHONE, tile: 0x0B7FA3 },
    PageDef { name: "Clipboard", icon: ic::CLIPBOARD, tile: 0x64748B },
    PageDef { name: "Ask & AI", icon: ic::SPARKLE, tile: 0x9C36B5 },
    PageDef { name: "Widgets", icon: ic::WIDGETS, tile: 0xF08C00 },
    PageDef { name: "Startup & data", icon: '\u{E7E8}', tile: 0x15803D },
    PageDef { name: "About", icon: ic::INFO, tile: 0x8A909C },
];

pub const SEC_HOME: u8 = 0;
pub const SEC_APPEARANCE: u8 = 1;
pub const SEC_MOTION: u8 = 2;
pub const SEC_BEHAVIOUR: u8 = 3;
pub const SEC_DISPLAYS: u8 = 4;
pub const SEC_MUSIC: u8 = 5;
pub const SEC_NOTIFY: u8 = 6;
pub const SEC_INDICATORS: u8 = 7;
pub const SEC_FOCUS: u8 = 8;
pub const SEC_CALENDAR: u8 = 9;
pub const SEC_MODULES: u8 = 10;
pub const SEC_PHONE: u8 = 11;
pub const SEC_CLIPBOARD: u8 = 12;
pub const SEC_ASK: u8 = 13;
pub const SEC_WIDGETS: u8 = 14;
pub const SEC_STARTUP: u8 = 15;
pub const SEC_ABOUT: u8 = 16;

/// Sidebar groups, ordered by how often people visit them.
const GROUPS: [(&str, &[u8]); 4] = [
    ("Your notch", &[SEC_APPEARANCE, SEC_MOTION, SEC_BEHAVIOUR, SEC_DISPLAYS]),
    ("Live activities", &[SEC_MUSIC, SEC_NOTIFY, SEC_INDICATORS, SEC_FOCUS, SEC_CALENDAR]),
    ("Tools", &[SEC_MODULES, SEC_PHONE, SEC_CLIPBOARD, SEC_ASK, SEC_WIDGETS]),
    ("System", &[SEC_STARTUP]),
];

/// The tab bar holds at most this many modules (the rest are one click away under More).
pub const MAX_TABS: usize = 8;
const MOTION_NAMES: [&str; 4] = ["Snappy", "Balanced", "Expressive", "Reduced"];

/// Sidebar layout: (page, y) for every row, (group heading, y), the footer separator's y,
/// and the total height. Relative to the list's top.
fn side_layout() -> (Vec<(u8, f32)>, Vec<(&'static str, f32)>, f32, f32) {
    let mut items = vec![(SEC_HOME, 0.0)];
    let mut heads = Vec::new();
    let mut y = SROW + 10.0;
    for (name, pages) in GROUPS {
        heads.push((name, y));
        y += 22.0;
        for &p in pages {
            items.push((p, y));
            y += SROW;
        }
        y += 8.0;
    }
    let sep = y;
    y += 9.0;
    items.push((SEC_ABOUT, y));
    (items, heads, sep, y + SROW)
}

fn side_y(page: u8) -> f32 {
    side_layout().0.iter().find(|(p, _)| *p == page).map_or(0.0, |i| i.1)
}

// ---------------- palette ----------------

#[derive(Clone, Copy)]
struct Pal {
    light: bool,
    /// Window fill behind everything (transparent over Mica / Acrylic).
    base: Rgba,
    pane: Rgba,
    text: Rgba,
    sub: Rgba,
    faint: Rgba,
    card: Rgba,
    card_line: Rgba,
    hover: Rgba,
    sel: Rgba,
    line: Rgba,
    accent: Rgba,
    ctl: Rgba,
    ctl_sel: Rgba,
    pop: Rgba,
}

fn pal(light: bool, backdrop: bool) -> Pal {
    if light {
        Pal {
            light,
            base: if backdrop { [0.95, 0.95, 0.96, 0.0] } else { [0.93, 0.94, 0.95, 1.0] },
            pane: hex(0xFFFFFF, 0.34),
            text: hex(0x17181C, 0.96),
            sub: hex(0x17181C, 0.62),
            faint: hex(0x17181C, 0.42),
            card: hex(0xFFFFFF, 0.82),
            card_line: hex(0x000000, 0.06),
            hover: hex(0x000000, 0.035),
            sel: hex(0x000000, 0.06),
            line: hex(0x000000, 0.07),
            accent: hex(0x0A5FD1, 1.0),
            ctl: hex(0x000000, 0.055),
            ctl_sel: hex(0xFFFFFF, 1.0),
            pop: hex(0xFBFBFC, 1.0),
        }
    } else {
        Pal {
            light,
            base: if backdrop { [0.08, 0.08, 0.09, 0.0] } else { [0.11, 0.11, 0.12, 1.0] },
            pane: hex(0xFFFFFF, 0.025),
            text: hex(0xFFFFFF, 0.95),
            sub: hex(0xFFFFFF, 0.62),
            faint: hex(0xFFFFFF, 0.40),
            card: hex(0xFFFFFF, 0.055),
            card_line: hex(0x000000, 0.22),
            hover: hex(0xFFFFFF, 0.04),
            sel: hex(0xFFFFFF, 0.085),
            line: hex(0xFFFFFF, 0.07),
            accent: hex(0x2F8CFF, 1.0),
            ctl: hex(0xFFFFFF, 0.075),
            ctl_sel: hex(0xFFFFFF, 0.17),
            pop: hex(0x2B2B30, 1.0),
        }
    }
}

fn alpha(c: Rgba, k: f32) -> Rgba {
    [c[0], c[1], c[2], c[3] * k]
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

/// Title bar and backdrop for the theme. Returns whether the backdrop took (Windows 11).
fn apply_theme(hwnd: HWND, light: bool, backdrop: u8) -> bool {
    unsafe {
        let dark = windows::core::BOOL(!light as i32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let kind = match backdrop {
            1 => DWMSBT_TRANSIENTWINDOW,
            2 => DWMSBT_TABBEDWINDOW,
            _ => DWMSBT_MAINWINDOW,
        };
        DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as _, 4).is_ok()
    }
}

pub struct SettingsWin {
    pub hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    /// Client size (DIPs).
    w: f32,
    h: f32,
    pub dirty: bool,
    page: u8,
    /// Page change: 0 → 1 (fade and slide in).
    pfade: Spring,
    /// Sidebar selection (y) and the sidebar's own scroll.
    side_sel: Spring,
    side_scroll: Spring,
    /// Content scroll offset (DIPs), springy like iOS lists, and how tall the content is.
    scroll: Spring,
    content_h: f32,
    hits: Vec<([f32; 4], SAct)>,
    hot: Option<SAct>,
    press: Option<SAct>,
    tracking: bool,
    mouse: (f32, f32),
    hover: HashMap<SAct, Spring>,
    knobs: HashMap<Key, Spring>,
    segs: HashMap<Key, Spring>,
    /// Field being edited. `Editor.focused` = whole value selected (first keystroke replaces it).
    edit: Option<(Key, Editor)>,
    /// Search: the query (typing anywhere adds to it), whether the box has focus, the
    /// highlighted result.
    query: Vec<char>,
    qfocus: bool,
    sel: usize,
    /// Slider being dragged and its track (x, width).
    drag: Option<(Key, f32, f32)>,
    /// The live notch preview: 0 closed, 1 open.
    preview: Spring,
    /// A row to pulse (page, row index, since): where a search result landed.
    pulse: Option<(u8, usize, Instant)>,
    backdrop_ok: bool,
    last: Instant,
}

// ---------------- window ----------------

/// Open Settings on a given page (e.g. About from the tray menu, Calendar from its page).
pub fn open_at(page: u8) {
    open();
    crate::with_app_pub(|a| {
        if let Some(s) = &mut a.settings_win {
            s.query.clear();
            s.qfocus = false;
            if s.page != page {
                s.page = page.min(PAGES.len() as u8 - 1);
                s.pfade.snap(1.0);
                s.side_sel.snap(side_y(s.page));
                s.scroll.snap(0.0);
            }
            s.dirty = true;
        }
    });
}

pub fn open() {
    if let Some(h) = crate::with_app_pub(|a| a.settings_win.as_ref().map(|s| s.hwnd)).flatten() {
        unsafe {
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
        }
        return;
    }
    let (light, backdrop) = crate::with_app_pub(|a| (a.store.settings.settings_light, a.store.settings.settings_backdrop)).unwrap_or((false, 0));
    unsafe {
        let Ok(inst) = GetModuleHandleW(None) else { return };
        let class = w!("IsletSettings");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: crate::sys::app_icon().unwrap_or_default(),
            hIconSm: crate::sys::app_icon().unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc); // harmless if already registered
        let style = WS_OVERLAPPEDWINDOW;
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        // Default size, shrunk to fit small screens (never below the minimum), centred.
        let place = |dpi: u32| {
            let scale = dpi as f32 / 96.0;
            let fit_w = ((wa.right - wa.left) as f32 / scale - 48.0).max(MIN_W);
            let fit_h = ((wa.bottom - wa.top) as f32 / scale - 48.0).max(MIN_H);
            let (w, h) = (W0.min(fit_w), H0.min(fit_h));
            let (cw, ch) = ((w * scale) as i32, (h * scale) as i32);
            let mut r = RECT { left: 0, top: 0, right: cw, bottom: ch };
            let _ = AdjustWindowRectExForDpi(&mut r, style, false, WS_EX_NOREDIRECTIONBITMAP, dpi);
            let (ww, wh) = (r.right - r.left, r.bottom - r.top);
            (scale, w, h, cw, ch, wa.left + (wa.right - wa.left - ww) / 2, wa.top + (wa.bottom - wa.top - wh) / 2, ww, wh)
        };
        let (_, _, _, _, _, x, y, ww, wh) = place(GetDpiForSystem());
        let Ok(hwnd) = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, class, w!("Islet Settings"), style, x, y, ww, wh, None, None, Some(inst.into()), None) else { return };
        // The system DPI is fixed at sign-in; the monitor's may differ (scale changed since).
        let (scale, w, h, cw, ch, x, y, ww, wh) = place(GetDpiForWindow(hwnd).max(96));
        let _ = SetWindowPos(hwnd, None, x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
        let backdrop_ok = apply_theme(hwnd, light, backdrop);
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 });
        let Ok(gfx) = Gfx::new(hwnd, cw as u32, ch as u32) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let win = SettingsWin {
            hwnd,
            gfx,
            scale,
            w,
            h,
            dirty: true,
            page: SEC_HOME,
            pfade: Spring::new(1.0, 0.002),
            side_sel: Spring::new(0.0, 0.05),
            side_scroll: Spring::new(0.0, 0.2),
            scroll: Spring::new(0.0, 0.2),
            content_h: 0.0,
            hits: Vec::new(),
            hot: None,
            press: None,
            tracking: false,
            mouse: (0.0, 0.0),
            hover: HashMap::new(),
            knobs: HashMap::new(),
            segs: HashMap::new(),
            edit: None,
            query: Vec::new(),
            qfocus: false,
            sel: 0,
            drag: None,
            preview: Spring::new(0.0, 0.002),
            pulse: None,
            backdrop_ok,
            last: Instant::now(),
        };
        crate::with_app_pub(|a| a.settings_win = Some(win));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        crate::with_app_pub(|a| {
            commit_edit(a);
            a.settings_win = None;
        });
    }
    if msg == WM_DESTROY {
        return LRESULT(0); // the island keeps running
    }
    if msg == WM_GETMINMAXINFO {
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let mut r = RECT { left: 0, top: 0, right: (MIN_W * dpi as f32 / 96.0) as i32, bottom: (MIN_H * dpi as f32 / 96.0) as i32 };
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WS_EX_NOREDIRECTIONBITMAP, dpi);
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            mm.ptMinTrackSize = POINT { x: r.right - r.left, y: r.bottom - r.top };
        }
        return LRESULT(0);
    }
    if let Some(Some(r)) = crate::with_app_pub(|a| handle(a, msg, wp, lp)) {
        return r;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

// ---------------- model ----------------

fn rows(a: &App, page: u8) -> Vec<Row> {
    use Row::*;
    match page {
        SEC_HOME => vec![
            Preview,
            Info(home_status(a)),
            Head("Quick settings"),
            Seg(Key::Motion, "Animation style", "How lively the notch feels"),
            Slider(Key::HoverDelay, "Open delay"),
            Toggle(Key::HideFs, "Hide in full-screen apps", "Games, videos and presentations"),
            Toggle(Key::Lyrics, "Synced lyrics", "Fetched from lrclib.net"),
            Info("Ctrl + Alt + N opens the notch · Ctrl + Alt + Space asks · Ctrl + Alt + T copies text from the screen.".into()),
        ],
        SEC_APPEARANCE => vec![
            Preview,
            Head("Notch"),
            Toggle(Key::Floating, "Floating style", "Floats just below the top edge, frosted"),
            Toggle(Key::Glass, "Frosted glass", "The open notch blurs what's behind it"),
            Toggle(Key::ShowClock, "Clock when idle", "Time and battery while nothing else shows"),
            Toggle(Key::Minimal, "Minimal notch", "A slim bar when idle, for thick bezels"),
            Toggle(Key::Companion, "Resting companion", "A face that dozes off and waves hello"),
            Button(Key::PreviewCompanion, "Companion preview", "Every expression, a doze, then hello", "Preview"),
            Head("Settings window"),
            Seg(Key::Theme, "Theme", "Dark by default"),
            Seg(Key::Backdrop, "Backdrop", "Mica tints with your wallpaper; Acrylic shows what's behind"),
        ],
        SEC_MOTION => vec![
            Preview,
            Head("Animation"),
            Seg(Key::Motion, "Animation style", "Applies to every spring in the notch"),
            Toggle(Key::Waveform, "Animated equaliser", "Follows the music; still in battery saver"),
            Info("Reduced turns movement into short fades, and is used whenever Windows' Animation effects are off.".into()),
        ],
        SEC_BEHAVIOUR => vec![
            Head("Opening and closing"),
            Slider(Key::HoverDelay, "Open delay"),
            Slider(Key::CloseDelay, "Close delay"),
            Info("A short open delay ignores a pointer passing over; the close delay is the grace period after it leaves.".into()),
            Head("Keyboard"),
            Toggle(Key::Hotkey, "Notch shortcut", "Ctrl + Alt + N opens and closes it"),
            Toggle(Key::AskHotkey, "Ask bar", "Ctrl + Alt + Space"),
            Toggle(Key::Ocr, "Copy text from screen", "Ctrl + Alt + T, then drag over any text"),
        ],
        SEC_DISPLAYS => vec![
            Head("Placement"),
            Step(Key::Display, "Show on", ""),
            Toggle(Key::HideFs, "Hide in full-screen apps", "Games, videos and presentations"),
            Toggle(Key::GameAuto, "Game mode in full screen", "Only important alerts while you play or watch"),
            Head("Privacy"),
            Toggle(Key::PrivacyDots, "Camera and microphone dots", "Green or orange while an app uses them"),
        ],
        SEC_MUSIC => vec![
            Head("Lyrics"),
            Toggle(Key::Lyrics, "Synced lyrics", "Fetched from lrclib.net (artist, title, length only)"),
            Toggle(Key::LyricsCompact, "Lyrics in the closed notch", "The sung line follows the music"),
            Button(Key::PreviewLyrics, "Lyrics preview", "12 seconds of the sung line in the closed notch", "Play"),
            Head("Now playing"),
            Toggle(Key::TrackPeek, "Track change", "A short pill when a new song starts"),
            Toggle(Key::Waveform, "Animated equaliser", "Follows the music; still in battery saver"),
        ],
        SEC_NOTIFY => vec![
            Head("Notifications"),
            Toggle(Key::Notifications, "App notifications", "Messages peek out of the notch"),
            Toggle(Key::DownloadPeek, "Finished downloads", "When a file in Downloads completes"),
            Toggle(Key::ScreenshotPeek, "New screenshots", "With a preview of the shot"),
            Button(Key::PreviewPeeks, "Peek preview", "Volume, brightness, keys, battery, reminders…", "Play"),
        ],
        SEC_INDICATORS => vec![
            Head("System indicators"),
            Toggle(Key::Peeks, "Volume, brightness and battery", "Also Wi-Fi, devices and keys"),
            Toggle(Key::HideOsd, "Hide Windows' volume flyout", "The notch's indicator replaces it"),
            Toggle(Key::CpuAlerts, "High CPU alert", "When CPU stays above 90 % for 30 s"),
            Button(Key::PreviewCharging, "Charging preview", "The peek when the charger goes in", "Preview"),
        ],
        SEC_FOCUS => vec![
            Head("Focus timer"),
            Slider(Key::FocusMin, "Focus length"),
            Slider(Key::ShortMin, "Short break"),
            Slider(Key::LongMin, "Long break"),
            Slider(Key::Rounds, "Rounds before a long break"),
        ],
        SEC_WIDGETS => vec![
            Head("Widgets"),
            Step(Key::Slot0, "Left widget", ""),
            Step(Key::Slot1, "Right widget", ""),
            Head("World clock"),
            Search(Key::ClockSearch, "City", "Search any city or time zone"),
            Head("Countdown"),
            Search(Key::CdSearch, "Event", "Pick an event or type your own"),
            Step(Key::CdDay, "Date", "Day by day"),
            Step(Key::CdMonth, "Move by month", ""),
        ],
        SEC_MODULES => {
            let mut v = vec![Head("Tab bar")];
            // Pinned first, in tab order, then the rest.
            let tabs: Vec<u8> = a.store.settings.tabs.iter().filter_map(|id| MODULES.iter().position(|m| m.id() == id).map(|i| i as u8)).collect();
            v.extend(tabs.iter().map(|&i| Module(i)));
            v.extend((0..MODULES.len() as u8).filter(|i| !tabs.contains(i)).map(Module));
            v.push(Info(format!("Up to {MAX_TABS} modules sit in the tab bar; every module is always one click away under More.")));
            v
        }
        SEC_PHONE => phone_rows(a),
        SEC_CLIPBOARD => vec![
            Head("Clipboard"),
            Toggle(Key::Clipboard, "Clipboard history", "Search, pin and drag out what you copied"),
            Info("Kept in memory only, never on disk, and gone when Islet quits. Password managers are skipped.".into()),
        ],
        SEC_CALENDAR => vec![
            Head("Calendar"),
            Text(Key::IcsUrl, "Calendar link", "Secret iCal address (Google, Outlook, iCloud)"),
            Slider(Key::CalRemind, "Remind before"),
            Button(Key::CalRefresh, "Refresh", "Reloads every 15 minutes on its own", "Refresh"),
            Info(if a.cal_status.is_empty() { "Events show in Calendar and Meetings.".into() } else { a.cal_status.clone() }),
        ],
        SEC_ASK => vec![
            Head("Ask bar"),
            Toggle(Key::AskHotkey, "Ask bar", "Ctrl + Alt + Space · math and currency work offline"),
            Seg(Key::AiProvider, "Default AI", "Click the chip in the Ask bar to switch"),
            Head("Keys"),
            Text(Key::AiKey, "Gemini key", "aistudio.google.com · stored encrypted"),
            Text(Key::OpenAiKey, "ChatGPT key", "platform.openai.com · stored encrypted"),
            Text(Key::ClaudeKey, "Claude key", "console.anthropic.com · stored encrypted"),
            Head("Options"),
            Text(Key::AiModel, "Model", "For the default AI"),
            Text(Key::TranslateTo, "Translate into", "Empty = your Windows language"),
            Info(if !a.ask.key_check.is_empty() {
                a.ask.key_check.clone()
            } else if a.providers_with_keys().is_empty() {
                "No key: Ask still does math (12*4=) and currency (100usd to idr=). Tab switches to Translate.".into()
            } else {
                format!("Keys saved for {}, encrypted for your Windows account.", a.providers_with_keys().iter().map(|p| p.name()).collect::<Vec<_>>().join(", "))
            }),
        ],
        SEC_STARTUP => vec![
            Head("Startup"),
            Toggle(Key::Autostart, "Start with Windows", "Opens when you sign in"),
            Toggle(Key::TrayIcon, "Icon in the notification area", "Click for Settings, right-click for the menu"),
            Head("Data"),
            Button(Key::DataFolder, "Data folder", "%APPDATA%\\Islet\\state.json", "Open"),
            Info("Settings save as you change them, to this PC only.".into()),
        ],
        _ => vec![
            Head("Islet"),
            Button(Key::DataFolder, "Version", env!("CARGO_PKG_VERSION"), "Data folder"),
            Info("A native Dynamic Island for Windows. It runs on your PC and uses the network only for what you turn on: lyrics, currency, Ask (your key), calendar and phone sharing.".into()),
            Info("Idle cost: no CPU. Islet draws only while something moves and samples the system only while you look.".into()),
        ],
    }
}

fn phone_rows(a: &App) -> Vec<Row> {
    use Row::*;
    let s = &a.store.settings;
    let mut v = vec![
        Head("Phone browser"),
        Toggle(Key::Share, "Share with your phone", "Shelf and clipboard in your phone's browser, no app"),
        Button(Key::ShareReset, "Pairing", "Unpairs every phone; scan the new QR to pair again", "Reset"),
    ];
    if a.share_url.is_some() {
        v.push(Button(Key::ShareShortcuts, "iPhone Shortcuts", "Copies the address and key your Shortcuts use", "Copy"));
    }
    v.push(Info(match &a.share_url {
        Some(u) => format!("Serving on {}. The QR is under Shelf → Phone. Files save to Downloads\\Islet.", u.trim_start_matches("http://").split('/').next().unwrap_or("")),
        None if s.share => "Couldn't start: no network, or ports 47800–47809 are busy.".into(),
        None => "Only phones that scanned the QR can connect, on your local network.".into(),
    }));
    v.push(Head("Quick Share"));
    v.push(Toggle(Key::QsEnabled, "Quick Share (Android, no app)", "Android's own share sheet, same Wi-Fi"));
    v.push(Toggle(Key::QsVisible, "Visible to nearby phones", "Every transfer asks first, with a code to check"));
    v.push(Toggle(Key::QsPublic, "Also on Public networks", "Off: hidden on cafés, airports and other Public networks"));
    let on = crate::sys::send_to_installed();
    v.push(Button(Key::QsSendTo, "Explorer's Send to menu", "Right-click a file → Send to → Quick Share (Islet)", if on { "Remove" } else { "Add" }));
    if s.qs_enabled && s.qs_visible && crate::quickshare::hidden_by_public() {
        v.push(Info("Hidden now: Windows calls this network Public. If it's your home network, make it Private in Windows Settings → Network.".into()));
    }
    v.push(Head("LocalSend"));
    v.push(Toggle(Key::LsEnabled, "Nearby sharing (LocalSend)", "Files, photos and text with the free LocalSend app"));
    if s.ls_enabled && !s.ls_trusted.is_empty() {
        v.push(Button(Key::LsForget, "Trusted phones", "They send without asking", "Forget all"));
    }
    if s.ls_enabled {
        let found: Vec<String> = a.ls_devices.iter().map(|d| d.alias.clone()).collect();
        v.push(Info(if found.is_empty() {
            "Open LocalSend on your phone (same Wi-Fi) and it finds this PC.".into()
        } else {
            format!("Found {}. Right-click a shelf file or clip → Send to…", found.join(", "))
        }));
    }
    v.push(Head("Android link"));
    v.push(Button(Key::KdePairQr, "Pair an Android phone", "Islet Companion: clipboard, notifications, files", "Show QR"));
    v.push(Toggle(Key::KdeEnabled, "Android link", "Islet Companion or KDE Connect"));
    v.push(Toggle(Key::PhoneScreens, "Screenshots to your phone", "New screenshots go to paired phones"));
    v.push(Toggle(Key::PhoneClipPeek, "Clipboard syncs in the notch", "Off: copies sync quietly"));
    v.push(Button(Key::KdeAlwaysOn, "Always-on phone clipboard", "Every copy on the phone, even with Islet closed (USB once)", "Enable"));
    if s.kde_enabled && !s.kde_paired.is_empty() {
        v.push(Button(Key::KdeForget, "Paired phones", "Unpair to stop syncing", "Unpair all"));
        let names: Vec<String> = s
            .kde_paired
            .iter()
            .map(|p| {
                let on = a.kde_phones.iter().any(|c| c.id == p[0]);
                format!("{}{}", p[1], if on { " (connected)" } else { "" })
            })
            .collect();
        v.push(Info(format!("Paired: {}.", names.join(", "))));
    }
    v.push(Head("iPhone"));
    if s.smb_on {
        v.push(Button(Key::SmbCopy, "iPhone folder password", "Inbox → shelf; Outbox → iPhone", "Copy"));
        v.push(Button(Key::SmbRemove, "iPhone folder", "Removes the account and share; files stay", "Remove"));
        let ip = crate::share::lan_ip().map_or_else(|| "this-pc".to_string(), |i| i.to_string());
        v.push(Info(format!("iPhone Files → Connect to Server → smb://{ip} · name {}", crate::smb::USER)));
    } else {
        v.push(Button(Key::SmbSetup, "iPhone folder (no app)", "Files on iPhone connects to this PC; asks for administrator once", "Set up"));
    }
    v
}

fn home_status(a: &App) -> String {
    let s = &a.store.settings;
    let display = if s.display == 0 { "Main display".to_string() } else { format!("Display {}", s.display + 1) };
    let open = if s.hover_delay_ms == 0 { "Opens on hover".to_string() } else { format!("Opens after {} ms", s.hover_delay_ms) };
    format!("{} motion · {} · {}{}", MOTION_NAMES[s.motion.min(3) as usize], display, open, if s.floating { " · Floating" } else { "" })
}

/// A setting that doesn't apply right now: why (it stays visible, greyed out).
fn disabled(a: &App, k: Key) -> Option<&'static str> {
    let s = &a.store.settings;
    match k {
        Key::LyricsCompact | Key::PreviewLyrics if !s.lyrics => Some("Turn on Synced lyrics to use this"),
        Key::QsVisible if !s.qs_enabled => Some("Turn on Quick Share to use this"),
        Key::QsPublic if !s.qs_enabled || !s.qs_visible => Some("Make this PC visible to use this"),
        Key::PhoneScreens | Key::PhoneClipPeek | Key::KdeAlwaysOn if !s.kde_enabled => Some("Turn on Android link to use this"),
        Key::HideOsd if !s.peeks => Some("Turn on the indicators to use this"),
        Key::ShareReset | Key::ShareShortcuts if !s.share => Some("Turn on Share with your phone to use this"),
        Key::Glass if s.floating => Some("Floating style is always frosted"),
        _ => None,
    }
}

/// Other words people use for a setting (search finds them).
fn keywords(k: Key) -> &'static str {
    match k {
        Key::HoverDelay => "open speed wait lag sensitivity hover delay fast",
        Key::CloseDelay => "collapse leave grace hide",
        Key::Motion => "animation speed bouncy snappy smooth reduce motion spring",
        Key::Glass => "blur frosted transparent acrylic material",
        Key::Floating => "island style detached pill",
        Key::Theme => "dark light mode colour color",
        Key::Backdrop => "mica acrylic transparency background blur",
        Key::HideFs => "fullscreen full screen games video presentation hide",
        Key::Display => "monitor screen position multiple",
        Key::Autostart => "startup boot login launch sign in",
        Key::Waveform => "equaliser equalizer bars visualizer waveform",
        Key::Lyrics | Key::LyricsCompact => "karaoke lrclib song words",
        Key::Notifications => "toast messages alerts",
        Key::Peeks => "volume brightness battery osd indicators wifi",
        Key::Clipboard => "copy paste history",
        Key::Hotkey => "shortcut keyboard ctrl alt n",
        Key::Companion => "face eyes character pet",
        Key::Minimal => "thin bezel slim line",
        Key::Ocr => "text recognition screen copy",
        Key::TrayIcon => "notification area system tray",
        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey | Key::AiProvider | Key::AiModel => "ai gemini chatgpt claude openai anthropic api key",
        Key::IcsUrl => "google outlook icloud ical calendar link",
        Key::QsEnabled | Key::QsVisible => "android nearby share samsung",
        Key::LsEnabled => "localsend nearby",
        Key::Share => "phone qr browser",
        Key::SmbSetup => "iphone files smb",
        _ => "",
    }
}

fn flag(a: &mut App, k: Key) -> Option<&mut bool> {
    let s = &mut a.store;
    Some(match k {
        Key::HideFs => &mut s.settings.hide_fullscreen,
        Key::ShowClock => &mut s.settings.show_clock,
        Key::Minimal => &mut s.settings.minimal,
        Key::TrayIcon => &mut s.settings.tray_icon,
        Key::Ocr => &mut s.settings.ocr,
        Key::GameAuto => &mut s.settings.game_auto,
        Key::CpuAlerts => &mut s.settings.cpu_alerts,
        Key::DownloadPeek => &mut s.settings.download_peek,
        Key::ScreenshotPeek => &mut s.settings.screenshot_peek,
        Key::LsEnabled => &mut s.settings.ls_enabled,
        Key::KdeEnabled => &mut s.settings.kde_enabled,
        Key::PhoneClipPeek => &mut s.settings.phone_clip_peek,
        Key::PhoneScreens => &mut s.settings.phone_screens,
        Key::QsEnabled => &mut s.settings.qs_enabled,
        Key::QsVisible => &mut s.settings.qs_visible,
        Key::QsPublic => &mut s.settings.qs_public,
        Key::AskHotkey => &mut s.settings.ask_hotkey,
        Key::Floating => &mut s.settings.floating,
        Key::Share => &mut s.settings.share,
        Key::Hotkey => &mut s.settings.hotkey,
        Key::Glass => &mut s.settings.glass,
        Key::Waveform => &mut s.settings.live_waveform,
        Key::Companion => &mut s.settings.companion,
        Key::PrivacyDots => &mut s.settings.privacy_dots,
        Key::Lyrics => &mut s.settings.lyrics,
        Key::LyricsCompact => &mut s.settings.lyrics_compact,
        Key::TrackPeek => &mut s.settings.track_peek,
        Key::Notifications => &mut s.settings.notifications,
        Key::Peeks => &mut s.settings.peeks,
        Key::HideOsd => &mut s.settings.hide_native_osd,
        Key::Clipboard => &mut s.settings.clipboard_history,
        _ => return None,
    })
}

fn is_on(a: &mut App, k: Key) -> bool {
    if k == Key::Autostart {
        return sys::autostart();
    }
    if let Key::Page(i) = k {
        return MODULES.get(i as usize).is_some_and(|m| a.store.settings.tabs.iter().any(|t| t == m.id()));
    }
    flag(a, k).map(|f| *f).unwrap_or(false)
}

fn seg_opts(k: Key) -> Vec<&'static str> {
    match k {
        Key::Motion => MOTION_NAMES.to_vec(),
        Key::Theme => vec!["Dark", "Light"],
        Key::Backdrop => vec!["Mica", "Acrylic", "Mica Alt"],
        Key::AiProvider => (0..3).map(|i| crate::ask::Provider::from_index(i).name()).collect(),
        _ => Vec::new(),
    }
}

fn seg_get(a: &App, k: Key) -> usize {
    let s = &a.store.settings;
    match k {
        Key::Motion => s.motion.min(3) as usize,
        Key::Theme => s.settings_light as usize,
        Key::Backdrop => s.settings_backdrop.min(2) as usize,
        Key::AiProvider => s.ask_provider.min(2) as usize,
        _ => 0,
    }
}

fn seg_set(a: &mut App, k: Key, i: u8) {
    let s = &mut a.store.settings;
    match k {
        Key::Motion => s.motion = i.min(3),
        Key::Theme => s.settings_light = i == 1,
        Key::Backdrop => s.settings_backdrop = i.min(2),
        Key::AiProvider => s.ask_provider = i.min(2),
        _ => {}
    }
}

/// (min, max, step) of a slider.
fn slider_spec(k: Key) -> (u32, u32, u32) {
    match k {
        Key::HoverDelay => (0, 600, 10),
        Key::CloseDelay => (60, 1500, 20),
        Key::CalRemind => (0, 60, 5),
        Key::FocusMin => (5, 120, 5),
        Key::ShortMin => (1, 30, 1),
        Key::LongMin => (5, 60, 5),
        Key::Rounds => (1, 8, 1),
        _ => (0, 1, 1),
    }
}

fn slider_get(a: &App, k: Key) -> u32 {
    let s = &a.store;
    match k {
        Key::HoverDelay => s.settings.hover_delay_ms,
        Key::CloseDelay => s.settings.close_delay_ms,
        Key::CalRemind => s.settings.cal_remind_min,
        Key::FocusMin => s.focus.focus_min,
        Key::ShortMin => s.focus.short_min,
        Key::LongMin => s.focus.long_min,
        Key::Rounds => s.focus.rounds,
        _ => 0,
    }
}

fn slider_set(a: &mut App, k: Key, v: u32) {
    let (lo, hi, step) = slider_spec(k);
    let v = (lo + ((v.clamp(lo, hi) - lo + step / 2) / step) * step).min(hi);
    let s = &mut a.store;
    match k {
        Key::HoverDelay => s.settings.hover_delay_ms = v,
        Key::CloseDelay => s.settings.close_delay_ms = v,
        Key::CalRemind => s.settings.cal_remind_min = v,
        Key::FocusMin => s.focus.focus_min = v,
        Key::ShortMin => s.focus.short_min = v,
        Key::LongMin => s.focus.long_min = v,
        Key::Rounds => s.focus.rounds = v,
        _ => {}
    }
}

fn slider_text(k: Key, v: u32) -> String {
    match k {
        Key::HoverDelay if v == 0 => "Instant".into(),
        Key::HoverDelay | Key::CloseDelay => format!("{v} ms"),
        Key::CalRemind if v == 0 => "Off".into(),
        Key::CalRemind => format!("{v} min before"),
        Key::Rounds => format!("{v}"),
        _ => format!("{v} min"),
    }
}

fn step(a: &mut App, k: Key, d: i8) {
    let s = &mut a.store;
    match k {
        Key::Display => {
            let n = sys::monitors().len().max(1) as i64;
            s.settings.display = (s.settings.display as i64 + d as i64).rem_euclid(n) as u32;
        }
        Key::Page(i) => {
            // Move a pinned module left/right in the tab bar.
            let Some(m) = MODULES.get(i as usize) else { return };
            let o = &mut s.settings.tabs;
            if let Some(at) = o.iter().position(|x| x == m.id()) {
                let to = at as i64 + d as i64;
                if (0..o.len() as i64).contains(&to) {
                    o.swap(at, to as usize);
                }
            }
        }
        Key::Slot0 | Key::Slot1 => {
            let slot = &mut s.widgets.slots[(k == Key::Slot1) as usize];
            let i = WIDGETS.iter().position(|w| w == slot).unwrap_or(0) as i64;
            *slot = WIDGETS[(i + d as i64).rem_euclid(WIDGETS.len() as i64) as usize];
        }
        Key::CdDay | Key::CdMonth => {
            let (y, m, dd) = store::parse_date(&s.widgets.countdown_date).unwrap_or((2027, 1, 1));
            let (y, m, dd) = if k == Key::CdDay {
                store::civil_from_days(store::days_from_civil(y, m, dd) + d as i64)
            } else {
                store::add_months(y, m, dd, d as i64)
            };
            s.widgets.countdown_date = store::fmt_date(y, m, dd);
        }
        _ => {}
    }
}

fn value(a: &App, k: Key) -> String {
    let s = &a.store;
    match k {
        Key::Display => {
            let n = sys::monitors().len();
            if s.settings.display == 0 { "Main display".into() } else { format!("Display {} of {n}", s.settings.display + 1) }
        }
        Key::Slot0 => s.widgets.slots[0].label().into(),
        Key::Slot1 => s.widgets.slots[1].label().into(),
        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey => {
            let enc = match k {
                Key::AiKey => &s.settings.ai_key,
                Key::OpenAiKey => &s.settings.openai_key,
                _ => &s.settings.claude_key,
            };
            match sys::unprotect(enc) {
                Some(k) if k.len() > 4 => format!("•••• {}", &k[k.len() - 4..]),
                _ => String::new(),
            }
        }
        Key::AiModel => a.provider_cfg(crate::ask::Provider::from_index(s.settings.ask_provider)).1.to_string(),
        Key::IcsUrl => match sys::unprotect(&s.settings.ics_url) {
            Some(u) => {
                let host = u.split("://").nth(1).unwrap_or(&u).split('/').next().unwrap_or("").to_string();
                format!("{host} · ••••")
            }
            None => String::new(),
        },
        Key::TranslateTo => s.settings.translate_to.clone(),
        Key::ClockSearch => {
            let off = sys::zone_offset_min(&s.widgets.clock_tz, now_ms()).unwrap_or(s.widgets.clock_offset_min);
            format!("{} · {}", s.widgets.clock_city, sys::offset_label(off))
        }
        Key::CdSearch => s.widgets.countdown_title.clone(),
        Key::CdDay | Key::CdMonth => match store::parse_date(&s.widgets.countdown_date) {
            Some((y, m, d)) => {
                const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                const DOW: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
                if k == Key::CdDay {
                    format!("{}, {} {} {}", DOW[store::days_from_civil(y, m, d).rem_euclid(7) as usize], d, MON[(m - 1) as usize], y)
                } else {
                    format!("{} {}", MON[(m - 1) as usize], y)
                }
            }
            None => "—".into(),
        },
        k if !seg_opts(k).is_empty() => seg_opts(k)[seg_get(a, k).min(seg_opts(k).len() - 1)].to_string(),
        k if slider_spec(k) != (0, 1, 1) => slider_text(k, slider_get(a, k)),
        _ => String::new(),
    }
}

/// Validate and store a text field. Returns false (and keeps the old value) if invalid.
fn set_text(a: &mut App, k: Key, t: &str) -> bool {
    let t = t.trim();
    let s = &mut a.store;
    match k {
        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey => {
            let (slot, p) = match k {
                Key::AiKey => (&mut s.settings.ai_key, crate::ask::Provider::Gemini),
                Key::OpenAiKey => (&mut s.settings.openai_key, crate::ask::Provider::OpenAi),
                _ => (&mut s.settings.claude_key, crate::ask::Provider::Claude),
            };
            *slot = sys::protect(t);
            a.ask.key_check = if t.is_empty() { String::new() } else { format!("Checking the {} key…", p.name()) };
            if !t.is_empty() {
                // A first key also becomes the default AI.
                if a.providers_with_keys().len() == 1 {
                    a.store.settings.ask_provider = p.index();
                }
                crate::ask::check_key(p, t.to_string());
            }
        }
        Key::IcsUrl => {
            let local = t.starts_with("http://localhost") || t.starts_with("http://127.0.0.1"); // self-hosted on this PC
            let ok = t.is_empty() || ((t.starts_with("https://") || t.starts_with("webcal://") || local) && !t.contains(char::is_whitespace));
            if !ok {
                return false;
            }
            s.settings.ics_url = sys::protect(t);
        }
        Key::AiModel => {
            if !t.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)) {
                return false;
            }
            let p = crate::ask::Provider::from_index(s.settings.ask_provider);
            let v = if t.is_empty() { p.default_model().to_string() } else { t.to_string() };
            match p {
                crate::ask::Provider::Gemini => s.settings.ai_model = v,
                crate::ask::Provider::OpenAi => s.settings.openai_model = v,
                crate::ask::Provider::Claude => s.settings.claude_model = v,
            }
        }
        Key::TranslateTo => s.settings.translate_to = t.chars().take(40).collect(),
        _ => return false,
    }
    true
}

fn commit_edit(a: &mut App) {
    let Some((k, ed)) = a.settings_win.as_mut().and_then(|s| s.edit.take()) else { return };
    let text: String = ed.text.iter().collect();
    if matches!(k, Key::ClockSearch | Key::CdSearch) {
        return; // search fields only change on a pick (Enter = top pick, handled in WM_CHAR)
    }
    if set_text(a, k, &text) {
        a.apply_settings();
    }
}

// ---------------- search ----------------

struct Found {
    page: u8,
    /// Row index on the page (None: the page itself).
    row: Option<usize>,
    title: String,
    crumb: String,
    key: Option<Key>,
    toggle: bool,
}

/// How well `q` (lowercase, trimmed) matches: lower is better.
fn score(q: &str, title: &str, extra: &str) -> Option<u8> {
    let t = title.to_lowercase();
    let words = |s: &str| s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
    if t == q {
        Some(0)
    } else if t.starts_with(q) || words(&t).iter().any(|w| w.starts_with(q)) {
        Some(1)
    } else if t.contains(q) {
        Some(2)
    } else if words(extra).iter().any(|w| w.starts_with(q)) {
        Some(3)
    } else if q.split_whitespace().all(|w| t.contains(w) || extra.contains(w)) {
        Some(4)
    } else {
        None
    }
}

// ponytail: no typo tolerance yet (prefix, word and synonym matches only); add an edit-distance
// pass if people search with typos.
fn search(a: &App, q: &str) -> Vec<Found> {
    let q = q.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(u8, Found)> = Vec::new();
    let mut seen: Vec<Key> = Vec::new();
    for (pi, p) in PAGES.iter().enumerate() {
        let pi = pi as u8;
        if let Some(sc) = score(&q, p.name, "") {
            out.push((sc, Found { page: pi, row: None, title: p.name.into(), crumb: "Page".into(), key: None, toggle: false }));
        }
        let mut head = "";
        for (ri, r) in rows(a, pi).iter().enumerate() {
            if let Row::Head(h) = r {
                head = h;
            }
            let (Some(title), Some(k)) = (r.title(), r.key()) else { continue };
            if seen.contains(&k) || pi == SEC_HOME {
                continue;
            }
            let sub = match r {
                Row::Toggle(_, _, s) | Row::Seg(_, _, s) | Row::Step(_, _, s) | Row::Button(_, _, s, _) | Row::Search(_, _, s) | Row::Text(_, _, s) => *s,
                _ => "",
            };
            let extra = format!("{} {} {} {} {}", keywords(k), sub, value(a, k), head, seg_opts(k).join(" ")).to_lowercase();
            if let Some(sc) = score(&q, title, &extra) {
                seen.push(k);
                let crumb = if head.is_empty() || head == p.name { p.name.to_string() } else { format!("{} › {}", p.name, head) };
                out.push((sc, Found { page: pi, row: Some(ri), title: title.into(), crumb, key: Some(k), toggle: matches!(r, Row::Toggle(..) | Row::Module(_)) }));
            }
        }
    }
    out.sort_by_key(|(sc, f)| (*sc, f.row.is_some(), f.page));
    out.into_iter().map(|(_, f)| f).take(40).collect()
}

// ---------------- actions ----------------

fn go_page(a: &mut App, page: u8) {
    commit_edit(a);
    let reduced = a.store.settings.motion == 3;
    if let Some(s) = &mut a.settings_win {
        if s.page != page {
            s.page = page;
            s.pfade.snap(0.0);
            s.pfade.to(1.0, anim::spring(0.4, 0.0));
            if reduced {
                s.pfade.snap(1.0);
            }
            s.side_sel.to(side_y(page), anim::spring(0.32, 0.12));
            s.scroll.snap(0.0);
        }
        s.dirty = true;
    }
}

/// Open search result #i: its page, scrolled to the row, which pulses so the eye lands on it.
fn open_result(a: &mut App, i: usize) {
    let q: String = a.settings_win.as_ref().map(|s| s.query.iter().collect()).unwrap_or_default();
    let Some(f) = search(a, &q).into_iter().nth(i) else { return };
    go_page(a, f.page);
    let rows = rows(a, f.page);
    let Some(s) = &mut a.settings_win else { return };
    s.query.clear();
    s.qfocus = false;
    if let Some(ri) = f.row {
        let cw = content_width(s.w);
        let (ys, _, total) = layout(&s.gfx, &rows, cw);
        let view = s.h - HEAD;
        let y = (ys[ri].0 - view * 0.3).clamp(0.0, (total - view + 24.0).max(0.0));
        s.scroll.snap(y);
        s.pulse = Some((f.page, ri, Instant::now()));
    }
}

fn act(a: &mut App, p: SAct) {
    match p {
        SAct::Page(i) => {
            if let Some(s) = &mut a.settings_win {
                s.query.clear();
                s.qfocus = false;
            }
            go_page(a, i);
        }
        SAct::Query => {
            commit_edit(a);
            if let Some(s) = &mut a.settings_win {
                s.qfocus = true;
            }
        }
        SAct::Result(i) => open_result(a, i as usize),
        SAct::Preview => {
            if let Some(s) = &mut a.settings_win {
                let open = s.preview.target < 0.5;
                s.preview.to(open as u8 as f32, if open { anim::EXPAND } else { anim::COLLAPSE });
            }
        }
        SAct::Toggle(_) | SAct::Seg(..) | SAct::Slide(_) | SAct::Button(_) | SAct::Step(..) if p_disabled(a, p) => {}
        SAct::Toggle(Key::Autostart) => sys::set_autostart(!sys::autostart()),
        SAct::Toggle(Key::Page(i)) => {
            // Pin / unpin a module in the tab bar (at most MAX_TABS, never none).
            if let Some(m) = MODULES.get(i as usize) {
                let tabs = &mut a.store.settings.tabs;
                if let Some(at) = tabs.iter().position(|t| t == m.id()) {
                    if tabs.len() > 1 {
                        tabs.remove(at);
                    }
                } else if tabs.len() < MAX_TABS {
                    tabs.push(m.id().to_string());
                }
            }
            a.apply_settings();
        }
        SAct::Toggle(k) => {
            if let Some(f) = flag(a, k) {
                *f = !*f;
            }
            a.apply_settings();
        }
        SAct::Seg(k, i) => {
            seg_set(a, k, i);
            a.apply_settings();
            let (light, backdrop) = (a.store.settings.settings_light, a.store.settings.settings_backdrop);
            if let Some(s) = &mut a.settings_win {
                if matches!(k, Key::Theme | Key::Backdrop) {
                    s.backdrop_ok = apply_theme(s.hwnd, light, backdrop);
                }
                if k == Key::Motion {
                    // Show the new feel right away: the preview opens (or closes) with it.
                    let open = s.preview.target < 0.5;
                    s.preview.to(open as u8 as f32, if open { anim::EXPAND } else { anim::COLLAPSE });
                }
            }
        }
        SAct::Slide(_) => {} // handled while dragging
        SAct::Step(k, d) => {
            step(a, k, d);
            a.apply_settings();
        }
        SAct::Pick(k, i) => {
            let q: String = a.settings_win.as_ref().and_then(|s| s.edit.as_ref()).map(|e| e.1.text.iter().collect()).unwrap_or_default();
            apply_pick(a, k, &q, i as usize);
            if let Some(s) = &mut a.settings_win {
                s.edit = None;
            }
            a.apply_settings();
        }
        SAct::Field(k) => {
            commit_edit(a);
            // Search fields and secrets start empty (a key is never shown back).
            let text: Vec<char> = if matches!(k, Key::ClockSearch | Key::CdSearch | Key::AiKey | Key::OpenAiKey | Key::ClaudeKey | Key::IcsUrl) { Vec::new() } else { value(a, k).chars().collect() };
            if let Some(s) = &mut a.settings_win {
                let cursor = text.len();
                s.qfocus = false;
                s.edit = Some((k, Editor { text, cursor, focused: true, ..Default::default() }));
            }
        }
        SAct::Button(Key::DataFolder) => a.menu(5),
        SAct::Button(Key::PreviewCompanion) => a.preview_companion(),
        SAct::Button(Key::PreviewCharging) => a.preview_charging(),
        SAct::Button(Key::PreviewPeeks) => a.preview_peeks(),
        SAct::Button(Key::ShareReset) => a.reset_pairing(),
        SAct::Button(Key::ShareShortcuts) => a.copy_shortcut_setup(),
        SAct::Button(Key::SmbSetup) => a.smb_setup(),
        SAct::Button(Key::QsSendTo) => {
            crate::sys::toggle_send_to();
        }
        SAct::Button(Key::SmbCopy) => a.copy_smb_password(),
        SAct::Button(Key::SmbRemove) => crate::smb::remove(),
        SAct::Button(Key::KdePairQr) => a.open_pair(),
        SAct::Button(Key::KdeAlwaysOn) => crate::kdeconnect::grant_always_on(),
        SAct::Button(Key::KdeForget) => {
            crate::kdeconnect::unpair_all();
            a.store.settings.kde_paired.clear();
            a.store.save();
            a.apply_settings();
        }
        SAct::Button(Key::LsForget) => {
            a.store.settings.ls_trusted.clear();
            a.store.save();
            a.apply_settings();
        }
        SAct::Button(Key::CalRefresh) => a.reload_calendar(),
        SAct::Button(Key::PreviewLyrics) => {
            a.preview_lyrics();
        }
        SAct::Button(_) => {}
    }
    if let Some(s) = &mut a.settings_win {
        s.dirty = true;
    }
}

fn p_disabled(a: &App, p: SAct) -> bool {
    match p {
        SAct::Toggle(k) | SAct::Seg(k, _) | SAct::Slide(k) | SAct::Button(k) | SAct::Step(k, _) => disabled(a, k).is_some(),
        _ => false,
    }
}

fn slide_to(a: &mut App, x: f32) {
    let Some((k, tx, tw)) = a.settings_win.as_ref().and_then(|s| s.drag) else { return };
    let (lo, hi, _) = slider_spec(k);
    let f = ((x - tx) / tw).clamp(0.0, 1.0);
    let v = lo + ((hi - lo) as f32 * f).round() as u32;
    if v != slider_get(a, k) {
        slider_set(a, k, v);
        if let Some(s) = &mut a.settings_win {
            s.dirty = true;
        }
    }
}

// ---------------- input ----------------

fn handle(a: &mut App, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == WM_MOUSEWHEEL {
        let s = a.settings_win.as_mut()?;
        let notches = (wp.0 >> 16) as u16 as i16 as f32 / 120.0;
        if s.mouse.0 < SIDE {
            let max = (side_layout().3 + LIST_TOP + 12.0 - s.h).max(0.0);
            let t = (s.side_scroll.target - notches * 64.0).clamp(0.0, max);
            s.side_scroll.to(t, anim::SCROLL);
        } else {
            let max = (s.content_h - (s.h - HEAD) + 28.0).max(0.0);
            let t = (s.scroll.target - notches * 88.0).clamp(0.0, max);
            s.scroll.to(t, anim::SCROLL);
        }
        s.dirty = true;
        return Some(LRESULT(0));
    }
    let s = a.settings_win.as_mut()?;
    let x = (lp.0 & 0xffff) as i16 as f32 / s.scale;
    let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / s.scale;
    let hit = |s: &SettingsWin, x: f32, y: f32| s.hits.iter().rev().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|h| h.1);
    match msg {
        WM_MOUSEMOVE => {
            s.mouse = (x, y);
            if !s.tracking {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: s.hwnd, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                }
                s.tracking = true;
            }
            if s.drag.is_some() {
                slide_to(a, x);
                return Some(LRESULT(0));
            }
            let h = hit(s, x, y);
            if h != s.hot {
                s.hot = h;
                s.dirty = true;
            }
        }
        WM_MOUSELEAVE => {
            s.tracking = false;
            s.hot = None;
            s.dirty = true;
        }
        WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
            let cur = match s.hot {
                Some(SAct::Field(_) | SAct::Query) => IDC_IBEAM,
                Some(_) => IDC_HAND,
                None => IDC_ARROW,
            };
            unsafe {
                SetCursor(LoadCursorW(None, cur).ok());
            }
            return Some(LRESULT(1));
        }
        WM_LBUTTONDOWN => {
            let h = hit(s, x, y);
            s.press = h;
            s.dirty = true;
            let hwnd = s.hwnd;
            if !matches!(h, Some(SAct::Field(_)) | Some(SAct::Pick(..))) {
                commit_edit(a);
            }
            let disabled = h.is_some_and(|p| p_disabled(a, p));
            let s = a.settings_win.as_mut()?;
            if !matches!(h, Some(SAct::Query) | Some(SAct::Result(_))) {
                s.qfocus = false;
            }
            if let (Some(SAct::Slide(k)), false) = (h, disabled) {
                if let Some(r) = s.hits.iter().rev().find(|(_, p)| *p == SAct::Slide(k)).map(|h| h.0) {
                    s.drag = Some((k, r[0] + 9.0, r[2] - 18.0));
                    slide_to(a, x);
                }
            }
            unsafe {
                SetCapture(hwnd);
            }
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            if s.drag.take().is_some() {
                s.press = None;
                a.apply_settings();
                if let Some(s) = &mut a.settings_win {
                    s.dirty = true;
                }
                return Some(LRESULT(0));
            }
            let p = s.press.take();
            let now = hit(s, x, y);
            s.dirty = true;
            if let Some(p) = p.filter(|p| Some(*p) == now) {
                act(a, p);
            }
        }
        WM_CHAR => {
            let c = char::from_u32(wp.0 as u32);
            if s.edit.is_none() {
                // Typing anywhere searches (One UI / macOS); Esc clears; Enter opens the pick.
                match c {
                    Some('\u{1b}') => {
                        s.query.clear();
                        s.qfocus = false;
                    }
                    Some('\r') if !s.query.is_empty() => {
                        let i = s.sel;
                        open_result(a, i);
                    }
                    Some('\u{8}') => {
                        s.query.pop();
                        s.sel = 0;
                        s.scroll.snap(0.0);
                    }
                    Some(ch) if !ch.is_control() && s.query.len() < 40 && !(ch == ' ' && s.query.is_empty()) => {
                        s.query.push(ch);
                        s.qfocus = true;
                        s.sel = 0;
                        s.scroll.snap(0.0);
                    }
                    _ => return None,
                }
                if let Some(s) = &mut a.settings_win {
                    s.dirty = true;
                }
                return Some(LRESULT(0));
            }
            let Some((k, ed)) = s.edit.as_mut() else { return None };
            if ed.focused && matches!(c, Some(ch) if ch == '\u{8}' || !ch.is_control()) {
                ed.text.clear(); // select-all replace
                ed.cursor = 0;
                ed.focused = false;
                if c == Some('\u{8}') {
                    s.dirty = true;
                    return Some(LRESULT(0));
                }
            }
            match c {
                Some('\r') if matches!(k, Key::ClockSearch | Key::CdSearch) => {
                    let k = *k;
                    act(a, SAct::Pick(k, 0));
                }
                Some('\r') | Some('\t') => commit_edit(a),
                Some('\u{1b}') => s.edit = None,
                Some('\u{8}') => {
                    if ed.cursor > 0 {
                        ed.cursor -= 1;
                        ed.text.remove(ed.cursor);
                    }
                }
                Some(c) if !c.is_control() && ed.text.len() < 200 => {
                    ed.text.insert(ed.cursor, c);
                    ed.cursor += 1;
                }
                _ => {}
            }
            if let Some(s) = &mut a.settings_win {
                s.dirty = true;
            }
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
            if ctrl && matches!(vk, VK_F | VK_E) {
                commit_edit(a);
                if let Some(s) = &mut a.settings_win {
                    s.qfocus = true;
                    s.dirty = true;
                }
                return Some(LRESULT(0));
            }
            if s.edit.is_none() {
                if s.query.is_empty() {
                    // Back to Home like a browser's back (Alt+Left).
                    if vk == VK_LEFT && unsafe { GetKeyState(VK_MENU.0 as i32) } < 0 {
                        go_page(a, SEC_HOME);
                        return Some(LRESULT(0));
                    }
                    return None;
                }
                let q: String = s.query.iter().collect();
                let n = search(a, &q).len();
                let s = a.settings_win.as_mut()?;
                match vk {
                    VK_DOWN if n > 0 => s.sel = (s.sel + 1).min(n - 1),
                    VK_UP => s.sel = s.sel.saturating_sub(1),
                    _ => return None,
                }
                s.dirty = true;
                return Some(LRESULT(0));
            }
            let Some((_, ed)) = s.edit.as_mut() else { return None };
            ed.focused = false; // any caret movement drops the select-all
            match vk {
                VK_LEFT => ed.cursor = ed.cursor.saturating_sub(1),
                VK_RIGHT => ed.cursor = (ed.cursor + 1).min(ed.text.len()),
                VK_HOME => ed.cursor = 0,
                VK_END => ed.cursor = ed.text.len(),
                VK_DELETE if ed.cursor < ed.text.len() => {
                    ed.text.remove(ed.cursor);
                }
                _ => return None,
            }
            s.dirty = true;
        }
        WM_SIZE => {
            let (pw, ph) = ((lp.0 & 0xffff) as u32, ((lp.0 >> 16) & 0xffff) as u32);
            if pw > 0 && ph > 0 {
                s.w = pw as f32 / s.scale;
                s.h = ph as f32 / s.scale;
                let _ = s.gfx.resize(pw, ph);
                let max = (s.content_h - (s.h - HEAD) + 28.0).max(0.0);
                if s.scroll.target > max {
                    s.scroll.snap(max);
                }
                s.dirty = true;
            }
            return None;
        }
        WM_DPICHANGED => {
            let r = unsafe { &*(lp.0 as *const RECT) };
            s.scale = (wp.0 & 0xffff) as f32 / 96.0;
            s.dirty = true;
            unsafe {
                let _ = SetWindowPos(s.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        WM_SETTINGCHANGE => {
            s.dirty = true; // transparency effects switched on/off
            return None;
        }
        WM_ACTIVATE if (wp.0 & 0xffff) as u32 == WA_INACTIVE => {
            commit_edit(a);
            return None;
        }
        _ => return None,
    }
    Some(LRESULT(0))
}

// ---------------- frame ----------------

pub fn needs_frame(a: &App) -> bool {
    a.settings_win.as_ref().is_some_and(|s| {
        s.dirty
            || [&s.pfade, &s.side_sel, &s.side_scroll, &s.scroll, &s.preview].iter().any(|sp| !sp.settled())
            || s.hover.values().chain(s.knobs.values()).chain(s.segs.values()).any(|h| !h.settled())
            || s.pulse.is_some_and(|p| p.2.elapsed().as_secs_f32() < 1.6)
    })
}

pub fn frame(a: &mut App, _dt: f32) {
    if !needs_frame(a) {
        return;
    }
    // Knob and segment targets follow the stored values (also when changed elsewhere).
    let keys: Vec<Key> = a.settings_win.as_ref().map(|s| s.knobs.keys().copied().collect()).unwrap_or_default();
    let vals: Vec<(Key, bool)> = keys.into_iter().map(|k| (k, is_on(a, k))).collect();
    let skeys: Vec<Key> = a.settings_win.as_ref().map(|s| s.segs.keys().copied().collect()).unwrap_or_default();
    let svals: Vec<(Key, usize)> = skeys.into_iter().map(|k| (k, seg_get(a, k))).collect();
    let Some(s) = a.settings_win.as_mut() else { return };
    let dt = s.last.elapsed().as_secs_f32().min(1.0 / 30.0);
    s.last = Instant::now();
    for (k, on) in vals {
        if let Some(sp) = s.knobs.get_mut(&k) {
            sp.to(on as u8 as f32, anim::spring(0.28, 0.1));
        }
    }
    for (k, i) in svals {
        if let Some(sp) = s.segs.get_mut(&k) {
            sp.to(i as f32, anim::spring(0.3, 0.12));
        }
    }
    let hot = s.hot;
    for (act, sp) in s.hover.iter_mut() {
        sp.to((Some(*act) == hot) as u8 as f32, if Some(*act) == hot { anim::INTERACTIVE } else { anim::spring(0.25, 0.0) });
    }
    if let Some(h) = hot {
        s.hover.entry(h).or_insert_with(|| Spring::new(0.0, 0.002)).to(1.0, anim::INTERACTIVE);
    }
    s.hover.retain(|act, sp| Some(*act) == hot || sp.value > 0.002);
    for sp in s.hover.values_mut().chain(s.knobs.values_mut()).chain(s.segs.values_mut()) {
        sp.step(dt);
    }
    for sp in [&mut s.pfade, &mut s.side_sel, &mut s.side_scroll, &mut s.scroll, &mut s.preview] {
        sp.step(dt);
    }
    if s.pulse.is_some_and(|p| p.2.elapsed().as_secs_f32() > 1.6) {
        s.pulse = None;
    }
    s.dirty = false;
    let mut hits = std::mem::take(&mut s.hits);
    hits.clear();
    let out = draw(a, &mut hits);
    if let Some(s) = a.settings_win.as_mut() {
        s.hits = hits;
        s.content_h = out.content_h;
        for (k, on) in out.toggles {
            s.knobs.entry(k).or_insert_with(|| Spring::new(on as u8 as f32, 0.002));
        }
        for (k, i) in out.segs {
            s.segs.entry(k).or_insert_with(|| Spring::new(i as f32, 0.002));
        }
        // The highlighted result stays in range as the list changes.
        if out.results > 0 {
            s.sel = s.sel.min(out.results - 1);
        }
    }
}

// ---------------- layout ----------------

/// The content column's width for a window `w` DIPs wide (max 1000, per Windows' guidance).
fn content_width(w: f32) -> f32 {
    (w - SIDE - 72.0).clamp(300.0, 1000.0)
}

fn row_height(g: &Gfx, r: &Row, cw: f32) -> f32 {
    match r {
        Row::Head(_) => 38.0,
        Row::Info(t) => g.text_wrapped(t, 0.0, 0.0, cw - 8.0, 12.5, REGULAR, WHITE, false) + 14.0,
        Row::Preview => 184.0,
        Row::Slider(..) => 72.0,
        Row::Toggle(_, _, s) | Row::Step(_, _, s) | Row::Button(_, _, s, _) | Row::Search(_, _, s) | Row::Text(_, _, s) | Row::Seg(_, _, s) => {
            if s.is_empty() {
                50.0
            } else {
                62.0
            }
        }
        Row::Module(_) => 62.0,
    }
}

/// Rows' (y, height) from the content top, the cards' (y, height), and the total height.
fn layout(g: &Gfx, rows: &[Row], cw: f32) -> (Vec<(f32, f32)>, Vec<(f32, f32)>, f32) {
    let mut ys = Vec::with_capacity(rows.len());
    let mut cards: Vec<(f32, f32)> = Vec::new();
    let mut y = 0.0;
    let mut open = false;
    for (i, r) in rows.iter().enumerate() {
        let h = row_height(g, r, cw);
        if r.carded() {
            if !open {
                cards.push((y, 0.0));
                open = true;
            }
        } else if open {
            open = false;
            y += 6.0; // space under a card before a footer
        }
        if matches!(r, Row::Head(_)) && i > 0 {
            y += 14.0; // space between groups
        }
        ys.push((y, h));
        y += h;
        if let (true, Some(c)) = (r.carded(), cards.last_mut()) {
            c.1 = y - c.0;
        }
        if matches!(r, Row::Preview) {
            y += 12.0;
        }
    }
    (ys, cards, y)
}

// ---------------- drawing ----------------

struct Drawn {
    toggles: Vec<(Key, bool)>,
    segs: Vec<(Key, usize)>,
    content_h: f32,
    results: usize,
}

/// A Windows 11 toggle switch (40 × 20) at its left edge `x`, centred on `cy`.
#[allow(clippy::too_many_arguments)]
fn switch(g: &Gfx, p: &Pal, x: f32, cy: f32, kv: f32, hv: f32, pressed: bool, off: bool) {
    let (tw, th) = (40.0, 20.0);
    let k = kv.clamp(0.0, 1.0);
    let dim = if off { 0.4 } else { 1.0 };
    let track_off = if p.light { hex(0x000000, 0.02 + 0.03 * hv) } else { hex(0xFFFFFF, 0.04 + 0.04 * hv) };
    g.fill_rrect(x, cy - th / 2.0, tw, th, th / 2.0, alpha(mix(track_off, p.accent, k), dim));
    if k < 0.99 {
        g.stroke_rrect(x + 0.5, cy - th / 2.0 + 0.5, tw - 1.0, th - 1.0, (th - 1.0) / 2.0, 1.0, alpha(p.sub, (1.0 - k) * dim));
    }
    // Knob grows on hover and stretches while pressed (Windows 11 behaviour).
    let kr = 6.0 + 1.0 * hv;
    let stretch = if pressed { 3.0 } else { 0.0 };
    let kx = x + 10.0 + 20.0 * kv;
    let knob = mix(p.sub, WHITE, k);
    g.fill_rrect(kx - kr - stretch * (1.0 - k), cy - kr, kr * 2.0 + stretch, kr * 2.0, kr, alpha(knob, dim));
}

/// The live notch preview: a desktop with the notch at the top, in the current style, opening
/// and closing with the current motion springs.
#[allow(clippy::too_many_arguments)]
fn draw_preview(a: &App, s: &SettingsWin, g: &Gfx, x: f32, y: f32, w: f32, h: f32, hot: f32) {
    let st = &a.store.settings;
    g.fill_rrect(x, y, w, h, 12.0, hex(0x1C2029, 1.0));
    g.clip(x, y, w, h);
    g.fill_rrect(x + 28.0, y + 64.0, w - 56.0, h - 64.0 + 12.0, 10.0, hex(0x2A303B, 1.0));
    g.fill_rect(x + 28.0, y + 88.0, w - 56.0, 1.0, hex(0xFFFFFF, 0.05));
    let v = s.preview.value;
    let (cw0, ch0) = if st.minimal { (120.0, 9.0) } else { (156.0, 30.0) };
    let (ew, eh) = ((w - 96.0).min(340.0), 112.0);
    let pw = (cw0 + (ew - cw0) * v).max(20.0);
    let ph = (ch0 + (eh - ch0) * v).max(4.0);
    let floating = st.floating;
    let top = if floating { y + 8.0 } else { y };
    let r = if floating { (ph / 2.0).min(16.0 + 12.0 * v) } else { (9.0 + 15.0 * v.clamp(0.0, 1.2)).min(ph / 2.0) };
    let px = x + w / 2.0 - pw / 2.0;
    if floating {
        g.fill_rrect(px, top, pw, ph, r, hex(0x2E3138, 0.94));
        g.stroke_rrect(px + 0.5, top + 0.5, pw - 1.0, ph - 1.0, r, 1.0, hex(0xFFFFFF, 0.14));
    } else {
        g.fill_rrect(px, top - r, pw, ph + r, r, hex(0x000000, 1.0));
    }
    let accent = hex(0xFF6FA0, 1.0);
    // Closed: art and an equaliser; open: a small now-playing card.
    let ca = (1.0 - v * 2.2).clamp(0.0, 1.0);
    if ca > 0.01 && !st.minimal {
        g.alpha.set(g.alpha.get() * ca);
        g.fill_rrect(px + 8.0, top + 6.0, 18.0, 18.0, 5.0, hex(0xE0306A, 1.0));
        for (i, k) in [0.5, 0.9, 0.65, 1.0, 0.55].iter().enumerate() {
            let bh = 4.0 + 9.0 * k;
            g.fill_rrect(px + pw - 40.0 + i as f32 * 5.0, top + 15.0 - bh / 2.0, 2.5, bh, 1.25, accent);
        }
        g.alpha.set(g.alpha.get() / ca);
    }
    let ea = ((v - 0.45) / 0.55).clamp(0.0, 1.0);
    if ea > 0.01 {
        g.alpha.set(g.alpha.get() * ea);
        g.fill_rrect(px + 16.0, top + 16.0, 48.0, 48.0, 10.0, hex(0xE0306A, 1.0));
        g.text("Morning Drive", px + 76.0, top + 18.0, pw - 96.0, 18.0, 13.0, SEMIBOLD, Align::Left, WHITE);
        g.text("Islet · Preview", px + 76.0, top + 37.0, pw - 96.0, 16.0, 11.5, MEDIUM, Align::Left, hex(0xFFFFFF, 0.6));
        g.fill_rrect(px + 16.0, top + 80.0, pw - 32.0, 4.0, 2.0, hex(0xFFFFFF, 0.18));
        g.fill_rrect(px + 16.0, top + 80.0, (pw - 32.0) * 0.42, 4.0, 2.0, hex(0xFFFFFF, 0.9));
        g.alpha.set(g.alpha.get() / ea);
    }
    g.unclip();
    let hint = format!("{} · {}", MOTION_NAMES[st.motion.min(3) as usize], if s.preview.target > 0.5 { "click to close" } else { "click to open" });
    g.text(&hint, x + 16.0, y + h - 30.0, w - 32.0, 20.0, 12.0, MEDIUM, Align::Right, hex(0xFFFFFF, 0.5 + 0.3 * hot));
}

#[allow(clippy::too_many_arguments)]
fn field(s: &SettingsWin, g: &Gfx, p: &Pal, k: Key, val: &str, ph: &str, x: f32, cy: f32, w: f32, hit: &mut impl FnMut([f32; 4], SAct), h: f32) {
    let act = SAct::Field(k);
    let editing = s.edit.as_ref().filter(|(ek, _)| *ek == k);
    let (y, fh) = (cy - 16.0, 32.0);
    g.fill_rrect(x, y, w, fh, 6.0, if editing.is_some() { p.ctl_sel } else { mix(p.ctl, p.ctl_sel, h * 0.4) });
    g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, fh - 1.0, 6.0, 1.0, p.card_line);
    if editing.is_some() {
        g.fill_rect(x + 4.0, y + fh - 2.0, w - 8.0, 2.0, p.accent);
    }
    match editing {
        Some((_, ed)) => {
            let text: String = ed.text.iter().collect();
            let before: String = ed.text[..ed.cursor].iter().collect();
            if ed.focused && !text.is_empty() {
                g.fill_rrect(x + 7.0, y + 7.0, g.measure(&text, 13.0, REGULAR).min(w - 14.0) + 6.0, fh - 14.0, 4.0, alpha(p.accent, 0.4));
            }
            g.text(&text, x + 10.0, y, w - 20.0, fh, 13.0, REGULAR, Align::Left, p.text);
            if !ed.focused || text.is_empty() {
                let cx = x + 10.0 + g.measure(&before, 13.0, REGULAR);
                g.fill_rect(cx.min(x + w - 8.0), y + 8.0, 1.5, fh - 16.0, p.accent);
            }
        }
        None if val.is_empty() => g.text(ph, x + 10.0, y, w - 20.0, fh, 13.0, REGULAR, Align::Left, p.faint),
        None => g.text(val, x + 10.0, y, w - 20.0, fh, 13.0, REGULAR, Align::Left, p.text),
    }
    hit([x, y, w, fh], act);
}

fn draw(a: &mut App, hits: &mut Vec<([f32; 4], SAct)>) -> Drawn {
    let (page, query) = a.settings_win.as_ref().map(|s| (s.page, s.query.iter().collect::<String>())).unwrap_or_default();
    let found = search(a, &query);
    let rows = if query.trim().is_empty() { rows(a, page) } else { Vec::new() };
    let searching = !query.trim().is_empty();
    let mut toggles: Vec<(Key, bool)> = Vec::new();
    for k in rows.iter().filter(|r| matches!(r, Row::Toggle(..) | Row::Module(_))).filter_map(Row::key).chain(found.iter().filter(|f| f.toggle).filter_map(|f| f.key)) {
        toggles.push((k, is_on(a, k)));
    }
    let a: &App = a;
    let segs: Vec<(Key, usize)> = rows.iter().filter_map(|r| if let Row::Seg(k, ..) = r { Some((*k, seg_get(a, *k))) } else { None }).collect();
    let mut out = Drawn { toggles, segs, content_h: 0.0, results: found.len() };
    let Some(s) = a.settings_win.as_ref() else { return out };
    let g = &s.gfx;
    if !g.begin(s.scale) {
        return out;
    }
    let (ww, wh) = (s.w, s.h);
    let see_through = s.backdrop_ok && sys::transparency_enabled();
    let mut p = pal(a.store.settings.settings_light, see_through);
    if see_through && a.store.settings.settings_backdrop == 1 {
        // Acrylic shows the windows behind; a tint keeps text contrast (as Windows' own acrylic does).
        p.base[3] = if p.light { 0.45 } else { 0.55 };
    }
    let sc = s.scale;
    if let Some(geo) = g
        .geometry(|k| unsafe {
            k.BeginFigure(v2(0.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            k.AddLine(v2(ww * sc, 0.0));
            k.AddLine(v2(ww * sc, wh * sc));
            k.AddLine(v2(0.0, wh * sc));
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        })
        .and_then(|p| windows::core::Interface::cast::<ID2D1Geometry>(&p).ok())
    {
        let _ = g.set_shape(&geo, p.base, 0.0);
    }
    let hov = |a: SAct| s.hover.get(&a).map_or(0.0, |h| h.value);
    let pressed = |a: SAct| s.press == Some(a);
    let mut hit = |r: [f32; 4], act: SAct| hits.push((r, act));

    // ----- sidebar -----
    {
        let (bx, by, bw, bh) = (14.0, 12.0, SIDE - 28.0, 36.0);
        let hq = hov(SAct::Query);
        g.fill_rrect(bx, by, bw, bh, 8.0, if s.qfocus { p.ctl_sel } else { mix(p.ctl, p.ctl_sel, hq * 0.5) });
        g.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 8.0, 1.0, p.card_line);
        if s.qfocus {
            g.fill_rect(bx + 6.0, by + bh - 2.0, bw - 12.0, 2.0, p.accent);
        }
        g.icon(ic::SEARCH, bx + 18.0, by + bh / 2.0, 12.0, p.sub);
        if query.is_empty() {
            g.text("Search settings", bx + 34.0, by, bw - 90.0, bh, 13.0, REGULAR, Align::Left, p.faint);
            if !s.qfocus {
                let kw = 44.0;
                g.stroke_rrect(bx + bw - kw - 8.0, by + 9.0, kw, 18.0, 4.0, 1.0, p.line);
                g.text("Ctrl F", bx + bw - kw - 8.0, by + 9.0, kw, 18.0, 11.0, MEDIUM, Align::Center, p.faint);
            }
        } else {
            g.text(&query, bx + 34.0, by, bw - 44.0, bh, 13.0, REGULAR, Align::Left, p.text);
        }
        if s.qfocus {
            let cx = bx + 34.0 + if query.is_empty() { 0.0 } else { g.measure(&query, 13.0, REGULAR) };
            g.fill_rect(cx.min(bx + bw - 10.0), by + 10.0, 1.5, bh - 20.0, p.accent);
        }
        hit([bx, by, bw, bh], SAct::Query);

        let (items, heads, sep, _) = side_layout();
        let top = LIST_TOP;
        let off = top - s.side_scroll.value;
        g.clip(0.0, top - 4.0, SIDE, wh - top + 4.0);
        let x0 = 10.0;
        let iw = SIDE - 20.0;
        if !searching {
            let sy = s.side_sel.value + off;
            g.fill_rrect(x0, sy, iw, SROW - 2.0, 6.0, p.sel);
            g.fill_rrect(x0, sy + 8.0, 3.0, SROW - 18.0, 1.5, p.accent);
        }
        for (name, y) in heads {
            g.text(name, x0 + 10.0, y + off, iw, 22.0, 12.0, SEMIBOLD, Align::Left, p.faint);
        }
        g.fill_rect(x0 + 10.0, sep + off + 4.0, iw - 20.0, 1.0, p.line);
        for (pg, y) in items {
            let y = y + off;
            let act = SAct::Page(pg);
            let cur = pg == page && !searching;
            let h = hov(act);
            if h > 0.01 && !cur {
                g.fill_rrect(x0, y, iw, SROW - 2.0, 6.0, alpha(p.hover, h * 1.5));
            }
            let d = &PAGES[pg as usize];
            let ty = y + (SROW - 2.0 - 24.0) / 2.0;
            g.fill_rrect(x0 + 10.0, ty, 24.0, 24.0, 6.0, hex(d.tile, 1.0));
            g.icon(d.icon, x0 + 22.0, ty + 12.0, 12.5, WHITE);
            g.text(d.name, x0 + 44.0, y, iw - 50.0, SROW - 2.0, 13.5, if cur { SEMIBOLD } else { REGULAR }, Align::Left, p.text);
            if y + SROW > top && y < wh {
                hit([x0, y.max(top), iw, SROW - 2.0], act);
            }
        }
        g.unclip();
    }

    // ----- content pane -----
    let px0 = SIDE;
    g.fill_rrect(px0, 0.0, ww - px0 + 16.0, wh + 16.0, 10.0, p.pane);
    g.fill_rect(px0, 10.0, 1.0, wh - 10.0, alpha(p.line, 0.6));
    let cx0 = px0 + 36.0;
    let cw = content_width(ww);
    let f = s.pfade.value.clamp(0.0, 1.0);
    g.alpha.set(f);
    let base = g.push_xf(1.0, 0.0, 0.0, 20.0 * (1.0 - f), 0.0);
    let title = if searching { "Search" } else { PAGES[page as usize].name };
    let shrink = (s.scroll.value / 60.0).clamp(0.0, 1.0);
    g.text(title, cx0, 18.0 + 6.0 * shrink, cw, 44.0, 28.0 - 8.0 * shrink, SEMIBOLD, Align::Left, p.text);
    if s.scroll.value > 1.0 {
        g.fill_rect(px0, HEAD - 1.0, ww - px0, 1.0, alpha(p.line, shrink));
    }
    let view = wh - HEAD;
    let max = (s.content_h - view + 28.0).max(0.0);
    let scroll = s.scroll.value;
    g.clip(px0, HEAD, ww - px0, view);
    let layered = g.push_fade(px0, HEAD, ww - px0, view, 28.0, (scroll / 28.0).clamp(0.0, 1.0), ((max - scroll) / 28.0).clamp(0.0, 1.0));
    let y0 = HEAD + 6.0 - scroll;
    let mut hitv = |r: [f32; 4], act: SAct| {
        if r[1] + r[3] > HEAD && r[1] < wh {
            hit(r, act)
        }
    };
    let mut dropdown: Option<(Key, f32, f32, f32)> = None;
    if searching {
        // ----- search results -----
        let n = found.len();
        g.text(&if n == 0 { format!("No settings match “{}”", query.trim()) } else { format!("{n} result{} for “{}”", if n == 1 { "" } else { "s" }, query.trim()) }, cx0, y0, cw, 22.0, 13.0, MEDIUM, Align::Left, p.sub);
        let ry = y0 + 32.0;
        let rh = 58.0;
        if n == 0 {
            g.text("Try “dark”, “fullscreen”, “lyrics” or “shortcut”. Esc clears the search.", cx0, ry, cw, 22.0, 12.5, REGULAR, Align::Left, p.faint);
            out.content_h = 80.0;
        } else {
            g.fill_rrect(cx0, ry, cw, n as f32 * rh, 10.0, p.card);
            g.stroke_rrect(cx0 + 0.5, ry + 0.5, cw - 1.0, n as f32 * rh - 1.0, 10.0, 1.0, p.card_line);
            for (i, fd) in found.iter().enumerate() {
                let y = ry + i as f32 * rh;
                if y + rh < HEAD || y > wh {
                    continue;
                }
                let act = SAct::Result(i as u16);
                let h = hov(act);
                if i == s.sel || h > 0.01 {
                    g.fill_rrect(cx0 + 4.0, y + 4.0, cw - 8.0, rh - 8.0, 7.0, alpha(p.hover, if i == s.sel { 1.6 } else { h * 1.5 }));
                }
                if i > 0 {
                    g.fill_rect(cx0 + 56.0, y, cw - 72.0, 1.0, p.line);
                }
                let d = &PAGES[fd.page as usize];
                g.fill_rrect(cx0 + 16.0, y + rh / 2.0 - 12.0, 24.0, 24.0, 6.0, hex(d.tile, 1.0));
                g.icon(d.icon, cx0 + 28.0, y + rh / 2.0, 12.5, WHITE);
                g.text(&fd.title, cx0 + 56.0, y + 10.0, cw - 180.0, 20.0, 14.0, MEDIUM, Align::Left, p.text);
                g.text(&fd.crumb, cx0 + 56.0, y + 30.0, cw - 180.0, 18.0, 12.0, REGULAR, Align::Left, p.sub);
                hitv([cx0, y, cw - 80.0, rh], act);
                match (fd.toggle, fd.key) {
                    (true, Some(k)) => {
                        let on = out.toggles.iter().find(|t| t.0 == k).is_some_and(|t| t.1);
                        let kv = s.knobs.get(&k).map_or(on as u8 as f32, |sp| sp.value);
                        let ta = SAct::Toggle(k);
                        switch(g, &p, cx0 + cw - 56.0, y + rh / 2.0, kv, hov(ta), pressed(ta), disabled(a, k).is_some());
                        hitv([cx0 + cw - 80.0, y, 80.0, rh], ta);
                    }
                    _ => {
                        g.icon(ic::FORWARD, cx0 + cw - 24.0, y + rh / 2.0, 10.0, p.faint);
                        hitv([cx0 + cw - 80.0, y, 80.0, rh], act);
                    }
                }
            }
            out.content_h = 32.0 + n as f32 * rh;
        }
    } else {
        // ----- page -----
        let (ys, cards, total) = layout(g, &rows, cw);
        out.content_h = total;
        for (cy, ch) in &cards {
            let y = y0 + cy;
            if y + ch < HEAD || y > wh {
                continue;
            }
            g.fill_rrect(cx0, y, cw, *ch, 10.0, p.card);
            g.stroke_rrect(cx0 + 0.5, y + 0.5, cw - 1.0, ch - 1.0, 10.0, 1.0, p.card_line);
        }
        let right = cx0 + cw - 18.0;
        let mut prev_card = false;
        for (ri, row) in rows.iter().enumerate() {
            let (ry, rh) = ys[ri];
            let y = y0 + ry;
            let carded = row.carded();
            if carded && prev_card {
                g.fill_rect(cx0 + 16.0, y, cw - 32.0, 1.0, p.line);
            }
            prev_card = carded;
            if y + rh < HEAD - 4.0 || y > wh + 4.0 {
                continue;
            }
            if let Some((pp, pr, t)) = s.pulse {
                if pp == page && pr == ri {
                    let k = 1.0 - (t.elapsed().as_secs_f32() / 1.5).min(1.0);
                    g.fill_rrect(cx0 + 3.0, y + 3.0, cw - 6.0, rh - 6.0, 8.0, alpha(p.accent, 0.2 * k));
                }
            }
            let off = row.key().and_then(|k| disabled(a, k));
            let dimmed = |c: Rgba| if off.is_some() { alpha(c, 0.45) } else { c };
            let label = |t: &str, sub: &str| {
                let sub = off.unwrap_or(sub);
                if sub.is_empty() {
                    g.text(t, cx0 + 16.0, y, cw * 0.6, rh, 14.0, REGULAR, Align::Left, dimmed(p.text));
                } else {
                    g.text(t, cx0 + 16.0, y + 11.0, cw * 0.62, 20.0, 14.0, REGULAR, Align::Left, dimmed(p.text));
                    g.text(sub, cx0 + 16.0, y + 31.0, cw * 0.62, 18.0, 12.0, REGULAR, Align::Left, dimmed(p.sub));
                }
            };
            let cy = y + rh / 2.0;
            match row {
                Row::Head(t) => g.text(t, cx0 + 2.0, y + 12.0, cw, 22.0, 14.0, SEMIBOLD, Align::Left, p.text),
                Row::Info(t) => {
                    g.text_wrapped(t, cx0 + 4.0, y + 4.0, cw - 8.0, 12.5, REGULAR, p.sub, true);
                }
                Row::Preview => {
                    let h = hov(SAct::Preview);
                    draw_preview(a, s, g, cx0, y, cw, rh, h);
                    hitv([cx0, y, cw, rh], SAct::Preview);
                }
                Row::Toggle(k, t, sub) => {
                    label(t, sub);
                    let act = SAct::Toggle(*k);
                    let on = out.toggles.iter().find(|(kk, _)| kk == k).is_some_and(|t| t.1);
                    let kv = s.knobs.get(k).map_or(on as u8 as f32, |sp| sp.value);
                    let tx = right - 40.0;
                    g.text(if on { "On" } else { "Off" }, tx - 56.0, y, 46.0, rh, 13.0, REGULAR, Align::Right, dimmed(p.sub));
                    switch(g, &p, tx, cy, kv, hov(act), pressed(act), off.is_some());
                    hitv([cx0, y, cw, rh], act);
                }
                Row::Module(i) => {
                    let k = Key::Page(*i);
                    let on = out.toggles.iter().find(|(kk, _)| *kk == k).is_some_and(|t| t.1);
                    let m = MODULES[*i as usize];
                    let full = a.store.settings.tabs.len() >= MAX_TABS;
                    g.icon(crate::theme::page_icon(m), cx0 + 28.0, cy, 14.0, if on { p.text } else { p.sub });
                    g.text(m.label(), cx0 + 52.0, y + 11.0, cw * 0.5, 20.0, 14.0, REGULAR, Align::Left, p.text);
                    g.text(if on { "In the tab bar" } else if full { "Under More · tab bar full" } else { "Under More" }, cx0 + 52.0, y + 31.0, cw * 0.5, 18.0, 12.0, REGULAR, Align::Left, p.sub);
                    let act = SAct::Toggle(k);
                    let kv = s.knobs.get(&k).map_or(on as u8 as f32, |sp| sp.value);
                    let tx = right - 40.0;
                    switch(g, &p, tx, cy, kv, hov(act), pressed(act), false);
                    hitv([tx - 8.0, y, 56.0, rh], act);
                    for (d, bx, glyph) in [(-1i8, tx - 76.0, ic::BACK), (1, tx - 40.0, ic::FORWARD)].into_iter().filter(|_| on) {
                        let act = SAct::Step(k, d);
                        let h = hov(act);
                        let sz = if pressed(act) { 0.88 } else { 1.0 };
                        g.fill_rrect(bx - 14.0 * sz, cy - 14.0 * sz, 28.0 * sz, 28.0 * sz, 6.0, mix(p.ctl, p.ctl_sel, h));
                        g.icon(glyph, bx, cy, 10.0 * sz, p.text);
                        hitv([bx - 16.0, cy - 16.0, 32.0, 32.0], act);
                    }
                }
                Row::Seg(k, t, sub) => {
                    label(t, sub);
                    let opts = seg_opts(*k);
                    let widths: Vec<f32> = opts.iter().map(|o| g.measure(o, 13.0, SEMIBOLD) + 26.0).collect();
                    let total: f32 = widths.iter().sum::<f32>() + 6.0;
                    let (sx, sh) = (right - total, 32.0);
                    let sy = cy - sh / 2.0;
                    g.fill_rrect(sx, sy, total, sh, 8.0, alpha(p.ctl, if off.is_some() { 0.5 } else { 1.0 }));
                    // Sliding selection (follows its spring between segments).
                    let at = s.segs.get(k).map_or(seg_get(a, *k) as f32, |sp| sp.value).clamp(0.0, opts.len() as f32 - 1.0);
                    let xs: Vec<f32> = widths
                        .iter()
                        .scan(sx + 3.0, |acc, w| {
                            let x = *acc;
                            *acc += w;
                            Some(x)
                        })
                        .collect();
                    let (lo, fr) = (at.floor() as usize, at.fract());
                    let hi = (lo + 1).min(opts.len() - 1);
                    let selx = xs[lo] + (xs[hi] - xs[lo]) * fr;
                    let selw = widths[lo] + (widths[hi] - widths[lo]) * fr;
                    if p.light {
                        g.fill_rrect(selx, sy + 4.0, selw, sh - 6.0, 6.0, hex(0x000000, 0.06));
                    }
                    g.fill_rrect(selx, sy + 3.0, selw, sh - 6.0, 6.0, dimmed(p.ctl_sel));
                    let cur = seg_get(a, *k);
                    for (i, o) in opts.iter().enumerate() {
                        let act = SAct::Seg(*k, i as u8);
                        let h = hov(act);
                        let c = if i == cur { p.text } else { mix(p.sub, p.text, h) };
                        g.text(o, xs[i], sy, widths[i], sh, 13.0, if i == cur { SEMIBOLD } else { MEDIUM }, Align::Center, dimmed(c));
                        hitv([xs[i], sy, widths[i], sh], act);
                    }
                }
                Row::Slider(k, t) => {
                    let v = slider_get(a, *k);
                    let (lo, hi, _) = slider_spec(*k);
                    g.text(t, cx0 + 16.0, y + 10.0, cw * 0.6, 20.0, 14.0, REGULAR, Align::Left, dimmed(p.text));
                    g.text(&slider_text(*k, v), right - 160.0, y + 10.0, 160.0, 20.0, 13.0, SEMIBOLD, Align::Right, dimmed(p.sub));
                    let (tx, tw) = (cx0 + 16.0, cw - 34.0);
                    let ty = y + 46.0;
                    let f = (v - lo) as f32 / (hi - lo).max(1) as f32;
                    let act = SAct::Slide(*k);
                    let h = hov(act);
                    g.fill_rrect(tx, ty - 2.0, tw, 4.0, 2.0, dimmed(if p.light { hex(0x000000, 0.12) } else { hex(0xFFFFFF, 0.16) }));
                    g.fill_rrect(tx, ty - 2.0, (tw * f).max(4.0), 4.0, 2.0, dimmed(p.accent));
                    let kx = tx + tw * f;
                    let dragging = s.drag.is_some_and(|d| d.0 == *k);
                    g.circle(kx, ty, 10.0, dimmed(if p.light { hex(0xFFFFFF, 1.0) } else { hex(0x45454A, 1.0) }));
                    g.stroke_circle(kx, ty, 10.0, 1.0, p.card_line);
                    g.circle(kx, ty, if dragging { 4.5 } else { 5.0 + 1.5 * h }, dimmed(p.accent));
                    hitv([tx - 9.0, y + 28.0, tw + 18.0, 36.0], act);
                }
                Row::Step(k, t, sub) => {
                    label(t, sub);
                    let vw = 190.0;
                    let (minus, plus) = (SAct::Step(*k, -1), SAct::Step(*k, 1));
                    let bx = right - 14.0;
                    for (act, cx, glyph) in [(plus, bx, ic::FORWARD), (minus, bx - vw - 32.0, ic::BACK)] {
                        let h = hov(act);
                        let sz = if pressed(act) { 0.88 } else { 1.0 };
                        g.fill_rrect(cx - 14.0 * sz, cy - 14.0 * sz, 28.0 * sz, 28.0 * sz, 6.0, mix(p.ctl, p.ctl_sel, h));
                        g.icon(glyph, cx, cy, 10.0 * sz, p.text);
                        hitv([cx - 16.0, cy - 16.0, 32.0, 32.0], act);
                    }
                    g.text(&value(a, *k), bx - vw - 16.0, y, vw, rh, 13.5, SEMIBOLD, Align::Center, p.text);
                }
                Row::Button(k, t, sub, btn) => {
                    label(t, sub);
                    let act = SAct::Button(*k);
                    let bw = (g.measure(btn, 13.0, MEDIUM) + 32.0).max(88.0);
                    let h = hov(act);
                    let sz = if pressed(act) { 0.97 } else { 1.0 };
                    let (bx, by) = (right - bw, cy - 16.0);
                    g.fill_rrect(bx + bw * (1.0 - sz) / 2.0, by, bw * sz, 32.0, 6.0, dimmed(mix(p.ctl, p.ctl_sel, 0.35 + 0.65 * h)));
                    g.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, 31.0, 6.0, 1.0, p.card_line);
                    g.text(btn, bx, by, bw, 32.0, 13.0, MEDIUM, Align::Center, dimmed(p.text));
                    hitv([bx, by, bw, 32.0], act);
                }
                Row::Text(k, t, sub) => {
                    label(t, sub);
                    let fw = (cw * 0.42).min(320.0);
                    let ph = match k {
                        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey => "Paste your key",
                        Key::AiModel => crate::ask::Provider::from_index(a.store.settings.ask_provider).default_model(),
                        Key::IcsUrl => "Paste the link",
                        _ => "Automatic",
                    };
                    field(s, g, &p, *k, &value(a, *k), ph, right - fw, cy, fw, &mut hitv, hov(SAct::Field(*k)));
                }
                Row::Search(k, t, sub) => {
                    label(t, sub);
                    let fw = (cw * 0.42).min(320.0);
                    field(s, g, &p, *k, &value(a, *k), "Type to search", right - fw, cy, fw, &mut hitv, hov(SAct::Field(*k)));
                    if s.edit.as_ref().is_some_and(|e| e.0 == *k) {
                        dropdown = Some((*k, right - fw, cy + 18.0, fw));
                    }
                }
            }
        }
    }
    if layered {
        g.pop_layer();
    }
    g.unclip();
    // Suggestion dropdown, drawn over the rows below (its hits are pushed last, so they win).
    if let Some((k, dx, dy, dw)) = dropdown {
        let q: String = s.edit.as_ref().map(|e| e.1.text.iter().collect()).unwrap_or_default();
        let items = suggestions(k, &q);
        let ih = 36.0;
        let n = items.len().min(6);
        let dh = if n == 0 { 40.0 } else { n as f32 * ih + 8.0 };
        g.fill_rrect(dx - 2.0, dy + 4.0, dw + 4.0, dh + 4.0, 10.0, hex(0x000000, if p.light { 0.12 } else { 0.35 }));
        g.fill_rrect(dx, dy, dw, dh, 9.0, p.pop);
        g.stroke_rrect(dx, dy, dw, dh, 9.0, 1.0, p.card_line);
        if n == 0 {
            let hint = if q.trim().is_empty() { "Start typing…" } else { "No matches" };
            g.text(hint, dx + 14.0, dy, dw - 28.0, 40.0, 13.0, REGULAR, Align::Left, p.faint);
        }
        for (i, (label, detail)) in items.iter().take(6).enumerate() {
            let iy = dy + 4.0 + i as f32 * ih;
            let act = SAct::Pick(k, i as u8);
            let h = hov(act);
            if h > 0.01 || i == 0 {
                g.fill_rrect(dx + 4.0, iy, dw - 8.0, ih - 2.0, 6.0, alpha(p.hover, if i == 0 { 1.5 } else { 0.0 } + 2.0 * h));
            }
            g.text(label, dx + 14.0, iy, dw * 0.55, ih - 2.0, 13.0, SEMIBOLD, Align::Left, p.text);
            g.text(detail, dx + dw * 0.5, iy, dw * 0.5 - 14.0, ih - 2.0, 12.0, MEDIUM, Align::Right, p.sub);
            hit([dx + 4.0, iy, dw - 8.0, ih - 2.0], act);
        }
    }
    g.set_xf(base);
    g.alpha.set(1.0);
    let _ = g.end();
    out
}

/// Countdown events: (title, next date) from today, nearest first.
fn countdown_presets() -> Vec<(String, (i64, i64, i64))> {
    let t = crate::store::local_at(now_ms());
    let today = store::days_from_civil(t.year as i64, t.month as i64, t.day as i64);
    let next = |m: i64, d: i64| {
        let y = t.year as i64;
        if store::days_from_civil(y, m, d) >= today { (y, m, d) } else { (y + 1, m, d) }
    };
    let sat = today + ((6 - t.dow as i64 + 7) % 7).max(1);
    let (ny, nm, _) = store::add_months(t.year as i64, t.month as i64, 1, 1);
    let eom = store::civil_from_days(store::days_from_civil(ny, nm, 1) - 1);
    let mut v = vec![
        ("New Year".to_string(), next(1, 1)),
        ("Valentine's Day".into(), next(2, 14)),
        ("April Fools' Day".into(), next(4, 1)),
        ("Halloween".into(), next(10, 31)),
        ("Christmas".into(), next(12, 25)),
        ("New Year's Eve".into(), next(12, 31)),
        ("Next weekend".into(), store::civil_from_days(sat)),
        ("End of the month".into(), eom),
    ];
    v.sort_by_key(|(_, (y, m, d))| store::days_from_civil(*y, *m, *d));
    v
}

/// (label, detail) rows for a search field's dropdown.
fn suggestions(k: Key, q: &str) -> Vec<(String, String)> {
    let ql = q.trim().to_lowercase();
    match k {
        Key::ClockSearch if ql.is_empty() => Vec::new(),
        Key::ClockSearch => sys::search_zones(q)
            .into_iter()
            .take(6)
            .map(|z| {
                let off = sys::zone_offset_min(&z.key, now_ms()).unwrap_or(0);
                (sys::zone_city(&z.display, q), sys::offset_label(off))
            })
            .collect(),
        Key::CdSearch => {
            let t = crate::store::local_at(now_ms());
            let today = store::days_from_civil(t.year as i64, t.month as i64, t.day as i64);
            let (matched, custom) = cd_matches(&ql);
            let mut out: Vec<(String, String)> = matched
                .into_iter()
                .map(|(p, (y, m, d))| {
                    let days = store::days_from_civil(y, m, d) - today;
                    (p, if days == 0 { "Today".into() } else { format!("in {days} days") })
                })
                .collect();
            if custom {
                out.push((format!("“{}”", q.trim()), "Keep date".into())); // typed title goes last so Enter takes the event
            }
            out
        }
        _ => Vec::new(),
    }
}

/// Presets matching the query (room left for the typed title), and whether to offer that title.
fn cd_matches(ql: &str) -> (Vec<(String, (i64, i64, i64))>, bool) {
    let presets = countdown_presets();
    let custom = !ql.is_empty() && !presets.iter().any(|(p, _)| p.to_lowercase() == ql);
    let m = presets
        .into_iter()
        .filter(|(p, _)| ql.is_empty() || p.to_lowercase().contains(ql))
        .take(if custom { 5 } else { 6 })
        .collect();
    (m, custom)
}

fn apply_pick(a: &mut App, k: Key, q: &str, i: usize) {
    match k {
        Key::ClockSearch => {
            if let Some(z) = sys::search_zones(q).into_iter().nth(i) {
                a.store.widgets.clock_tz = z.key.clone();
                a.store.widgets.clock_city = sys::zone_city(&z.display, q).chars().take(24).collect();
            }
        }
        Key::CdSearch => {
            let ql = q.trim().to_lowercase();
            let (matched, custom) = cd_matches(&ql);
            if let Some((p, (y, m, d))) = matched.into_iter().nth(i) {
                a.store.widgets.countdown_title = p;
                a.store.widgets.countdown_date = store::fmt_date(y, m, d);
            } else if custom {
                a.store.widgets.countdown_title = q.trim().chars().take(28).collect();
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn countdown_search_prefers_events() {
        let (m, custom) = super::cd_matches("chr");
        assert_eq!(m[0].0, "Christmas"); // Enter (index 0) takes the event, not the typed prefix
        assert!(custom);
        let (m, custom) = super::cd_matches("christmas");
        assert_eq!(m.len(), 1);
        assert!(!custom);
        let (m, custom) = super::cd_matches("");
        assert_eq!((m.len(), custom), (6, false));
        let (_, custom) = super::cd_matches("dentist");
        assert!(custom);
    }

    #[test]
    fn search_ranks_titles_then_synonyms() {
        assert_eq!(super::score("open delay", "Open delay", ""), Some(0));
        assert_eq!(super::score("del", "Open delay", ""), Some(1), "a word in the title starts with it");
        assert_eq!(super::score("lag", "Open delay", super::keywords(super::Key::HoverDelay)), Some(3), "found by what people call the problem");
        assert_eq!(super::score("mica", "Backdrop", "mica acrylic mica alt"), Some(3), "found by a value");
        assert_eq!(super::score("zzz", "Open delay", ""), None);
    }

    #[test]
    fn sliders_snap_to_their_steps() {
        assert_eq!(super::slider_spec(super::Key::HoverDelay), (0, 600, 10));
        assert_eq!(super::slider_text(super::Key::HoverDelay, 0), "Instant");
        assert_eq!(super::slider_text(super::Key::CalRemind, 0), "Off");
        assert_eq!(super::slider_text(super::Key::CalRemind, 10), "10 min before");
    }

    #[test]
    fn sidebar_fits_the_default_window() {
        let (items, heads, _, total) = super::side_layout();
        assert_eq!(items.len(), super::PAGES.len(), "every page is in the sidebar once");
        assert_eq!(heads.len(), 4);
        assert!(super::LIST_TOP + total <= super::H0, "no scrolling at the default size: {total}");
        let mut ps: Vec<u8> = items.iter().map(|i| i.0).collect();
        ps.sort();
        ps.dedup();
        assert_eq!(ps.len(), super::PAGES.len());
    }
}
