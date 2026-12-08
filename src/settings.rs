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
const H0: f32 = 960.0;
const MIN_W: f32 = 820.0;
const MIN_H: f32 = 520.0;
/// Sidebar width, its row height, and where its list starts (below the search box).
const SIDE: f32 = 272.0;
const SROW: f32 = 32.0;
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
    UpdateCheck,
    AutoUpdate,
    Uninstall,
    Install,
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
    /// The notch is shown at all.
    NotchOn,
    /// The menu bar shows running apps' tray icons.
    MbTray,
    MbNotes,
    MbBluetooth,
    MbMusic,
    MbPrivacy,
    MbMonitor,
    MbTaskView,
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
    /// The dock (`crate::dock`).
    DockOn,
    DockEdge,
    DockDisplay,
    DockMode,
    DockTheme,
    DockTile,
    DockMagnify,
    DockMax,
    DockGlass,
    DockDots,
    DockLabels,
    DockBadges,
    DockOnlyRunning,
    DockDimMin,
    DockAutohide,
    DockReveal,
    DockHideFs,
    DockBounceLaunch,
    DockFront,
    DockHotkey,
    DockReset,
    DockThemeCopy,
    DockPreviews,
    DockBounceAttn,
    DockHideStyle,
    DockGenie,
    DockOpenZoom,
    DockMagKey,
    DockMinEffect,
    DockGenieSpeed,
    DockRecents,
    DockRecentCount,
    DockShowMin,
    DockPerDisplay,
    DockOtherDesktops,
    DockDownloads,
    DockMiddle,
    DockMagStyle,
    DockSmoothing,
    DockBounceCount,
    DockBounceStyle,
    DockMotion,
    DockPack,
    DockProfile,
    DockWave,
    DockLift,
    DockMagSpeed,
    DockSpeed,
    DockBounceHeight,
    /// Icon style gallery (Original, Clear, Mono, …).
    DockStyle,
    DockLookUndo,
    DockIconsReset,
    DockProfileNew,
    DockProfileDelete,
    DockResetLook,
    DockResetMotion,
    /// Where the dock sits along its edge, and its distance from the edge.
    DockAlong,
    DockGap,
    DockSpacing,
    DockIcon,
    /// Custom title bars (`crate::titlebar`).
    TbOn,
    TbPreset,
    TbSide,
    TbShape,
    TbSize,
    TbGlyphs,
    TbTitle,
    TbBar,
    TbTint,
    TbSnap,
    TbExcluded,
    /// Hot corner #n's action (`CornersCfg.actions`), and the wait in a corner.
    Corner(u8),
    /// The menu bar (`MenuBarCfg`).
    MbOn,
    MbHide,
    MbDisplays,
    MbLook,
    MbClock,
    MbControl,
    MbBattery,
    MbBatteryPct,
    MbLanguage,
    MbSearch,
    /// The dock's size on display #n (`sys::monitors` order).
    DockDisplaySize(u8),
    CornerDelay,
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
    /// A pop-up button (opens its menu).
    Popup(Key),
    /// Icon gallery card: (0 styles / 1 packs, index). The card after the last pack adds one.
    Look(u8, u16),
    /// Review list: imported image #n (opens its app menu).
    Review(u16),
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
    /// macOS pop-up button: the current value; a click lists the choices.
    Popup(Key, &'static str),
    /// Icon gallery: (0 styles / 1 packs, cards). Its own cards, like the preview.
    Looks(u8, u16),
    /// One imported image to check or give to an app.
    ReviewItem(u16),
    /// Live title bar samples in the chosen style (their own card).
    Bars,
}

impl Row {
    /// In a card (vs. headings, footers and the preview, which sit outside one).
    fn carded(&self) -> bool {
        !matches!(self, Row::Head(_) | Row::Info(_) | Row::Preview | Row::Looks(..) | Row::Bars)
    }

    fn key(&self) -> Option<Key> {
        match self {
            Row::Toggle(k, ..) | Row::Seg(k, ..) | Row::Slider(k, _) | Row::Step(k, ..) | Row::Button(k, ..) | Row::Search(k, ..) | Row::Text(k, ..) => Some(*k),
            Row::Module(i) => Some(Key::Page(*i)),
            Row::Popup(k, _) => Some(*k),
            Row::Looks(0, _) => Some(Key::DockStyle),
            Row::Looks(..) => Some(Key::DockPack),
            _ => None,
        }
    }

    fn title(&self) -> Option<&str> {
        match self {
            Row::Toggle(_, t, _) | Row::Seg(_, t, _) | Row::Slider(_, t) | Row::Step(_, t, _) | Row::Button(_, t, ..) | Row::Search(_, t, _) | Row::Text(_, t, _) => Some(t),
            Row::Module(i) => MODULES.get(*i as usize).map(|m| m.label()),
            Row::Popup(_, t) => Some(t),
            Row::Looks(0, _) => Some("Icon style"),
            Row::Looks(..) => Some("Icon pack"),
            _ => None,
        }
    }
}

// ---------------- pages ----------------

struct PageDef {
    name: &'static str,
    icon: char,
}

const PAGES: [PageDef; 23] = [
    PageDef { name: "Home", icon: ic::HOME },
    PageDef { name: "Appearance", icon: ic::BRUSH },
    PageDef { name: "Motion", icon: ic::BOLT },
    PageDef { name: "Behaviour", icon: ic::SLIDERS },
    PageDef { name: "Position & displays", icon: ic::MONITOR },
    PageDef { name: "Media", icon: ic::MUSIC },
    PageDef { name: "Notifications", icon: ic::BELL },
    PageDef { name: "System indicators", icon: ic::VOLUME },
    PageDef { name: "Timers & focus", icon: ic::TIMER },
    PageDef { name: "Calendar", icon: ic::CALENDAR },
    PageDef { name: "Modules", icon: ic::APPS },
    PageDef { name: "Phone & sharing", icon: ic::PHONE },
    PageDef { name: "Clipboard", icon: ic::CLIPBOARD },
    PageDef { name: "Ask & AI", icon: ic::SPARKLE },
    PageDef { name: "Widgets", icon: ic::WIDGETS },
    PageDef { name: "Startup & data", icon: ic::POWER },
    PageDef { name: "About", icon: ic::INFO },
    PageDef { name: "Dock", icon: ic::DOCK },
    PageDef { name: "Dock motion", icon: ic::GAUGE },
    PageDef { name: "Dock icons & items", icon: ic::IMAGE },
    PageDef { name: "Title bars", icon: ic::WINDOWS },
    PageDef { name: "Hot corners", icon: ic::MONITOR },
    PageDef { name: "Menu bar", icon: ic::MENU_BAR },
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
pub const SEC_DOCK: u8 = 17;
pub const SEC_DOCK_MOTION: u8 = 18;
pub const SEC_DOCK_ICONS: u8 = 19;
pub const SEC_TITLEBARS: u8 = 20;
pub const SEC_CORNERS: u8 = 21;
pub const SEC_MENUBAR: u8 = 22;

/// Sidebar groups, ordered by how often people visit them.
const GROUPS: [(&str, &[u8]); 5] = [
    ("Your notch", &[SEC_APPEARANCE, SEC_MOTION, SEC_BEHAVIOUR, SEC_DISPLAYS]),
    ("Desktop", &[SEC_DOCK, SEC_DOCK_MOTION, SEC_DOCK_ICONS, SEC_MENUBAR, SEC_TITLEBARS, SEC_CORNERS]),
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
        y += 6.0;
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
    pub(crate) page: u8,
    /// Page change: 0 → 1 (fade and slide in).
    pfade: Spring,
    /// Sidebar selection (y) and the sidebar's own scroll.
    side_sel: Spring,
    side_scroll: Spring,
    /// Content scroll offset (DIPs), springy like iOS lists, and how tall the content is.
    scroll: Spring,
    content_h: f32,
    pub(crate) hits: Vec<([f32; 4], SAct)>,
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
    /// A pop-up menu to run after the current message: (key, anchor x, y in DIPs).
    popup: Option<(Key, f32, f32)>,
    /// Icon packs as the gallery shows them (None: read them again).
    packs: Option<Vec<PackInfo>>,
    /// The look changed: an Undo button until then.
    undo_until: Option<Instant>,
    /// The pack whose imported images are listed for review, and the list.
    review: Option<(String, Vec<crate::dock::icons::Review>)>,
    /// An import is running; the last import's outcome.
    importing: bool,
    import_msg: String,
    /// Files are being dragged over the window.
    drop_hover: bool,
    /// A gallery / review menu to run after the current message, at (x, y) DIPs.
    look_menu: Option<(SAct, f32, f32)>,
    /// Open the icon-pack picker after the current message.
    pick: bool,
    backdrop_ok: bool,
    last: Instant,
    /// One immediate redraw after a surface rebuild (no busy loop if the GPU stays away).
    retried: bool,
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
        let Ok(hwnd) = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, class, &windows::core::HSTRING::from(format!("{} Settings", crate::APP_NAME)), style, x, y, ww, wh, None, None, Some(inst.into()), None) else { return };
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
            popup: None,
            packs: None,
            undo_until: None,
            review: None,
            importing: false,
            import_msg: String::new(),
            drop_hover: false,
            look_menu: None,
            pick: false,
            backdrop_ok,
            last: Instant::now(),
            retried: false,
        };
        // Never a window without its state (it would stay blank): no app → no window.
        if crate::with_app_pub(|a| a.settings_win = Some(win)).is_none() {
            let _ = DestroyWindow(hwnd);
            return;
        }
        sys::register_drop_to(hwnd, WM_SET_DROP);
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
    let r = crate::with_app_pub(|a| handle(a, msg, wp, lp)).flatten();
    run_popup(hwnd);
    run_look_menu(hwnd);
    run_pick(hwnd);
    if let Some(r) = r {
        return r;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// A pop-up button's menu. Runs outside the app borrow: the menu has its own message loop.
fn run_popup(hwnd: HWND) {
    let Some(Some((k, x, y, scale))) = crate::with_app_pub(|a| a.settings_win.as_mut().and_then(|s| s.popup.take().map(|(k, x, y)| (k, x, y, s.scale)))) else { return };
    let Some((opts, cur)) = crate::with_app_pub(|a| popup_opts(a, k)) else { return };
    let entries = opts.into_iter().enumerate().map(|(i, o)| crate::menu::Entry::check(i as u32 + 1, o, i == cur)).collect();
    let mut pt = POINT { x: (x * scale) as i32, y: (y * scale) as i32 };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
    }
    let id = crate::menu::show_at(hwnd, entries, pt);
    crate::with_app_pub(|a| {
        if id > 0 {
            popup_set(a, k, (id - 1) as usize);
            a.apply_settings();
        }
        if let Some(s) = &mut a.settings_win {
            s.dirty = true;
        }
    });
}

/// Per-display dock size rows (the main display first).
const DISPLAY_SIZE_LABELS: [&str; 4] = ["Size on the main display", "Size on display 2", "Size on display 3", "Size on display 4"];

/// Title bar button shapes (`TitlebarCfg.shape`).
const TB_SHAPES: [&str; 5] = ["Auto", "Circle", "Rounded square", "Pill", "Square"];

/// A pop-up's choices and the current one.
/// The menu bar's looks in the order offered, as `MenuBarCfg.look` values.
const MB_LOOKS: [(u8, &str); 6] = [(0, "Frosted glass (follows Windows)"), (3, "Dark glass"), (4, "Light glass"), (5, "Accent glass"), (1, "Black"), (2, "Clear")];

fn popup_opts(a: &App, k: Key) -> (Vec<String>, usize) {
    match k {
        Key::MbLook => (MB_LOOKS.iter().map(|l| l.1.to_string()).collect(), MB_LOOKS.iter().position(|l| l.0 == a.store.menubar.look).unwrap_or(0)),
        Key::Display => {
            let n = sys::monitors().len().max(1);
            ((0..n).map(|i| if i == 0 { "Main display".to_string() } else { format!("Display {}", i + 1) }).collect(), (a.store.settings.display as usize).min(n - 1))
        }
        Key::DockDisplay => {
            let n = sys::monitors().len().max(1);
            ((0..n).map(|i| if i == 0 { "Main display".to_string() } else { format!("Display {}", i + 1) }).collect(), (a.store.dock.display as usize).min(n - 1))
        }
        Key::DockTheme => {
            let v = crate::dock::theme::names();
            let cur = v.iter().position(|n| n.eq_ignore_ascii_case(&a.store.dock.theme)).unwrap_or(0);
            (v, cur)
        }
        Key::DockMotion => (crate::dock::MOTIONS.iter().map(|m| m.to_string()).collect(), a.store.dock.motion.min(4) as usize),
        Key::DockPack => {
            let mut v = vec!["None".to_string()];
            v.extend(crate::dock::icons::names());
            let cur = v.iter().position(|n| *n == a.store.dock.icon_pack).filter(|_| !a.store.dock.icon_pack.is_empty()).unwrap_or(0);
            (v, cur)
        }
        Key::DockProfile => {
            let v = a.store.dock.profile_names();
            let cur = v.iter().position(|n| *n == a.store.dock.profile).unwrap_or(0);
            (v, cur)
        }
        Key::Corner(i) => (crate::corners::ACTIONS.iter().map(|n| n.to_string()).collect(), a.store.corners.actions[(i as usize).min(3)] as usize),
        Key::TbPreset => (crate::titlebar::look::PRESETS.iter().map(|n| n.to_string()).collect(), a.store.titlebar.preset as usize),
        Key::TbShape => (TB_SHAPES.iter().map(|n| n.to_string()).collect(), a.store.titlebar.shape as usize),
        Key::TbSize => (crate::titlebar::SIZES.iter().enumerate().map(|(i, s)| if i == 0 { "Auto".to_string() } else { s.0.to_string() }).collect(), a.store.titlebar.size as usize),
        Key::TbBar => (crate::titlebar::BARS.iter().enumerate().map(|(i, b)| if i == 0 { "Auto".to_string() } else { b.0.to_string() }).collect(), a.store.titlebar.bar as usize),
        Key::Slot0 | Key::Slot1 => {
            let cur = a.store.widgets.slots[(k == Key::Slot1) as usize];
            (WIDGETS.iter().map(|w| w.label().to_string()).collect(), WIDGETS.iter().position(|w| *w == cur).unwrap_or(0))
        }
        _ => (Vec::new(), 0),
    }
}

fn popup_set(a: &mut App, k: Key, i: usize) {
    if k == Key::MbLook {
        a.store.menubar.look = MB_LOOKS[i.min(MB_LOOKS.len() - 1)].0;
        return;
    }
    let t = &mut a.store.titlebar;
    match k {
        Key::Corner(c) => a.store.corners.actions[(c as usize).min(3)] = i.min(crate::corners::ACTIONS.len() - 1) as u8,
        Key::TbPreset => t.preset = (i.min(crate::titlebar::look::PRESETS.len() - 1)) as u8,
        Key::TbShape => t.shape = i.min(TB_SHAPES.len() - 1) as u8,
        Key::TbSize => t.size = i.min(crate::titlebar::SIZES.len() - 1) as u8,
        Key::TbBar => t.bar = i.min(crate::titlebar::BARS.len() - 1) as u8,
        Key::Display => a.store.settings.display = i as u32,
        Key::DockDisplay => a.store.dock.display = i as u32,
        Key::DockTheme => {
            if let Some(n) = crate::dock::theme::names().get(i) {
                a.store.dock.set_theme(n);
            }
        }
        Key::DockMotion => a.store.dock.set_motion(i as u8),
        Key::DockPack => {
            a.store.dock.icon_pack = if i == 0 { String::new() } else { crate::dock::icons::names().get(i - 1).cloned().unwrap_or_default() };
        }
        Key::DockProfile => {
            if let Some(n) = a.store.dock.profile_names().get(i) {
                a.store.dock.switch_profile(n);
            }
        }
        Key::Slot0 | Key::Slot1 => {
            if let Some(w) = WIDGETS.get(i) {
                a.store.widgets.slots[(k == Key::Slot1) as usize] = *w;
            }
        }
        _ => {}
    }
}

// ---------------- model ----------------

fn rows(a: &App, page: u8) -> Vec<Row> {
    use Row::*;
    match page {
        SEC_HOME => vec![
            Preview,
            Head("Quick settings"),
            Seg(Key::Motion, "Animation style", ""),
            Slider(Key::HoverDelay, "Open delay"),
            Toggle(Key::HideFs, "Hide in full-screen apps", ""),
            Toggle(Key::Lyrics, "Synced lyrics", ""),
        ],
        SEC_APPEARANCE if !a.store.settings.notch => vec![
            Head("Notch"),
            Toggle(Key::NotchOn, "Show the notch", "Off: Perch keeps running (dock, menu bar, title bars) without it"),
        ],
        SEC_APPEARANCE => vec![
            Preview,
            Head("Notch"),
            Toggle(Key::NotchOn, "Show the notch", "Off: Perch keeps running (dock, menu bar, title bars) without it"),
            Toggle(Key::Floating, "Floating style", ""),
            Toggle(Key::Glass, "Frosted glass when open", ""),
            Toggle(Key::ShowClock, "Clock when idle", ""),
            Toggle(Key::Minimal, "Minimal notch", "A slim bar when idle"),
            Toggle(Key::Companion, "Resting companion", ""),
            Button(Key::PreviewCompanion, "Companion", "", "Preview"),
            Head("Settings window"),
            Seg(Key::Theme, "Theme", ""),
            Seg(Key::Backdrop, "Backdrop", ""),
        ],
        SEC_MOTION => vec![
            Preview,
            Head("Animation"),
            Seg(Key::Motion, "Animation style", ""),
            Toggle(Key::Waveform, "Animated equaliser", ""),
        ],
        SEC_BEHAVIOUR => vec![
            Head("Opening and closing"),
            Slider(Key::HoverDelay, "Open delay"),
            Slider(Key::CloseDelay, "Close delay"),
            Head("Keyboard"),
            Toggle(Key::Hotkey, "Open the notch", "Ctrl + Alt + N"),
            Toggle(Key::AskHotkey, "Ask", "Ctrl + Alt + Space"),
            Toggle(Key::Ocr, "Copy text from the screen", "Ctrl + Alt + T"),
        ],
        SEC_DISPLAYS => vec![
            Head("Placement"),
            Popup(Key::Display, "Show on"),
            Toggle(Key::HideFs, "Hide in full-screen apps", ""),
            Toggle(Key::GameAuto, "Game mode in full screen", "Only important alerts"),
            Head("Privacy"),
            Toggle(Key::PrivacyDots, "Camera and microphone dots", ""),
        ],
        SEC_MUSIC => vec![
            Head("Lyrics"),
            Toggle(Key::Lyrics, "Synced lyrics", "From lrclib.net"),
            Toggle(Key::LyricsCompact, "Lyrics in the closed notch", ""),
            Button(Key::PreviewLyrics, "Lyrics", "", "Preview"),
            Head("Now playing"),
            Toggle(Key::TrackPeek, "Show track changes", ""),
            Toggle(Key::Waveform, "Animated equaliser", ""),
        ],
        SEC_NOTIFY => vec![
            Head("Notifications"),
            Toggle(Key::Notifications, "App notifications", ""),
            Toggle(Key::DownloadPeek, "Finished downloads", ""),
            Toggle(Key::ScreenshotPeek, "New screenshots", ""),
            Button(Key::PreviewPeeks, "Alerts", "", "Preview"),
        ],
        SEC_INDICATORS => vec![
            Head("System indicators"),
            Toggle(Key::Peeks, "Volume, brightness and battery", ""),
            Toggle(Key::HideOsd, "Replace the Windows volume flyout", ""),
            Toggle(Key::CpuAlerts, "High CPU alert", ""),
            Button(Key::PreviewCharging, "Charging", "", "Preview"),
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
            Popup(Key::Slot0, "Left widget"),
            Popup(Key::Slot1, "Right widget"),
            Head("World clock"),
            Search(Key::ClockSearch, "City", ""),
            Head("Countdown"),
            Search(Key::CdSearch, "Event", ""),
            Step(Key::CdDay, "Date", ""),
            Step(Key::CdMonth, "Month", ""),
        ],
        SEC_MODULES => {
            let mut v = vec![Head("Tab bar")];
            // Pinned first, in tab order, then the rest.
            let tabs: Vec<u8> = a.store.settings.tabs.iter().filter_map(|id| MODULES.iter().position(|m| m.id() == id).map(|i| i as u8)).collect();
            v.extend(tabs.iter().map(|&i| Module(i)));
            v.extend((0..MODULES.len() as u8).filter(|i| !tabs.contains(i)).map(Module));
            v
        }
        SEC_PHONE => phone_rows(a),
        SEC_CLIPBOARD => vec![
            Head("Clipboard"),
            Toggle(Key::Clipboard, "Clipboard history", "Kept in memory only"),
        ],
        SEC_CALENDAR => {
            let mut v = vec![
                Head("Calendar"),
                Text(Key::IcsUrl, "Calendar link", "iCal address from Google, Outlook or iCloud"),
                Slider(Key::CalRemind, "Remind me"),
                Button(Key::CalRefresh, "Events", "", "Refresh"),
            ];
            if !a.cal_status.is_empty() {
                v.push(Info(a.cal_status.clone()));
            }
            v
        }
        SEC_DOCK => {
            // Laid out like the Mac's Desktop & Dock: the few choices people make first, then
            // behaviour. Rows that don't apply right now are left out rather than greyed.
            let d = &a.store.dock;
            let mut v = vec![Head("Dock"), Toggle(Key::DockOn, "Show the dock", "App icons along the edge of the screen")];
            if !d.on {
                return v;
            }
            if crate::dock::safe() {
                v.push(Info("Safe mode: Perch restarted after repeated crashes, so the dock uses the Apple theme with no icon pack or previews until Perch next starts.".into()));
            }
            v.push(Popup(Key::DockTheme, "Theme"));
            v.push(Seg(Key::DockGlass, "Appearance", ""));
            v.push(Slider(Key::DockTile, "Dock size"));
            v.push(Slider(Key::DockIcon, "Icon size"));
            v.push(Slider(Key::DockSpacing, "Space between icons"));
            v.push(Toggle(Key::DockMagnify, "Magnification", "More under Dock motion"));
            if d.magnify {
                v.push(Slider(Key::DockMax, "Magnified size"));
            }
            v.push(Head("Position"));
            v.push(Seg(Key::DockEdge, "Position on screen", ""));
            v.push(Slider(Key::DockAlong, "Position along the edge"));
            v.push(Slider(Key::DockGap, "Distance from the edge"));
            if sys::monitors().len() > 1 {
                v.push(Seg(Key::DockMode, "Displays", ""));
                if d.mode == 0 {
                    v.push(Popup(Key::DockDisplay, "Show on"));
                }
                if d.mode == 2 {
                    for i in 0..sys::monitors().len().min(DISPLAY_SIZE_LABELS.len()) {
                        v.push(Slider(Key::DockDisplaySize(i as u8), DISPLAY_SIZE_LABELS[i]));
                    }
                    v.push(Toggle(Key::DockPerDisplay, "Each display's own windows", "A dock shows the open apps on its display; pinned apps stay on every dock"));
                }
            }
            v.push(Head("Behaviour"));
            v.push(Seg(Key::DockAutohide, "Hide automatically", if d.autohide { "Point at the edge to show it" } else if d.dodge && d.smart_hide { "While the app in front covers it; point at the edge to show it" } else if d.dodge { "While the app in front is maximized; point at the edge to show it" } else { "" }));
            if d.autohide {
                v.push(Slider(Key::DockReveal, "Show delay"));
                v.push(Seg(Key::DockHideStyle, "Hide by", ""));
            }
            v.push(Toggle(Key::DockDots, "Show indicators for open apps", ""));
            v.push(Toggle(Key::DockLabels, "Show names on hover", ""));
            v.push(Toggle(Key::DockPreviews, "Window previews", "Hold the pointer on an open app, or scroll up on it"));
            v.push(Toggle(Key::DockBadges, "Notification badges", "Unread notifications per app"));
            v.push(Seg(Key::DockFront, "Clicking the app in front", ""));
            v.push(Seg(Key::DockMiddle, "Middle-click an app", ""));
            v.push(Head("More"));
            v.push(Toggle(Key::DockOnlyRunning, "Show only open apps", ""));
            v.push(Toggle(Key::DockRecents, "Show recent apps", "The last apps you closed stay on the dock, after the open ones"));
            if d.show_recents {
                v.push(Seg(Key::DockRecentCount, "How many", ""));
            }
            v.push(Toggle(Key::DockShowMin, "Show minimized windows", "Each minimized window gets a live thumbnail at the end of the dock"));
            v.push(Toggle(Key::DockOtherDesktops, "Windows on other desktops", "List apps open on your other virtual desktops too; a click switches there"));
            v.push(Toggle(Key::DockDownloads, "Downloads on the dock", "Your Downloads folder as a stack, before the Recycle Bin"));
            v.push(Toggle(Key::DockDimMin, "Dim minimized apps", ""));
            v.push(Toggle(Key::DockHideFs, "Hide in full-screen apps", ""));
            v.push(Toggle(Key::DockHotkey, "Keyboard shortcuts", "Ctrl + Alt + D shows or hides, + Shift moves focus to the dock"));
            v.push(Info("The Windows taskbar is off while the dock is on, and comes back when you turn the dock off.".into()));
            v.push(Button(Key::DockResetLook, "This page", "Theme, size and behaviour back to how they started", "Reset"));
            v.push(Info("Drag icons to rearrange them, or off the dock to remove them. Drop apps, files and folders on the dock to add them. Scroll down on an app to minimize it, Ctrl + scroll to resize the dock. Right-click for more.".into()));
            v
        }
        SEC_DOCK_MOTION => {
            let d = &a.store.dock;
            if !d.on {
                return vec![Head("Dock motion"), Toggle(Key::DockOn, "Show the dock", "App icons along the edge of the screen")];
            }
            let mut v = vec![Head("Motion"), Popup(Key::DockMotion, "Feel"), Slider(Key::DockSpeed, "Speed")];
            v.push(Head("Magnification"));
            v.push(Toggle(Key::DockMagnify, "Magnification", ""));
            if d.magnify {
                v.push(Seg(Key::DockMagKey, "Magnify", ""));
                v.push(Seg(Key::DockMagStyle, "Style", ""));
                if d.mag_style != 2 {
                    v.push(Slider(Key::DockMax, "Magnified size"));
                    v.push(Slider(Key::DockWave, "Wave width"));
                    v.push(Slider(Key::DockLift, "Lift"));
                }
                v.push(Slider(Key::DockMagSpeed, "Grow and settle speed"));
                v.push(Seg(Key::DockSmoothing, "Pointer smoothing", "For jittery trackpads"));
            }
            v.push(Head("Bounce"));
            v.push(Toggle(Key::DockBounceLaunch, "Animate opening apps", ""));
            v.push(Toggle(Key::DockBounceAttn, "Bounce when an app needs attention", ""));
            if d.bounce_launch || d.bounce_attention {
                v.push(Seg(Key::DockBounceStyle, "Bounce style", ""));
                if d.bounce_style != 2 {
                    v.push(Slider(Key::DockBounceHeight, "Bounce height"));
                }
                if d.bounce_launch {
                    v.push(Seg(Key::DockBounceCount, "Bounces when opening", ""));
                }
            }
            v.push(Head("Windows"));
            v.push(Toggle(Key::DockOpenZoom, "Zoom from the icon", "A window opened from the dock grows out of its icon"));
            v.push(Toggle(Key::DockGenie, "Minimize into the icon", "Windows go into their icon and come back out of it"));
            if d.genie {
                v.push(Seg(Key::DockMinEffect, "Effect", ""));
                v.push(Seg(Key::DockGenieSpeed, "Speed", ""));
            }
            v.push(Button(Key::DockResetMotion, "This page", "Back to the Apple feel", "Reset"));
            v.push(Info("With Windows' animation effects off, the dock fades instead of sliding and never bounces.".into()));
            v
        }
        SEC_DOCK_ICONS => {
            let d = &a.store.dock;
            if !d.on {
                return vec![Head("Dock icons & items"), Toggle(Key::DockOn, "Show the dock", "App icons along the edge of the screen")];
            }
            let sw = a.settings_win.as_ref();
            let packs = sw.and_then(|s| s.packs.as_ref()).map_or(0, |p| p.len());
            let mut v = vec![Head("Icon style"), Looks(0, crate::dock::icons::STYLES.len() as u16), Head("Icon pack"), Looks(1, packs as u16 + 2)];
            if sw.is_some_and(|s| s.undo_until.is_some()) {
                v.push(Button(Key::DockLookUndo, "Look changed", "Ctrl + Z also undoes it", "Undo"));
            }
            let msg = sw.map(|s| s.import_msg.clone()).unwrap_or_default();
            v.push(Info(if msg.is_empty() { "Drop a zip of icons (or a folder, or images) on Add icons. Perch matches them to your apps, light and dark; no renaming. Right-click a pack to review, open or delete it.".into() } else { msg }));
            if let Some((pack, items)) = sw.and_then(|s| s.review.as_ref()).filter(|r| !r.1.is_empty()) {
                v.push(Head("Review imported icons"));
                v.extend((0..items.len().min(200)).map(|i| ReviewItem(i as u16)));
                let man = crate::dock::icons::root_dir().map(|r| crate::dock::icons::manifest(&r.join(pack))).unwrap_or_default();
                let by = [man.author.map(|x| format!("by {x}")), man.license.map(|x| format!("licence: {x}"))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                v.push(Info(format!("{pack}{}{by}. Click an icon to give it to another app, or to stop using it.", if by.is_empty() { "" } else { " · " })));
            }
            if !d.icons.is_empty() {
                v.push(Button(Key::DockIconsReset, "Custom icons", "Right-click an icon ▸ Custom icon… to change one", "Reset all"));
            }
            v.push(Button(Key::DockThemeCopy, "Custom theme", "Save this theme as a file you can edit, then pick it under Theme", "Save a copy"));
            v.push(Head("Profiles"));
            v.push(Popup(Key::DockProfile, "Profile"));
            v.push(Button(Key::DockProfileNew, "New profile", "A copy of this one, to change separately", "Add"));
            if d.profile_names().len() > 1 {
                v.push(Button(Key::DockProfileDelete, "Delete this profile", "Its items are removed; the others stay", "Delete"));
            }
            v.push(Head("Items"));
            v.push(Button(Key::DockReset, "Dock items", "Start again from the taskbar's pinned apps", "Reset"));
            v.push(Info("Right-click an app ▸ Add to new group to keep several apps behind one icon. Calendar and Clock show today's date and the time.".into()));
            v
        }
        SEC_MENUBAR => {
            let m = &a.store.menubar;
            let mut v = vec![Head("Menu bar"), Toggle(Key::MbOn, "Menu bar", "The app in front, the clock and your status icons along the top")];
            if !m.on {
                v.push(Info("It sits under the notch, as tall as it, so the two read as one. Maximized windows start below it, as they do above the taskbar.".into()));
                return v;
            }
            v.push(Seg(Key::MbHide, "Hide automatically", if m.hide == 1 { "While a maximized window is in front" } else { "" }));
            if sys::monitors().len() > 1 {
                v.push(Seg(Key::MbDisplays, "Show on", ""));
            }
            v.push(Popup(Key::MbLook, "Appearance"));
            v.push(Head("On the bar"));
            v.push(Seg(Key::MbClock, "Clock", ""));
            v.push(Toggle(Key::MbControl, "Control Center", "Wi-Fi, Bluetooth, volume and more"));
            if a.battery.0 {
                v.push(Toggle(Key::MbBattery, "Battery", ""));
                if m.battery {
                    v.push(Toggle(Key::MbBatteryPct, "Battery percentage", ""));
                }
            }
            v.push(Toggle(Key::MbLanguage, "Keyboard language", "When you have more than one"));
            v.push(Toggle(Key::MbTray, "Background apps", "A dropdown of the apps in the notification area, with Open, Close and End task"));
            v.push(Toggle(Key::MbNotes, "Notifications", "A bell that opens your recent notifications, with a dot when there are new ones"));
            v.push(Toggle(Key::MbBluetooth, "Bluetooth", "Its own item, besides its place in the Control Center"));
            v.push(Toggle(Key::MbMusic, "Now playing", "The song and its controls, while the notch is off"));
            v.push(Toggle(Key::MbPrivacy, "Microphone and camera", "A dot while an app uses them: orange for the microphone, green for the camera"));
            v.push(Toggle(Key::MbMonitor, "System monitor", "CPU and memory use; click for Task Manager"));
            v.push(Toggle(Key::MbTaskView, "Task View", "A button next to Start for your windows and desktops"));
            v.push(Toggle(Key::MbSearch, "Search", ""));
            v.push(Info("A hidden bar comes back when you rest the pointer at the top of the screen. Scroll on the volume icon to change the volume; right-click the bar for these settings. Full-screen games and videos always have the screen to themselves.".into()));
            v
        }
        SEC_CORNERS => vec![
            Head("Hot corners"),
            Popup(Key::Corner(0), "Top left"),
            Popup(Key::Corner(1), "Top right"),
            Popup(Key::Corner(2), "Bottom left"),
            Popup(Key::Corner(3), "Bottom right"),
            Slider(Key::CornerDelay, "Wait in the corner"),
            Info("Push the pointer into a corner of the screen. Where two displays meet there is no corner. Nothing happens while you drag, or over a full-screen game or video.".into()),
        ],
        SEC_TITLEBARS => {
            let t = &a.store.titlebar;
            let mut v = vec![Head("Title bars"), Toggle(Key::TbOn, "Custom title bars", "Mac-style buttons on apps whose title bar Windows draws")];
            if !t.on {
                v.push(Info("Apps that draw their own title bar (browsers, Office, VS Code, and Windows 11's File Explorer, Notepad and Terminal) keep theirs. Nothing is added to other apps: Perch lays its bar over theirs.".into()));
                return v;
            }
            v.push(Bars);
            v.push(Head("Style"));
            v.push(Popup(Key::TbPreset, "Style"));
            v.push(Seg(Key::TbSide, "Buttons", ""));
            v.push(Popup(Key::TbShape, "Shape"));
            v.push(Popup(Key::TbSize, "Size"));
            v.push(Seg(Key::TbGlyphs, "Symbols", ""));
            v.push(Seg(Key::TbTitle, "Title", ""));
            v.push(Popup(Key::TbBar, "Bar colour"));
            v.push(Head("Behaviour"));
            v.push(Toggle(Key::TbTint, "Match the window's own title bar", "Windows 11: no other colour shows while a window is dragged fast"));
            v.push(Toggle(Key::TbSnap, "Snap layouts on the zoom button", "Windows 11: rest the pointer on it"));
            v.push(Text(Key::TbExcluded, "Leave these apps alone", "Program names, separated by commas"));
            v.push(Info("Auto keeps the style's own choice. Buttons a window lacks show greyed out. Apps running as administrator keep their own title bar.".into()));
            v
        }
        SEC_ASK => {
            let mut v = vec![
                Head("Ask"),
                Toggle(Key::AskHotkey, "Ask", "Ctrl + Alt + Space"),
                Seg(Key::AiProvider, "Default AI", ""),
                Head("API keys"),
                Text(Key::AiKey, "Gemini", ""),
                Text(Key::OpenAiKey, "ChatGPT", ""),
                Text(Key::ClaudeKey, "Claude", ""),
                Head("Options"),
                Text(Key::AiModel, "Model", ""),
                Text(Key::TranslateTo, "Translate into", ""),
            ];
            if !a.ask.key_check.is_empty() {
                v.push(Info(a.ask.key_check.clone()));
            }
            v
        }
        SEC_STARTUP => vec![
            Head("Startup"),
            Toggle(Key::Autostart, "Start with Windows", ""),
            Toggle(Key::TrayIcon, "Icon in the notification area", ""),
            Head("Data"),
            Button(Key::DataFolder, "Data folder", "", "Open"),
        ],
        _ => {
            let (status, label) = crate::setup::status_text(&crate::setup::state());
            let mut v = vec![
                Head(crate::APP_NAME),
                Info("A Dynamic Island and a dock for Windows. Everything stays on this PC.".into()),
                Head("Updates"),
                Info(status),
                Button(Key::UpdateCheck, "Updates", "", label),
                Toggle(Key::AutoUpdate, "Check for updates automatically", "Once a day. Nothing installs until you say so"),
            ];
            if crate::setup::Target::user().is_some_and(|t| crate::setup::installed_version(&t).is_some()) {
                v.push(Head("Installation"));
                v.push(Button(Key::Uninstall, "Uninstall Perch", "Removes it from this PC; you choose whether your data goes too", "Uninstall"));
            } else if crate::setup::can_install() {
                v.push(Head("Installation"));
                v.push(Button(Key::Install, "Install Perch", "Adds it to the Start menu and Settings → Apps. Your data stays", "Install"));
            }
            v
        }
    }
}

fn phone_rows(a: &App) -> Vec<Row> {
    use Row::*;
    let s = &a.store.settings;
    let mut v = vec![Head("Phone browser"), Toggle(Key::Share, "Share with your phone", "Scan the QR under Shelf → Phone")];
    if a.share_url.is_some() {
        v.push(Button(Key::ShareShortcuts, "iPhone Shortcuts", "", "Copy setup"));
    }
    v.push(Button(Key::ShareReset, "Paired phones", "", "Reset"));
    if s.share && a.share_url.is_none() {
        v.push(Info("Couldn't start: no network, or ports 47800–47809 are busy.".into()));
    }
    v.push(Head("Quick Share"));
    v.push(Toggle(Key::QsEnabled, "Quick Share", "Android share sheet, same Wi-Fi"));
    v.push(Toggle(Key::QsVisible, "Visible to nearby phones", ""));
    v.push(Toggle(Key::QsPublic, "Also on public networks", ""));
    v.push(Button(Key::QsSendTo, "Send to menu in Explorer", "", if crate::sys::send_to_installed() { "Remove" } else { "Add" }));
    if s.qs_enabled && s.qs_visible && crate::quickshare::hidden_by_public() {
        v.push(Info("Hidden on this network because Windows marks it Public.".into()));
    }
    v.push(Head("LocalSend"));
    v.push(Toggle(Key::LsEnabled, "LocalSend", ""));
    if s.ls_enabled && !s.ls_trusted.is_empty() {
        v.push(Button(Key::LsForget, "Trusted phones", "", "Forget"));
    }
    v.push(Head("Android link"));
    v.push(Toggle(Key::KdeEnabled, "Android link", "Perch Companion or KDE Connect"));
    v.push(Button(Key::KdePairQr, "Pair a phone", "", "Show QR"));
    v.push(Toggle(Key::PhoneScreens, "Send screenshots to the phone", ""));
    v.push(Toggle(Key::PhoneClipPeek, "Show clipboard syncs", ""));
    v.push(Button(Key::KdeAlwaysOn, "Always-on clipboard", "", "Enable"));
    if s.kde_enabled && !s.kde_paired.is_empty() {
        v.push(Button(Key::KdeForget, "Paired phones", "", "Unpair all"));
    }
    v.push(Head("iPhone"));
    if s.smb_on {
        v.push(Button(Key::SmbCopy, "Folder password", "", "Copy"));
        v.push(Button(Key::SmbRemove, "iPhone folder", "", "Remove"));
        let ip = crate::share::lan_ip().map_or_else(|| "this-pc".to_string(), |i| i.to_string());
        v.push(Info(format!("In Files on the iPhone: Connect to Server → smb://{ip} · name {}", crate::smb::USER)));
    } else {
        v.push(Button(Key::SmbSetup, "iPhone folder", "Connect from the Files app", "Set up"));
    }
    v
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
        k if dock_key(k) && k != Key::DockOn && !a.store.dock.on => Some("Turn on the dock to use this"),
        Key::DockMax if !a.store.dock.magnify => Some("Turn on Magnification to use this"),
        Key::DockAlong | Key::DockGap if crate::dock::theme::resolve(&a.store.dock.theme).full_width => Some("This theme runs the whole length of the edge"),
        Key::DockDisplay if a.store.dock.mode != 0 => Some("Choose One under Displays to pick the display"),
        Key::DockReveal | Key::DockHideStyle if !a.store.dock.autohide => Some("Turn on Hide automatically to use this"),
        Key::DockGenie | Key::DockGenieSpeed | Key::DockOpenZoom | Key::DockMinEffect if !a.anim_ok || a.store.dock.motion == 4 => Some("Needs animations: Windows' animation effects on, and a Feel other than Instant"),
        Key::DockMagKey | Key::DockMagStyle | Key::DockWave | Key::DockLift | Key::DockMagSpeed | Key::DockSmoothing if !a.store.dock.magnify => Some("Turn on Magnification to use this"),
        Key::TbTint | Key::TbSnap if !crate::titlebar::win11() => Some("Needs Windows 11"),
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
        Key::UpdateCheck | Key::AutoUpdate => "update upgrade new version download latest",
        Key::Uninstall | Key::Install => "install uninstall remove delete installation start menu",
        Key::AiKey | Key::OpenAiKey | Key::ClaudeKey | Key::AiProvider | Key::AiModel => "ai gemini chatgpt claude openai anthropic api key",
        Key::IcsUrl => "google outlook icloud ical calendar link",
        Key::QsEnabled | Key::QsVisible => "android nearby share samsung",
        Key::LsEnabled => "localsend nearby",
        Key::Share => "phone qr browser",
        Key::SmbSetup => "iphone files smb",
        Key::DockOn => "dock taskbar launcher mac macos apps bar",
        Key::DockMagnify | Key::DockMax => "zoom magnify grow hover",
        Key::DockMode | Key::DockDisplay => "monitor screen multiple follow",
        Key::DockTheme => "theme style look preset minimal pill taskbar graphite wallpaper mono clear glass apple",
        Key::DockAutohide => "auto hide autohide dock maximized maximised dodge intellihide full window cover",

        Key::DockPreviews => "preview thumbnail windows hover peek",
        Key::DockBounceAttn => "attention flash bounce notify",
        Key::DockHideStyle => "hide fade slide autohide animation",
        Key::DockMagKey => "magnification magnify key modifier ctrl alt shift hold",
        Key::DockMinEffect => "minimize effect genie scale shrink",
        Key::DockOpenZoom => "open zoom launch window grow icon animation",
        Key::DockGenie | Key::DockGenieSpeed => "genie minimize minimise restore window animation effect suck lamp magic",
        Key::DockRecentCount => "recent apps how many count number",
        Key::DockRecents => "recent apps closed recently used history",
        Key::DockShowMin => "minimized minimised windows thumbnails right section",
        Key::DockPerDisplay => "monitor display screen each own windows apps multiple",
        Key::DockOtherDesktops => "virtual desktops workspaces other all windows",
        Key::DockDownloads => "downloads folder stack files",
        Key::DockMiddle => "middle click wheel button close new window",
        Key::DockMagStyle => "magnification style wave hop lens smooth zoom elastic muelle",
        Key::DockSmoothing => "pointer smoothing trackpad jitter mouse",
        Key::DockBounceCount | Key::DockBounceStyle | Key::DockBounceHeight => "bounce launch opening animation glow",
        Key::DockMotion => "motion feel animation speed snappy playful calm instant apple",
        Key::DockSpeed | Key::DockMagSpeed => "speed animation fast slow",
        Key::DockWave => "wave width radius magnification",
        Key::DockLift => "lift raise magnification",
        Key::DockPack | Key::DockIconsReset => "icon pack icons custom image import zip macos theme gallery",
        Key::DockStyle | Key::DockLookUndo => "icon style clear glass mono tinted graphite pastel look",
        Key::DockProfile | Key::DockProfileNew | Key::DockProfileDelete => "profile work personal items set switch",
        Key::DockAlong => "position offset move left right top bottom centre center start end slide",
        Key::DockIcon => "icon size big small large tiny scale",
        Key::DockSpacing => "space spacing gap between icons apart padding tight loose",
        Key::DockGap => "distance margin gap edge inset spacing float",
        Key::DockEdge => "position left right bottom side vertical edge",
        Key::DockDisplaySize(_) => "dock size display monitor screen each bigger smaller",
        Key::MbOn | Key::MbHide | Key::MbDisplays | Key::MbLook => "menu bar top bar status mac macos auto hide appearance glass",
        Key::NotchOn => "notch show hide turn off on disable enable island",
        Key::MbClock | Key::MbTray | Key::MbNotes | Key::MbBluetooth | Key::MbMusic | Key::MbPrivacy | Key::MbMonitor | Key::MbTaskView | Key::MbControl | Key::MbBattery | Key::MbBatteryPct | Key::MbLanguage | Key::MbSearch => "menu bar clock date time battery percentage control center language keyboard search status",
        Key::Corner(_) | Key::CornerDelay => "hot corners corner screen edge task view desktop lock start trigger",
        Key::TbOn | Key::TbPreset => "title bar caption traffic lights window buttons close minimize maximize mac macos ubuntu gnome",
        Key::TbSide | Key::TbShape | Key::TbSize | Key::TbGlyphs => "title bar buttons left right circle pill square symbols size",
        Key::TbTitle | Key::TbBar => "title bar text centre center colour color",
        Key::TbTint => "title bar caption colour tint",
        Key::TbSnap => "snap layouts zoom maximize",
        Key::TbExcluded => "title bar exclude apps programs skip",
        _ => "",
    }
}

fn flag(a: &mut App, k: Key) -> Option<&mut bool> {
    let s = &mut a.store;
    Some(match k {
        Key::HideFs => &mut s.settings.hide_fullscreen,
        Key::ShowClock => &mut s.settings.show_clock,
        Key::Minimal => &mut s.settings.minimal,
        Key::NotchOn => &mut s.settings.notch,
        Key::MbTray => &mut s.menubar.tray,
        Key::MbNotes => &mut s.menubar.notes,
        Key::MbBluetooth => &mut s.menubar.bluetooth,
        Key::MbMusic => &mut s.menubar.music,
        Key::MbPrivacy => &mut s.menubar.privacy,
        Key::MbMonitor => &mut s.menubar.monitor,
        Key::MbTaskView => &mut s.menubar.taskview,
        Key::TrayIcon => &mut s.settings.tray_icon,
        Key::AutoUpdate => &mut s.settings.auto_update,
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
        Key::DockOn => &mut s.dock.on,
        Key::DockMagnify => &mut s.dock.magnify,
        Key::DockDots => &mut s.dock.dots,
        Key::DockLabels => &mut s.dock.labels,
        Key::DockBadges => &mut s.dock.badges,
        Key::DockOnlyRunning => &mut s.dock.only_running,
        Key::DockDimMin => &mut s.dock.dim_minimized,
        Key::DockHideFs => &mut s.dock.hide_fullscreen,
        Key::DockBounceLaunch => &mut s.dock.bounce_launch,
        Key::DockHotkey => &mut s.dock.hotkey,
        Key::DockPreviews => &mut s.dock.previews,
        Key::DockBounceAttn => &mut s.dock.bounce_attention,
        Key::DockGenie => &mut s.dock.genie,
        Key::DockOpenZoom => &mut s.dock.open_zoom,
        Key::DockRecents => &mut s.dock.show_recents,
        Key::DockShowMin => &mut s.dock.show_minimized,
        Key::DockPerDisplay => &mut s.dock.per_display,
        Key::DockOtherDesktops => &mut s.dock.show_other_desktops,
        Key::DockDownloads => &mut s.dock.show_downloads,
        Key::TbOn => &mut s.titlebar.on,
        Key::MbOn => &mut s.menubar.on,
        Key::MbControl => &mut s.menubar.control,
        Key::MbBattery => &mut s.menubar.battery,
        Key::MbBatteryPct => &mut s.menubar.battery_pct,
        Key::MbLanguage => &mut s.menubar.language,
        Key::MbSearch => &mut s.menubar.search,
        Key::TbTint => &mut s.titlebar.tint,
        Key::TbSnap => &mut s.titlebar.snap,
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
        Key::DockEdge => vec!["Bottom", "Left", "Right"],
        Key::DockGlass => vec!["Light", "Dark", "Solid"],
        Key::DockFront => vec!["Minimize", "Nothing", "Next window"],
        Key::DockMode => vec!["One", "Follow active", "All"],
        Key::DockHideStyle => vec!["Sliding", "Fading"],
        Key::DockAutohide => vec!["Never", "When maximized", "When covered", "Always"],
        Key::DockGenieSpeed => vec!["Normal", "Fast", "Faster"],
        Key::DockMiddle => vec!["New window", "Close"],
        Key::DockMagStyle => vec!["Smooth", "Wave", "Hop", "Lens", "Elastic"],
        Key::DockSmoothing => vec!["Off", "Light", "Medium"],
        Key::DockBounceCount => vec!["Until open", "Once", "3 times"],
        Key::DockBounceStyle => vec!["Hop", "Fading hop", "Glow"],
        Key::DockMagKey => vec!["Always", "With Ctrl", "With Alt", "With Shift"],
        Key::DockMinEffect => vec!["Genie", "Scale"],
        Key::DockRecentCount => vec!["1", "3", "5", "8"],
        Key::MbHide => vec!["Never", "Smart", "Always"],
        Key::MbDisplays => vec!["Notch display", "Every display"],
        Key::MbClock => vec!["Time", "Day & time", "Date & time"],
        Key::TbSide => vec!["Auto", "Left", "Right"],
        Key::TbGlyphs => vec!["Auto", "On hover", "Always", "Never"],
        Key::TbTitle => vec!["Auto", "Left", "Centre", "Hidden"],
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
        Key::DockEdge => a.store.dock.edge.min(2) as usize,
        Key::DockGlass => a.store.dock.glass.min(2) as usize,
        Key::DockFront => a.store.dock.front_click.min(2) as usize,
        Key::DockMode => a.store.dock.mode.min(2) as usize,
        Key::DockHideStyle => a.store.dock.hide_style.min(1) as usize,
        Key::DockAutohide => if a.store.dock.autohide { 3 } else if a.store.dock.dodge && a.store.dock.smart_hide { 2 } else if a.store.dock.dodge { 1 } else { 0 },
        Key::DockGenieSpeed => a.store.dock.genie_speed.min(2) as usize,
        Key::DockMiddle => a.store.dock.middle_click.min(1) as usize,
        Key::DockMagStyle => a.store.dock.mag_style.min(4) as usize,
        Key::DockSmoothing => a.store.dock.smoothing.min(2) as usize,
        Key::DockBounceCount => match a.store.dock.bounce_count {
            0 => 0,
            1 => 1,
            _ => 2,
        },
        Key::DockBounceStyle => a.store.dock.bounce_style.min(2) as usize,
        Key::DockMagKey => a.store.dock.mag_key.min(3) as usize,
        Key::DockMinEffect => a.store.dock.min_effect.min(1) as usize,
        Key::DockRecentCount => crate::dock::RECENT_COUNTS.iter().position(|n| *n >= a.store.dock.recents).unwrap_or(1),
        Key::MbHide => a.store.menubar.hide.min(2) as usize,
        Key::MbDisplays => a.store.menubar.displays.min(1) as usize,
        Key::MbClock => a.store.menubar.clock.min(2) as usize,
        Key::TbSide => a.store.titlebar.side.min(2) as usize,
        Key::TbGlyphs => a.store.titlebar.glyphs.min(3) as usize,
        Key::TbTitle => a.store.titlebar.title.min(3) as usize,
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
        Key::DockEdge => a.store.dock.edge = i.min(2),
        Key::DockGlass => a.store.dock.glass = i.min(2),
        Key::DockFront => a.store.dock.front_click = i.min(2),
        Key::DockMode => a.store.dock.mode = i.min(2),
        Key::DockHideStyle => a.store.dock.hide_style = i.min(1),
        Key::DockAutohide => (a.store.dock.autohide, a.store.dock.dodge, a.store.dock.smart_hide) = (i >= 3, i == 1 || i == 2, i == 2),
        Key::DockGenieSpeed => a.store.dock.genie_speed = i.min(2),
        Key::DockMiddle => a.store.dock.middle_click = i.min(1),
        Key::DockMagStyle => a.store.dock.mag_style = i.min(4),
        Key::DockSmoothing => a.store.dock.smoothing = i.min(2),
        Key::DockBounceCount => a.store.dock.bounce_count = [0, 1, 3][i.min(2) as usize],
        Key::DockBounceStyle => a.store.dock.bounce_style = i.min(2),
        Key::DockMagKey => a.store.dock.mag_key = i.min(3),
        Key::DockMinEffect => a.store.dock.min_effect = i.min(1),
        Key::DockRecentCount => a.store.dock.recents = crate::dock::RECENT_COUNTS[(i as usize).min(crate::dock::RECENT_COUNTS.len() - 1)],
        Key::MbHide => a.store.menubar.hide = i.min(2),
        Key::MbDisplays => a.store.menubar.displays = i.min(1),
        Key::MbClock => a.store.menubar.clock = i.min(2),
        Key::TbSide => a.store.titlebar.side = i.min(2),
        Key::TbGlyphs => a.store.titlebar.glyphs = i.min(3),
        Key::TbTitle => a.store.titlebar.title = i.min(3),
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
        Key::DockTile => (16, 128, 4),
        Key::DockMax => (16, 256, 4),
        Key::DockReveal => (0, 2000, 50),
        Key::CornerDelay => (0, 1000, 50),
        Key::DockDisplaySize(_) => (50, 150, 5),
        Key::DockWave => (15, 60, 5),
        Key::DockLift => (0, 20, 1),
        Key::DockMagSpeed | Key::DockSpeed => (50, 200, 10),
        Key::DockBounceHeight => (20, 120, 5),
        Key::DockAlong => (0, 100, 1),
        Key::DockGap => (0, 40, 1),
        Key::DockSpacing => (0, 32, 1),
        Key::DockIcon => (16, 128, 1),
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
        Key::DockTile => s.dock.tile.round() as u32,
        Key::DockMax => s.dock.max.round() as u32,
        Key::DockReveal => s.dock.reveal_ms,
        Key::CornerDelay => s.corners.delay_ms as u32,
        Key::DockDisplaySize(i) => display_key(i).map_or(100, |id| (crate::dock::display_size(&s.dock, &id) * 100.0).round() as u32),
        Key::DockWave => (s.dock.wave * 10.0).round() as u32,
        Key::DockLift => (s.dock.mag_lift * 100.0).round() as u32,
        Key::DockMagSpeed => (s.dock.mag_speed * 100.0).round() as u32,
        Key::DockSpeed => (s.dock.motion_speed * 100.0).round() as u32,
        Key::DockBounceHeight => (s.dock.bounce_height * 100.0).round() as u32,
        Key::DockAlong => (s.dock.along * 100.0).round() as u32,
        Key::DockGap => s.dock.gap.round() as u32,
        Key::DockSpacing => s.dock.spacing.round() as u32,
        Key::DockIcon => s.dock.icon_px().round() as u32,
        _ => 0,
    }
}

/// Display #i's device name (`sys::monitors` order).
fn display_key(i: u8) -> Option<String> {
    sys::monitors().get(i as usize).map(|m| crate::dock::display_id(*m)).filter(|id| !id.is_empty())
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
        Key::DockTile => s.dock.set_tile(v as f32),
        Key::DockIcon => s.dock.set_icon(v as f32),
        Key::DockMax => s.dock.max = (v as f32).max(s.dock.tile),
        Key::DockReveal => s.dock.reveal_ms = v,
        Key::CornerDelay => s.corners.delay_ms = v as u16,
        Key::DockDisplaySize(i) => {
            if let Some(id) = display_key(i) {
                s.dock.display_sizes.retain(|(d, _)| *d != id);
                if v != 100 {
                    s.dock.display_sizes.push((id, v as u16));
                }
            }
        }
        Key::DockWave => s.dock.wave = v as f32 / 10.0,
        Key::DockLift => s.dock.mag_lift = v as f32 / 100.0,
        Key::DockMagSpeed => s.dock.mag_speed = v as f32 / 100.0,
        Key::DockSpeed => s.dock.motion_speed = v as f32 / 100.0,
        Key::DockBounceHeight => s.dock.bounce_height = v as f32 / 100.0,
        // Snaps to the centre near it, like the Mac's Dock position.
        Key::DockAlong => s.dock.along = if v.abs_diff(50) <= 2 { 0.5 } else { v as f32 / 100.0 },
        Key::DockGap => s.dock.gap = v as f32,
        Key::DockSpacing => s.dock.spacing = v as f32,
        _ => {}
    }
}

fn slider_text(k: Key, v: u32) -> String {
    match k {
        Key::HoverDelay | Key::DockReveal | Key::CornerDelay if v == 0 => "Instant".into(),
        Key::DockReveal | Key::CornerDelay => format!("{v} ms"),
        Key::DockDisplaySize(_) if v == 100 => "As set".into(),
        Key::DockDisplaySize(_) => format!("{v} %"),
        Key::DockSpacing if v == 0 => "Standard".into(),
        Key::DockSpacing => format!("+{v} px"),
        Key::DockTile | Key::DockMax | Key::DockGap | Key::DockIcon => format!("{v} px"),
        Key::DockAlong => match v {
            0 => "Start".into(),
            50 => "Centre".into(),
            100 => "End".into(),
            v if v < 50 => format!("{} % toward the start", (50 - v) * 2),
            v => format!("{} % toward the end", (v - 50) * 2),
        },
        Key::DockWave => format!("{:.1} icons", v as f32 / 10.0),
        Key::DockLift if v == 0 => "None".into(),
        Key::DockLift | Key::DockBounceHeight => format!("{v} % of an icon"),
        Key::DockMagSpeed | Key::DockSpeed => format!("{:.1}×", v as f32 / 100.0),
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
            if s.settings.display == 0 || n < 2 { "Main display".into() } else { format!("Display {}", s.settings.display + 1) }
        }
        // Pop-ups show their current choice.
        Key::DockTheme | Key::DockMotion | Key::DockPack | Key::DockProfile | Key::DockDisplay | Key::TbPreset | Key::TbShape | Key::TbSize | Key::TbBar | Key::Corner(_) => {
            let (opts, cur) = popup_opts(a, k);
            opts.get(cur).cloned().unwrap_or_default()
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
        Key::TbExcluded => s.titlebar.excluded.join(", "),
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
        Key::TbExcluded => s.titlebar.excluded = split_names(t),
        _ => return false,
    }
    true
}

/// "charmap, Paint.exe; regedit" → ["charmap", "Paint.exe", "regedit"] (at most 64, no repeats).
fn split_names(t: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for n in t.split([',', ';', '\n']).map(str::trim).filter(|n| !n.is_empty() && n.len() <= 260) {
        if !v.iter().any(|x| x.eq_ignore_ascii_case(n)) && v.len() < 64 {
            v.push(n.to_string());
        }
    }
    v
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
        SAct::Popup(k) => {
            if let Some(s) = &mut a.settings_win {
                if let Some(r) = s.hits.iter().rev().find(|h| h.1 == SAct::Popup(k)).map(|h| h.0) {
                    s.popup = Some((k, r[0], r[1] + r[3] + 4.0));
                }
            }
        }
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
        SAct::Button(Key::UpdateCheck) => match crate::setup::state() {
            crate::setup::Update::Ready(_) => crate::setup::install_update(a.hwnd.0 as isize),
            _ => crate::setup::check(a.hwnd.0 as isize),
        },
        SAct::Button(Key::Uninstall) | SAct::Button(Key::Install) => {
            let arg = if p == SAct::Button(Key::Install) { "--install" } else { "--uninstall" };
            if let Ok(me) = std::env::current_exe() {
                let _ = std::process::Command::new(me).arg(arg).spawn();
            }
        }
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
        SAct::Button(Key::DockThemeCopy) => {
            // Opens the themes folder with the new file selected-ish (Explorer shows it); the
            // copy becomes the theme so edits show as soon as the dock reloads it.
            if let Some(name) = crate::dock::theme::save_copy(&a.store.dock.theme) {
                a.store.dock.theme = name;
                crate::dock::theme::open_folder();
                a.apply_settings();
            }
        }
        SAct::Button(Key::DockLookUndo) => undo_look(a),
        SAct::Look(kind, i) => pick_look(a, kind, i),
        SAct::Review(i) => {
            let at = a.settings_win.as_ref().map(|s| s.mouse).unwrap_or_default();
            if let Some(s) = &mut a.settings_win {
                s.look_menu = Some((SAct::Review(i), at.0, at.1));
            }
        }
        SAct::Button(Key::DockIconsReset) => {
            a.store.dock.icons.clear();
            a.apply_settings();
        }
        SAct::Button(Key::DockProfileNew) => {
            a.store.dock.new_profile();
            a.apply_settings();
        }
        SAct::Button(Key::DockProfileDelete) => {
            a.store.dock.delete_profile();
            a.apply_settings();
        }
        SAct::Button(Key::DockResetLook) => {
            let d = crate::store::DockCfg::default();
            let c = &mut a.store.dock;
            (c.theme, c.glass, c.tile, c.magnify, c.max, c.edge, c.mode, c.display) = (d.theme, d.glass, d.tile, d.magnify, d.max, d.edge, d.mode, d.display);
            (c.autohide, c.dodge, c.reveal_ms, c.hide_style, c.dots, c.labels, c.previews, c.badges, c.front_click, c.middle_click) = (d.autohide, d.dodge, d.reveal_ms, d.hide_style, d.dots, d.labels, d.previews, d.badges, d.front_click, d.middle_click);
            (c.only_running, c.dim_minimized, c.hide_fullscreen, c.hotkey, c.along, c.gap, c.spacing, c.icon) = (d.only_running, d.dim_minimized, d.hide_fullscreen, d.hotkey, d.along, d.gap, d.spacing, d.icon);
            (c.smart_hide, c.show_recents, c.show_minimized) = (d.smart_hide, d.show_recents, d.show_minimized);
            a.apply_settings();
        }
        SAct::Button(Key::DockResetMotion) => {
            let d = crate::store::DockCfg::default();
            let c = &mut a.store.dock;
            (c.mag_key, c.motion, c.motion_speed, c.magnify, c.mag_style, c.max, c.wave, c.mag_lift, c.mag_speed, c.smoothing) = (d.mag_key, d.motion, d.motion_speed, d.magnify, d.mag_style, d.max.max(c.tile), d.wave, d.mag_lift, d.mag_speed, d.smoothing);
            (c.bounce_launch, c.bounce_attention, c.bounce_style, c.bounce_height, c.bounce_count) = (d.bounce_launch, d.bounce_attention, d.bounce_style, d.bounce_height, d.bounce_count);
            (c.genie, c.genie_speed, c.open_zoom, c.min_effect) = (d.genie, d.genie_speed, d.open_zoom, d.min_effect);
            a.apply_settings();
        }
        SAct::Button(Key::DockReset) => {
            a.store.dock.items.clear();
            a.store.dock.seeded = false;
            a.apply_settings();
        }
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
        if dock_key(k) {
            crate::dock::sync(a); // the dock follows the slider live
        }
        if let Some(s) = &mut a.settings_win {
            s.dirty = true;
        }
    }
}

fn dock_key(k: Key) -> bool {
    matches!(
        k,
        Key::DockOn | Key::DockEdge | Key::DockDisplay | Key::DockMode | Key::DockTheme | Key::DockTile | Key::DockMagnify | Key::DockMax | Key::DockGlass | Key::DockDots | Key::DockLabels | Key::DockBadges | Key::DockOnlyRunning | Key::DockDimMin | Key::DockAutohide | Key::DockReveal | Key::DockHideFs | Key::DockBounceLaunch | Key::DockFront | Key::DockHotkey | Key::DockReset | Key::DockThemeCopy
            | Key::DockPreviews | Key::DockBounceAttn | Key::DockHideStyle | Key::DockMiddle | Key::DockMagStyle | Key::DockSmoothing | Key::DockBounceCount | Key::DockBounceStyle | Key::DockMotion | Key::DockPack | Key::DockProfile | Key::DockWave | Key::DockLift | Key::DockMagSpeed | Key::DockSpeed | Key::DockBounceHeight | Key::DockIconsReset | Key::DockProfileNew | Key::DockProfileDelete | Key::DockResetLook | Key::DockResetMotion | Key::DockAlong | Key::DockGap | Key::DockSpacing | Key::DockIcon | Key::DockGenie | Key::DockGenieSpeed | Key::DockOpenZoom | Key::DockMagKey | Key::DockMinEffect | Key::DockRecents | Key::DockRecentCount | Key::DockShowMin | Key::DockPerDisplay | Key::DockOtherDesktops | Key::DockDownloads | Key::DockDisplaySize(_)
    )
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
        WM_RBUTTONUP => {
            if let Some(act @ SAct::Look(1, i)) = hit(s, x, y) {
                if i >= 1 && (i as usize) <= s.packs.as_ref().map_or(0, |p| p.len()) {
                    s.look_menu = Some((act, x, y));
                }
            }
        }
        WM_SET_DROP => {
            let (files, _, _) = *unsafe { sys::take::<(Vec<String>, i32, i32)>(lp) };
            s.drop_hover = false;
            s.dirty = true;
            if s.page == SEC_DOCK_ICONS && a.store.dock.on {
                start_import(a, files.into_iter().map(std::path::PathBuf::from).collect());
            }
        }
        WM_SET_DROP_HOVER => {
            let on = wp.0 == 1 && s.page == SEC_DOCK_ICONS;
            if on != s.drop_hover {
                s.drop_hover = on;
                s.dirty = true;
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
            if ctrl && vk == VK_Z && s.edit.is_none() && s.query.is_empty() && s.page == SEC_DOCK_ICONS {
                undo_look(a);
                return Some(LRESULT(0));
            }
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
            || s.undo_until.is_some_and(|t| Instant::now() >= t)
            || (s.packs.is_none() && s.page == SEC_DOCK_ICONS)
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
    if a.settings_win.as_ref().is_some_and(|s| s.packs.is_none() && s.page == SEC_DOCK_ICONS) {
        let packs = read_packs();
        if let Some(s) = a.settings_win.as_mut() {
            s.packs = Some(packs);
        }
    }
    let Some(s) = a.settings_win.as_mut() else { return };
    if s.undo_until.is_some_and(|t| Instant::now() >= t) {
        s.undo_until = None;
    }
    // The real client size and DPI, every frame: a WM_SIZE that arrived while the app was busy
    // (and fell through to DefWindowProc) must not leave the layout for the old size.
    unsafe {
        let mut rc = RECT::default();
        if GetClientRect(s.hwnd, &mut rc).is_ok() && rc.right > 0 && rc.bottom > 0 {
            let scale = GetDpiForWindow(s.hwnd).max(96) as f32 / 96.0;
            let (w, h) = (rc.right as f32 / scale, rc.bottom as f32 / scale);
            if (w - s.w).abs() > 0.5 || (h - s.h).abs() > 0.5 || scale != s.scale {
                (s.w, s.h, s.scale) = (w, h, scale);
                let _ = s.gfx.resize(rc.right as u32, rc.bottom as u32);
            }
        }
    }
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
        if out.lost {
            // The surface wouldn't draw. Once: try again next frame (often transient). Twice in a
            // row (GPU reset, sleep, secure desktop): rebuild the whole window on the same page,
            // which brings a fresh composition target, instead of leaving it blank.
            if !std::mem::replace(&mut s.retried, true) {
                s.dirty = true;
                return;
            }
            // At most one rebuild every few seconds: no window churn if the GPU stays away.
            thread_local!(static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });
            if LAST.get().is_some_and(|t| t.elapsed().as_secs() < 5) {
                return;
            }
            LAST.set(Some(Instant::now()));
            let (hwnd, page) = (s.hwnd, s.page);
            a.settings_win = None;
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            crate::defer(crate::Deferred::OpenSettingsAt(page));
            crate::sys::post_raw(WM_NULL, 0, 0); // runs the deferred open now
            return;
        }
        s.retried = false;
        s.hits = hits;
        let want: Vec<(u64, String)> = out.want.into_iter().filter(|(k, _)| a.icon_req.insert(*k)).collect();
        crate::sys::spawn_icons(want, crate::dock::icon_px() as i32);
        let Some(s) = a.settings_win.as_mut() else { return };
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

// ---------------- icon looks ----------------

/// The window's drop target: dropped files (Box<(Vec<String>, x, y)>), and drag hover (wp 1 / 0).
const WM_SET_DROP: u32 = WM_APP + 46;
const WM_SET_DROP_HOVER: u32 = WM_SET_DROP + 1;
/// Gallery cards: narrowest width, height, gap.
const LOOK_W: f32 = 150.0;
const LOOK_H: f32 = 136.0;
const LOOK_GAP: f32 = 12.0;
const STYLE_NOTES: [&str; 5] = ["As drawn", "Frosted glass", "One accent tint", "Muted grey", "Soft colours"];

struct PackInfo {
    name: String,
    pack: crate::dock::icons::Pack,
    /// Imported images still to check.
    review: usize,
}

fn read_packs() -> Vec<PackInfo> {
    let root = crate::dock::icons::root_dir();
    crate::dock::icons::names()
        .into_iter()
        .filter_map(|name| {
            let pack = crate::dock::icons::load(&name)?;
            let review = root.as_ref().map_or(0, |r| crate::dock::import::review(r, &name).len());
            Some(PackInfo { name, pack, review })
        })
        .collect()
}

/// Columns and card width for a content column `cw` wide.
fn look_grid(cw: f32) -> (usize, f32) {
    let cols = ((cw + LOOK_GAP) / (LOOK_W + LOOK_GAP)).floor().max(1.0) as usize;
    (cols, (cw - (cols - 1) as f32 * LOOK_GAP) / cols as f32)
}

/// One gallery card: the first six dock apps drawn in that look, its name, coverage, and a check
/// on the one in use. The card after the last pack is the drop zone.
#[allow(clippy::too_many_arguments)]
fn look_card(a: &App, s: &SettingsWin, g: &Gfx, p: &Pal, (kind, i): (u8, u16), r: [f32; 4], h: f32, pressed: bool, want: &mut Vec<(u64, String)>) {
    use crate::dock::{icons, Slot, SlotKind};
    let cfg = &a.store.dock;
    let packs = s.packs.as_deref().unwrap_or(&[]);
    let k = if pressed { 0.97 } else { 1.0 };
    let (x, y, w, hh) = (r[0] + r[2] * (1.0 - k) / 2.0, r[1] + r[3] * (1.0 - k) / 2.0, r[2] * k, r[3] * k);
    if kind == 1 && i as usize == packs.len() + 1 {
        let hot = h.max(if s.drop_hover { 1.0 } else { 0.0 });
        g.fill_rrect(x, y, w, hh, 12.0, mix(p.card, p.ctl_sel, 0.25 + 0.5 * hot));
        g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, hh - 1.0, 11.5, 1.0 + hot, mix(p.card_line, p.accent, hot));
        let (t, sub) = if s.importing {
            ("Importing…", "Matching icons to your apps")
        } else if s.drop_hover {
            ("Drop to import", "A zip, a folder or images")
        } else {
            ("Add icons", "Drop a zip here, or click")
        };
        g.icon(if s.importing { ic::DOWNLOAD } else { ic::ADD }, x + w / 2.0, y + 50.0, 20.0, mix(p.sub, p.accent, hot));
        g.text(t, x + 8.0, y + 78.0, w - 16.0, 20.0, 13.5, SEMIBOLD, Align::Center, p.text);
        g.text(sub, x + 8.0, y + 98.0, w - 16.0, 18.0, 11.5, REGULAR, Align::Center, p.sub);
        return;
    }
    let slots: Vec<&Slot> = a.dock.as_ref().and_then(|ds| ds.wins.first()).map(|d| d.slots.iter().filter(|s| s.kind == SlotKind::App && !s.leaving && s.app.is_some()).collect()).unwrap_or_default();
    let dark = crate::quick::dark_mode();
    let cur_pack = packs.iter().find(|pi| pi.name == cfg.icon_pack);
    let (name, sub, chosen, pack, style): (&str, String, bool, Option<&PackInfo>, u8) = match (kind, i) {
        (0, _) => (icons::STYLES[i as usize], STYLE_NOTES[i as usize].to_string(), cfg.icon_style == i as u8, cur_pack, i as u8),
        (_, 0) => ("Windows icons", "The apps' own icons".into(), cur_pack.is_none(), None, cfg.icon_style),
        _ => {
            let pi = &packs[i as usize - 1];
            let n = slots.iter().filter(|sl| pi.pack.find(sl.app.as_deref().unwrap_or(""), &sl.name, dark).is_some()).count();
            let mut sub = if slots.is_empty() { "Icon pack".to_string() } else { format!("{n} of {} apps", slots.len()) };
            if pi.review > 0 {
                sub.push_str(&format!(" · {} to review", pi.review));
            }
            (pi.name.as_str(), sub, cur_pack.is_some_and(|c| c.name == pi.name), Some(pi), cfg.icon_style)
        }
    };
    g.fill_rrect(x, y, w, hh, 12.0, mix(p.card, p.ctl_sel, 0.4 * h));
    g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, hh - 1.0, 11.5, if chosen { 2.0 } else { 1.0 }, if chosen { p.accent } else { p.card_line });
    // A plate like the dock's, with up to six apps in a 3 × 2 grid.
    let (px, py, pw, ph) = (x + 8.0, y + 8.0, w - 16.0, 78.0);
    g.fill_rrect(px, py, pw, ph, 9.0, if p.light { hex(0xDDE2EA, 1.0) } else { hex(0x1C2029, 1.0) });
    let (sz, gap) = (28.0, 10.0);
    let (gx, gy) = (px + (pw - 3.0 * sz - 2.0 * gap) / 2.0, py + (ph - 2.0 * sz - gap) / 2.0);
    if slots.is_empty() {
        g.text("No apps on the dock", px, py, pw, ph, 11.5, REGULAR, Align::Center, p.faint);
    }
    for (j, sl) in slots.iter().take(6).enumerate() {
        let q = [gx + (j % 3) as f32 * (sz + gap), gy + (j / 3) as f32 * (sz + gap), sz, sz];
        let (src, custom) = if kind == 0 {
            (sl.icon_src().to_string(), !sl.art.is_empty())
        } else {
            match pack.and_then(|pi| pi.pack.find(sl.app.as_deref().unwrap_or(""), &sl.name, dark)) {
                Some(f) => (f.to_string_lossy().to_string(), true),
                None => (sl.icon.clone(), false),
            }
        };
        if src.is_empty() {
            continue;
        }
        let key = crate::dock::icon_key(&src);
        match a.thumbs.get(&key) {
            Some(img) => crate::ui::dock::art(g, img, key, custom, style, q, 1.0),
            None => {
                g.fill_rrect(q[0], q[1], sz, sz, 7.0, hex(0xFFFFFF, 0.14));
                want.push((key, src));
            }
        }
    }
    if chosen {
        g.circle(px + pw - 12.0, py + 12.0, 9.0, p.accent);
        g.icon(ic::CHECK, px + pw - 12.0, py + 12.0, 9.0, WHITE);
    }
    g.text(name, x + 12.0, y + 92.0, w - 24.0, 20.0, 13.5, SEMIBOLD, Align::Left, p.text);
    g.text(&sub, x + 12.0, y + 111.0, w - 24.0, 18.0, 11.5, REGULAR, Align::Left, p.sub);
}

/// A gallery card was clicked: use that style or pack (or, for the drop zone, pick files).
fn pick_look(a: &mut App, kind: u8, i: u16) {
    let packs: Vec<String> = a.settings_win.as_ref().and_then(|s| s.packs.as_ref()).map(|p| p.iter().map(|pi| pi.name.clone()).collect()).unwrap_or_default();
    let (pack, style) = match (kind, i as usize) {
        (0, st) => (a.store.dock.icon_pack.clone(), st as u8),
        (_, 0) => (String::new(), a.store.dock.icon_style),
        (_, n) if n <= packs.len() => (packs[n - 1].clone(), a.store.dock.icon_style),
        _ => {
            if let Some(s) = &mut a.settings_win {
                s.pick = !s.importing;
            }
            return;
        }
    };
    if a.store.dock.apply_look(&pack, style) {
        look_changed(a);
    }
}

fn undo_look(a: &mut App) {
    if a.store.dock.undo_look() {
        look_changed(a);
    }
}

/// Save, redraw the dock in the new look, and offer Undo for 10 s while there's one to undo.
fn look_changed(a: &mut App) {
    a.store.save();
    crate::dock::relook(a);
    let more = !a.store.dock.look_undo.is_empty();
    if let Some(s) = &mut a.settings_win {
        s.undo_until = more.then(|| Instant::now() + std::time::Duration::from_secs(10));
        s.dirty = true;
    }
}

fn start_import(a: &mut App, paths: Vec<std::path::PathBuf>) {
    if paths.is_empty() || a.settings_win.as_ref().is_none_or(|s| s.importing) {
        return;
    }
    crate::dock::import::spawn(paths, crate::dock::app_refs(a));
    if let Some(s) = &mut a.settings_win {
        s.importing = true;
        s.import_msg = "Importing icons…".into();
        s.dirty = true;
    }
}

fn load_review(pack: &str) -> Option<(String, Vec<crate::dock::icons::Review>)> {
    let root = crate::dock::icons::root_dir()?;
    Some((pack.to_string(), crate::dock::import::review(&root, pack)))
}

/// An import finished (`sys::WM_APP_ICONPACK`): use the new pack, and list what to check.
pub fn import_done(a: &mut App, r: Result<crate::dock::import::Report, String>) {
    let msg = match &r {
        Ok(rep) => {
            let mut m = format!("Imported “{}”: {} icon{} matched to your apps", rep.pack, rep.auto + rep.check, if rep.auto + rep.check == 1 { "" } else { "s" });
            if rep.check > 0 {
                m.push_str(&format!(", {} to check", rep.check));
            }
            if rep.unmatched > 0 {
                m.push_str(&format!(", {} not matched (kept for review)", rep.unmatched));
            }
            m + ". Undo goes back to the previous look."
        }
        Err(e) => format!("Couldn't import those icons. {e}"),
    };
    if let Ok(rep) = &r {
        if a.store.dock.apply_look(&rep.pack, a.store.dock.icon_style) {
            look_changed(a);
        }
    }
    if let Some(s) = &mut a.settings_win {
        s.importing = false;
        s.import_msg = msg;
        s.packs = None;
        if let Ok(rep) = &r {
            if rep.check + rep.unmatched > 0 {
                s.review = load_review(&rep.pack);
            }
        }
        s.dirty = true;
    }
}

/// Move a pack to the Recycle Bin (going back to Windows icons if it was in use).
fn delete_pack(a: &mut App, name: &str) {
    let Some(dir) = crate::dock::icons::root_dir().map(|r| r.join(name)) else { return };
    if name.is_empty() || name.contains(['\\', '/']) || name.contains("..") || !dir.is_dir() {
        return;
    }
    if a.store.dock.icon_pack == name && a.store.dock.apply_look("", a.store.dock.icon_style) {
        look_changed(a);
    }
    sys::recycle(&dir.to_string_lossy());
    if let Some(s) = &mut a.settings_win {
        s.packs = None;
        if s.review.as_ref().is_some_and(|r| r.0 == name) {
            s.review = None;
        }
        s.dirty = true;
    }
}

/// A pack card's or a review row's menu. Runs outside the app borrow (its own message loop).
fn run_look_menu(hwnd: HWND) {
    use crate::dock::import::{self, AppRef};
    use crate::menu::Entry;
    let Some(Some((act, x, y, scale))) = crate::with_app_pub(|a| a.settings_win.as_mut().and_then(|s| s.look_menu.take().map(|(act, x, y)| (act, x, y, s.scale)))) else { return };
    let mut pt = POINT { x: (x * scale) as i32, y: (y * scale) as i32 };
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
    }
    match act {
        SAct::Look(_, i) if i >= 1 => {
            let Some(Some((name, review))) = crate::with_app_pub(|a| a.settings_win.as_ref().and_then(|s| s.packs.as_ref()?.get(i as usize - 1).map(|pi| (pi.name.clone(), pi.review)))) else { return };
            let e = vec![
                if review > 0 { Entry::item(1, format!("Review {review} icon{}", if review == 1 { "" } else { "s" })) } else { Entry::note("Nothing to review") },
                Entry::item(2, "Open folder"),
                Entry::Sep,
                Entry::item(3, "Move to Recycle Bin"),
            ];
            let id = crate::menu::show_at(hwnd, e, pt);
            crate::with_app_pub(|a| match id {
                1 => {
                    if let Some(s) = &mut a.settings_win {
                        s.review = load_review(&name);
                        s.dirty = true;
                    }
                }
                2 => crate::dock::icons::open_folder(&name),
                3 => delete_pack(a, &name),
                _ => {}
            });
        }
        SAct::Review(i) => {
            let Some(Some((pack, r, sugg, dock))) = crate::with_app_pub(|a| {
                let (pack, items) = a.settings_win.as_ref()?.review.clone()?;
                let r = items.get(i as usize)?.clone();
                let sugg = import::suggestions(&r.label, &crate::dock::app_refs(a), 5);
                let dock: Vec<AppRef> = crate::dock::dock_apps(a).into_iter().filter(|d| !sugg.iter().any(|s| s.id == d.id)).take(16).collect();
                Some((pack, r, sugg, dock))
            }) else { return };
            let mut e = Vec::new();
            if !sugg.is_empty() {
                e.push(Entry::note("Likely apps"));
                e.extend(sugg.iter().enumerate().map(|(j, ap)| Entry::check(1 + j as u32, ap.name.clone(), ap.id == r.app)));
            }
            if !dock.is_empty() {
                e.push(Entry::Sep);
                e.push(Entry::note("On the dock"));
                e.extend(dock.iter().enumerate().map(|(j, ap)| Entry::check(100 + j as u32, ap.name.clone(), ap.id == r.app)));
            }
            if !r.app.is_empty() {
                e.push(Entry::Sep);
                e.push(Entry::item(999, "Don't use this icon"));
            }
            let id = crate::menu::show_at(hwnd, e, pt);
            let app = match id {
                0 => return,
                999 => None,
                n if n >= 100 => dock.get(n as usize - 100).cloned(),
                n => sugg.get(n as usize - 1).cloned(),
            };
            if id != 999 && app.is_none() {
                return;
            }
            crate::with_app_pub(|a| {
                let Some(root) = crate::dock::icons::root_dir() else { return };
                let Some(new) = import::assign(&root, &pack, &r.file, app.as_ref()) else { return };
                // Same file names now hold other art: forget what was drawn from them.
                for f in [&r.file, &new] {
                    let k = crate::dock::icon_key(&root.join(&pack).join(f).to_string_lossy());
                    a.thumbs.remove(&k);
                    a.icon_req.remove(&k);
                    crate::ui::dock::forget(k);
                }
                if a.store.dock.icon_pack == pack {
                    crate::dock::relook(a);
                }
                if let Some(s) = &mut a.settings_win {
                    s.review = load_review(&pack);
                    s.packs = None;
                    s.dirty = true;
                }
            });
        }
        _ => {}
    }
}

/// The drop zone was clicked: the Open dialog for icon packs (modal, outside the app borrow).
fn run_pick(hwnd: HWND) {
    if !crate::with_app_pub(|a| a.settings_win.as_mut().is_some_and(|s| std::mem::take(&mut s.pick))).unwrap_or(false) {
        return;
    }
    let paths = sys::pick_pack(hwnd);
    crate::with_app_pub(|a| start_import(a, paths));
}

// ---------------- layout ----------------

/// The content column's width for a window `w` DIPs wide (max 1000, per Windows' guidance).
/// Cards grow with the window up to a readable width, then stay centred in the pane.
fn content_width(w: f32) -> f32 {
    (w - SIDE - 72.0).clamp(300.0, 820.0)
}

fn content_x(w: f32) -> f32 {
    SIDE + ((w - SIDE - content_width(w)) / 2.0).max(36.0)
}

fn row_height(g: &Gfx, r: &Row, cw: f32) -> f32 {
    match r {
        Row::Head(_) => 38.0,
        Row::Info(t) => g.text_wrapped(t, 0.0, 0.0, cw - 8.0, 12.5, REGULAR, WHITE, false) + 14.0,
        Row::Preview => 184.0,
        Row::Slider(..) => 64.0,
        Row::Popup(..) => 44.0,
        Row::Toggle(_, _, s) | Row::Step(_, _, s) | Row::Button(_, _, s, _) | Row::Search(_, _, s) | Row::Text(_, _, s) | Row::Seg(_, _, s) => {
            if s.is_empty() {
                44.0
            } else {
                56.0
            }
        }
        Row::Module(_) => 56.0,
        Row::Looks(_, n) => {
            let (cols, _) = look_grid(cw);
            let rows = (*n as usize).div_ceil(cols).max(1) as f32;
            rows * LOOK_H + (rows - 1.0) * LOOK_GAP
        }
        Row::ReviewItem(_) => 56.0,
        Row::Bars => BARS_H,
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
        if matches!(r, Row::Preview | Row::Looks(..) | Row::Bars) {
            y += 12.0;
        }
    }
    (ys, cards, y)
}

// ---------------- drawing ----------------

struct Drawn {
    /// Icons the gallery wants loaded (thumbnail key, source).
    want: Vec<(u64, String)>,
    toggles: Vec<(Key, bool)>,
    segs: Vec<(Key, usize)>,
    content_h: f32,
    results: usize,
    /// The surface couldn't be drawn (GPU reset, secure desktop, sleep): remake it.
    lost: bool,
}

/// A macOS-style switch (38 × 22) at its left edge `x`, centred on `cy`: accent track when on,
/// a white knob with a soft shadow that stretches while pressed.
#[allow(clippy::too_many_arguments)]
fn switch(g: &Gfx, p: &Pal, x: f32, cy: f32, kv: f32, hv: f32, pressed: bool, off: bool) {
    let (tw, th) = (38.0, 22.0);
    let k = kv.clamp(0.0, 1.0);
    let dim = if off { 0.4 } else { 1.0 };
    let track_off = if p.light { hex(0x000000, 0.09 + 0.03 * hv) } else { hex(0xFFFFFF, 0.14 + 0.05 * hv) };
    g.fill_rrect(x, cy - th / 2.0, tw, th, th / 2.0, alpha(mix(track_off, p.accent, k), dim));
    let kr = th / 2.0 - 2.0;
    let stretch = if pressed { 4.0 } else { 0.0 };
    let kx = x + 2.0 + (tw - 4.0 - 2.0 * kr - stretch) * kv;
    g.fill_rrect(kx, cy - kr + 0.8, kr * 2.0 + stretch, kr * 2.0, kr, alpha(hex(0x000000, 0.22), dim));
    g.fill_rrect(kx, cy - kr, kr * 2.0 + stretch, kr * 2.0, kr, alpha(WHITE, dim.max(0.75)));
}

/// The live notch preview: a desktop with the notch at the top, in the current style, opening
/// and closing with the current motion springs.
#[allow(clippy::too_many_arguments)]
const BARS_H: f32 = 168.0;

/// Three small windows wearing the chosen title bar: light in front with the pointer on its
/// buttons, dark in front, and light in the background.
fn draw_bars(a: &App, g: &Gfx, p: &Pal, x: f32, y: f32, w: f32) {
    use crate::titlebar::look::{self, Op};
    let st = crate::titlebar::style(&a.store.titlebar);
    g.fill_rrect(x, y, w, BARS_H, 12.0, if p.light { hex(0xD9DEE6, 1.0) } else { hex(0x1C2029, 1.0) });
    let samples = [(false, true, true, "Character Map"), (true, true, false, "Registry Editor"), (false, false, false, "System Properties")];
    let (bw, bh, body) = (w - 48.0, 28.0, 16.0);
    for (i, (dark, active, hover)) in samples.iter().map(|s| (s.0, s.1, s.2)).enumerate() {
        let (bx, by) = (x + 24.0, y + 14.0 + i as f32 * (bh + body + 6.0));
        let state = look::State { active, dark, in_cluster: hover, hover: hover.then_some(look::Action::Close), corner: 8.0, ..Default::default() };
        let lay = look::layout(&st, bw, bh, 1.0);
        // The window under the bar, with Windows' own caption showing where the style leaves it.
        g.fill_rrect(bx, by, bw, bh + body, 8.0, if dark { hex(0x202020, 1.0) } else { hex(0xF3F3F3, 1.0) });
        g.stroke_rrect(bx, by, bw, bh + body, 8.0, 1.0, hex(0x000000, if dark { 0.5 } else { 0.12 }));
        g.clip(bx, by, bw, bh);
        for op in look::paint(&st, &lay, &state, bw, bh) {
            match op {
                Op::Bar { r, radius, c } => g.fill_rrect(bx + r.x, by + r.y, r.w, r.h + radius, radius, c),
                Op::Button { r, radius, fill, ring, ring_w } => {
                    if fill[3] > 0.0 {
                        g.fill_rrect(bx + r.x, by + r.y, r.w, r.h, radius, fill);
                    }
                    if ring[3] > 0.0 {
                        g.stroke_rrect(bx + r.x + ring_w / 2.0, by + r.y + ring_w / 2.0, r.w - ring_w, r.h - ring_w, (radius - ring_w / 2.0).max(0.0), ring_w, ring);
                    }
                }
                Op::Line { from, to, w, c } => g.line(bx + from.0, by + from.1, bx + to.0, by + to.1, w, c),
                Op::Tri { pts, c } => {
                    if let Some(geo) = g.geometry(|sink| unsafe {
                        sink.BeginFigure(v2(bx + pts[0].0, by + pts[0].1), D2D1_FIGURE_BEGIN_FILLED);
                        sink.AddLine(v2(bx + pts[1].0, by + pts[1].1));
                        sink.AddLine(v2(bx + pts[2].0, by + pts[2].1));
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    }) {
                        g.fill_geom(&geo, c);
                    }
                }
                Op::Box { at, half, w, c } => g.stroke_rrect(bx + at.0 - half, by + at.1 - half, 2.0 * half, 2.0 * half, 0.0, w, c),
            }
        }
        let name = samples[i].3;
        if st.paints_bar() {
            let tw = g.measure(name, 12.0, SEMIBOLD);
            if let Some(tx) = lay.title_x(st.title, bw, tw) {
                let ink = state.title(&st);
                g.text(name, bx + tx, by, lay.title.w.min(tw + 4.0), bh, 12.0, SEMIBOLD, Align::Left, ink);
            }
        } else {
            g.text(name, bx + 12.0, by, bw * 0.5, bh, 12.0, REGULAR, Align::Left, if dark { WHITE } else { hex(0x1A1A1A, 1.0) });
        }
        g.unclip();
    }
}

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
        g.fill_rrect(px, top, pw, ph, r, hex(0x000000, 1.0));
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
        g.text(&format!("{} · Preview", crate::APP_NAME), px + 76.0, top + 37.0, pw - 96.0, 16.0, 11.5, MEDIUM, Align::Left, hex(0xFFFFFF, 0.6));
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
    g.stroke_rrect(x + 0.5, y + 0.5, w - 1.0, fh - 1.0, 5.5, 1.0, p.card_line);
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
    let mut out = Drawn { want: Vec::new(), toggles, segs, content_h: 0.0, results: found.len(), lost: false };
    let Some(s) = a.settings_win.as_ref() else { return out };
    let g = &s.gfx;
    if !g.begin(s.scale) {
        out.lost = true;
        return out;
    }
    let (ww, wh) = (s.w, s.h);
    let see_through = s.backdrop_ok && sys::transparency_enabled();
    // No extra tint over the backdrop: the client shows exactly the material the title bar shows.
    let p = pal(a.store.settings.settings_light, see_through);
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
        g.stroke_rrect(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 7.5, 1.0, p.card_line);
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
        // Highlights sit inset from the sidebar edge with a 2 DIP gap above and below each row.
        // Highlights: 10 DIP from the sidebar edges, 32 DIP tall with 4 DIP between rows;
        // the icon and label sit 12 DIP inside them.
        let (x0, iw, ih) = (10.0, SIDE - 20.0, SROW - 4.0);
        if !searching {
            let sy = s.side_sel.value + off + 2.0;
            g.fill_rrect(x0, sy, iw, ih, 9.0, p.sel);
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
                g.fill_rrect(x0, y + 2.0, iw, ih, 9.0, alpha(p.hover, h * 1.5));
            }
            let d = &PAGES[pg as usize];
            let cy = y + SROW / 2.0;
            g.icon_w(d.icon, x0 + 22.0, cy, 16.0, BOLD, if cur { p.text } else { mix(p.sub, p.text, 0.45 + 0.55 * h) });
            g.text(d.name, x0 + 44.0, y, iw - 54.0, SROW, 13.5, if cur { SEMIBOLD } else { REGULAR }, Align::Left, p.text);
            if y + SROW > top && y < wh {
                hit([x0, y.max(top), iw, SROW], act);
            }
        }
        g.unclip();
    }

    // ----- content pane -----
    let px0 = SIDE;
    g.fill_rrect(px0, 0.0, ww - px0 + 16.0, wh + 16.0, 10.0, p.pane);
    g.fill_rect(px0, 10.0, 1.0, wh - 10.0, alpha(p.line, 0.6));
    let cx0 = content_x(ww);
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
    let scroll = (s.scroll.value * sc).round() / sc; // whole pixels: crisp text and card edges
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
            g.fill_rrect(cx0, ry, cw, n as f32 * rh, 12.0, p.card);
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
                g.icon_w(d.icon, cx0 + 28.0, y + rh / 2.0, 16.0, BOLD, p.sub);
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
            g.fill_rrect(cx0, y, cw, *ch, 12.0, p.card);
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
                if sub.is_empty() {
                    g.text(t, cx0 + 16.0, y, cw * 0.6, rh, 13.5, REGULAR, Align::Left, dimmed(p.text));
                } else {
                    g.text(t, cx0 + 16.0, y + 9.0, cw * 0.62, 20.0, 13.5, REGULAR, Align::Left, dimmed(p.text));
                    g.text(sub, cx0 + 16.0, y + 29.0, cw * 0.62, 18.0, 12.0, REGULAR, Align::Left, dimmed(p.sub));
                }
            };
            let cy = y + rh / 2.0;
            match row {
                Row::Head(t) => g.text(t, cx0 + 2.0, y + 12.0, cw, 22.0, 14.0, SEMIBOLD, Align::Left, p.text),
                Row::Info(t) => {
                    g.text_wrapped(t, cx0 + 4.0, y + 4.0, cw - 8.0, 12.5, REGULAR, p.sub, true);
                }
                Row::Looks(kind, n) => {
                    let (cols, cwid) = look_grid(cw);
                    for i in 0..*n {
                        let (c, r) = (i as usize % cols, i as usize / cols);
                        let (x, yy) = (cx0 + c as f32 * (cwid + LOOK_GAP), y + r as f32 * (LOOK_H + LOOK_GAP));
                        if yy + LOOK_H < HEAD || yy > wh {
                            continue;
                        }
                        let act = SAct::Look(*kind, i);
                        look_card(a, s, g, &p, (*kind, i), [x, yy, cwid, LOOK_H], hov(act), pressed(act), &mut out.want);
                        hitv([x, yy, cwid, LOOK_H], act);
                    }
                }
                Row::ReviewItem(i) => {
                    let act = SAct::Review(*i);
                    let h = hov(act);
                    if h > 0.01 {
                        g.fill_rrect(cx0 + 4.0, y + 4.0, cw - 8.0, rh - 8.0, 8.0, alpha(p.hover, h * 1.5));
                    }
                    if let Some((pack, items)) = &s.review {
                        if let (Some(r), Some(root)) = (items.get(*i as usize), crate::dock::icons::root_dir()) {
                            let path = root.join(pack).join(&r.file).to_string_lossy().to_string();
                            let key = crate::dock::icon_key(&path);
                            match a.thumbs.get(&key) {
                                Some(img) => crate::ui::dock::art(g, img, key, true, 0, [cx0 + 14.0, cy - 18.0, 36.0, 36.0], 1.0),
                                None => {
                                    g.fill_rrect(cx0 + 18.0, cy - 14.0, 28.0, 28.0, 7.0, p.ctl);
                                    out.want.push((key, path));
                                }
                            }
                            let name = if r.label.is_empty() { r.from.clone() } else { r.label.split(' ').map(|w| { let mut c = w.chars(); c.next().map(|f| f.to_uppercase().chain(c).collect::<String>()).unwrap_or_default() }).collect::<Vec<_>>().join(" ") };
                            g.text(&name, cx0 + 62.0, y + 9.0, cw * 0.5, 20.0, 13.5, REGULAR, Align::Left, p.text);
                            let note = match (r.app.is_empty(), r.dark) {
                                (true, _) => "Not used: matched no app".to_string(),
                                (false, d) => format!("Best guess ({}% sure){}", r.score, if d { " · dark mode" } else { "" }),
                            };
                            g.text(&note, cx0 + 62.0, y + 29.0, cw * 0.5, 18.0, 12.0, REGULAR, Align::Left, p.sub);
                            let v = if r.app.is_empty() { "Choose an app".to_string() } else { r.app_name.clone() };
                            let (bw, bh) = ((g.measure(&v, 13.0, MEDIUM) + 44.0).clamp(140.0, cw * 0.4), 28.0);
                            let bx = right - bw;
                            g.fill_rrect(bx, cy - bh / 2.0, bw, bh, 7.0, mix(p.ctl, p.ctl_sel, 0.35 + 0.65 * h));
                            g.text(&v, bx + 12.0, cy - bh / 2.0, bw - 40.0, bh, 13.0, MEDIUM, Align::Left, if r.app.is_empty() { p.sub } else { p.text });
                            g.icon(ic::CHEVRON_UP, bx + bw - 16.0, cy - 3.5, 7.0, p.sub);
                            g.icon(ic::CHEVRON_DOWN, bx + bw - 16.0, cy + 3.5, 7.0, p.sub);
                        }
                    }
                    hitv([cx0, y, cw, rh], act);
                }
                Row::Bars => draw_bars(a, g, &p, cx0, y, cw),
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
                    switch(g, &p, right - 38.0, cy, kv, hov(act), pressed(act), off.is_some());
                    hitv([cx0, y, cw, rh], act);
                }
                Row::Module(i) => {
                    let k = Key::Page(*i);
                    let on = out.toggles.iter().find(|(kk, _)| *kk == k).is_some_and(|t| t.1);
                    let m = MODULES[*i as usize];
                    let full = a.store.settings.tabs.len() >= MAX_TABS;
                    g.icon(crate::theme::page_icon(m), cx0 + 28.0, cy, 14.0, if on { p.text } else { p.sub });
                    g.text(m.label(), cx0 + 52.0, y + 9.0, cw * 0.5, 20.0, 13.5, REGULAR, Align::Left, p.text);
                    g.text(if on { "In the tab bar" } else if full { "Under More · tab bar full" } else { "Under More" }, cx0 + 52.0, y + 29.0, cw * 0.5, 18.0, 12.0, REGULAR, Align::Left, p.sub);
                    let act = SAct::Toggle(k);
                    let kv = s.knobs.get(&k).map_or(on as u8 as f32, |sp| sp.value);
                    let tx = right - 38.0;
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
                    g.text(t, cx0 + 16.0, y + 8.0, cw * 0.6, 20.0, 13.5, REGULAR, Align::Left, dimmed(p.text));
                    g.text(&slider_text(*k, v), right - 160.0, y + 8.0, 160.0, 20.0, 13.0, SEMIBOLD, Align::Right, dimmed(p.sub));
                    let (tx, tw) = (cx0 + 16.0, cw - 34.0);
                    let ty = y + 42.0;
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
                    hitv([tx - 9.0, y + 24.0, tw + 18.0, 36.0], act);
                }
                Row::Step(k, t, sub) => {
                    label(t, sub);
                    // macOS stepper: the value, then one capsule split into back / forward.
                    let (sw, sh) = (60.0, 26.0);
                    let sx = right - sw;
                    g.fill_rrect(sx, cy - sh / 2.0, sw, sh, sh / 2.0, p.ctl);
                    g.fill_rect(sx + sw / 2.0 - 0.5, cy - 7.0, 1.0, 14.0, p.line);
                    for (i, (act, glyph)) in [(SAct::Step(*k, -1), ic::BACK), (SAct::Step(*k, 1), ic::FORWARD)].into_iter().enumerate() {
                        let hx = sx + i as f32 * sw / 2.0;
                        let h = if pressed(act) { 1.0 } else { hov(act) };
                        if h > 0.01 {
                            g.fill_rrect(hx + 2.0, cy - sh / 2.0 + 2.0, sw / 2.0 - 4.0, sh - 4.0, (sh - 4.0) / 2.0, alpha(p.ctl_sel, h));
                        }
                        g.icon(glyph, hx + sw / 4.0, cy, 9.0, p.text);
                        hitv([hx, cy - 16.0, sw / 2.0, 32.0], act);
                    }
                    g.text(&value(a, *k), sx - 232.0, y, 220.0, rh, 13.0, REGULAR, Align::Right, p.sub);
                }
                Row::Popup(k, t) => {
                    label(t, "");
                    let act = SAct::Popup(*k);
                    let v = value(a, *k);
                    let (bw, bh) = ((g.measure(&v, 13.0, MEDIUM) + 44.0).max(140.0), 28.0);
                    let bx = right - bw;
                    g.fill_rrect(bx, cy - bh / 2.0, bw, bh, 7.0, mix(p.ctl, p.ctl_sel, 0.35 + 0.65 * hov(act)));
                    g.text(&v, bx + 12.0, cy - bh / 2.0, bw - 40.0, bh, 13.0, MEDIUM, Align::Left, p.text);
                    g.icon(ic::CHEVRON_UP, bx + bw - 16.0, cy - 3.5, 7.0, p.sub);
                    g.icon(ic::CHEVRON_DOWN, bx + bw - 16.0, cy + 3.5, 7.0, p.sub);
                    hitv([bx, cy - bh / 2.0, bw, bh], act);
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
        g.stroke_rrect(dx + 0.5, dy + 0.5, dw - 1.0, dh - 1.0, 8.5, 1.0, p.card_line);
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
    out.lost = g.end().is_err();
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
        assert_eq!(heads.len(), super::GROUPS.len());
        assert!(super::LIST_TOP + total <= super::H0, "no scrolling at the default size: {} > {}", super::LIST_TOP + total, super::H0);
        let mut ps: Vec<u8> = items.iter().map(|i| i.0).collect();
        ps.sort();
        ps.dedup();
        assert_eq!(ps.len(), super::PAGES.len());
    }
}
